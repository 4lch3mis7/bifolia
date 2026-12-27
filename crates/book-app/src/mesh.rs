use bytemuck::{Pod, Zeroable};

/// Vertex for solid scene geometry (desk, hardcover boards, dynamic page stacks, bookmark ribbon).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct SolidVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// `0.0` = wooden desk, `1.0` = cloth/leather cover, `2.0` = page stack edges, `3.0` = silk ribbon.
    pub material_id: f32,
}

impl SolidVertex {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<SolidVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 24,
                shader_location: 2,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 32,
                shader_location: 3,
                format: wgpu::VertexFormat::Float32,
            },
        ],
    };
}

/// Vertex for the subdivided turning-page grid mesh.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct PageGridVertex {
    pub uv: [f32; 2],
}

impl PageGridVertex {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<PageGridVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[wgpu::VertexAttribute {
            offset: 0,
            shader_location: 0,
            format: wgpu::VertexFormat::Float32x2,
        }],
    };
}

/// Build a subdivided grid mesh in normalized `(u, v) ∈ [0, 1]²` page space.
///
/// With `subdivisions = 48`, this produces `49 × 49 = 2,401` vertices and
/// `48 × 48 × 2 = 4,608` triangles for smooth cylindrical/conical page curls.
pub fn build_page_grid(subdivisions: u32) -> (Vec<PageGridVertex>, Vec<u32>) {
    let n = subdivisions.max(1);
    let cols = n + 1;
    let mut vertices = Vec::with_capacity((cols * cols) as usize);
    for j in 0..cols {
        let v = j as f32 / n as f32;
        for i in 0..cols {
            let u = i as f32 / n as f32;
            vertices.push(PageGridVertex { uv: [u, v] });
        }
    }

    let mut indices = Vec::with_capacity((n * n * 6) as usize);
    for j in 0..n {
        for i in 0..n {
            let tl = j * cols + i;
            let tr = tl + 1;
            let bl = (j + 1) * cols + i;
            let br = bl + 1;
            indices.extend_from_slice(&[tl, bl, tr, tr, bl, br]);
        }
    }
    (vertices, indices)
}

/// Build the desk plane, hardcover boards + spine bridge, dynamic left/right page stacks,
/// and the woven bookmark ribbon draping down the center spine.
pub fn build_book_scene_geometry(
    page_w: f32,
    page_h: f32,
    cover_h: f32,
    left_stack_h: f32,
    right_stack_h: f32,
) -> (Vec<SolidVertex>, Vec<u32>) {
    let mut verts = Vec::with_capacity(512);
    let mut idxs = Vec::with_capacity(768);

    // 1. Wooden desk plane at y = 0.0.
    push_quad_up(&mut verts, &mut idxs, -8.0, 8.0, -5.5, 5.5, 0.0, 0.0);

    // 2. Hardcover boards with ~3.6% overhang + recessed spine bridge.
    let pad_x = page_w * 0.036;
    let pad_z = page_h * 0.034;
    let half_cover_h = page_h * 0.5 + pad_z;
    let spine_half = 0.026;

    // Left board
    push_box_world_uv(
        &mut verts,
        &mut idxs,
        -page_w - pad_x,
        -spine_half,
        0.0,
        cover_h,
        -half_cover_h,
        half_cover_h,
        1.0,
    );
    // Right board
    push_box_world_uv(
        &mut verts,
        &mut idxs,
        spine_half,
        page_w + pad_x,
        0.0,
        cover_h,
        -half_cover_h,
        half_cover_h,
        1.0,
    );
    // Recessed spine bridge connecting left & right boards
    push_box_world_uv(
        &mut verts,
        &mut idxs,
        -spine_half - 0.004,
        spine_half + 0.004,
        0.0,
        cover_h * 0.62,
        -half_cover_h,
        half_cover_h,
        1.0,
    );

    // 3. Left & right stacked page blocks (recessed slightly from spine so the arch dips cleanly).
    let stack_half_h = page_h * 0.5;
    let stack_inner = 0.022;
    if left_stack_h > 0.002 {
        push_box_world_uv(
            &mut verts,
            &mut idxs,
            -page_w,
            -stack_inner,
            cover_h,
            cover_h + left_stack_h,
            -stack_half_h,
            stack_half_h,
            2.0,
        );
    }

    if right_stack_h > 0.002 {
        push_box_world_uv(
            &mut verts,
            &mut idxs,
            stack_inner,
            page_w,
            cover_h,
            cover_h + right_stack_h,
            -stack_half_h,
            stack_half_h,
            2.0,
        );
    }

    // 4. Cloth bookmark ribbon emerging from the top spine and draping down the center gutter.
    let gutter_y = cover_h + (left_stack_h + right_stack_h) * 0.5;
    push_bookmark_ribbon(&mut verts, &mut idxs, stack_half_h, gutter_y);

    (verts, idxs)
}

fn push_bookmark_ribbon(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    half_page_h: f32,
    gutter_y: f32,
) {
    let segs = 28usize;
    let half_w = 0.015_f32;
    let z_start = -half_page_h + 0.04;
    let z_end = half_page_h + 0.16;

    let mut centers = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let t = i as f32 / segs as f32;
        let z = z_start + (z_end - z_start) * t;
        let y = if z <= half_page_h {
            // Drapes gently along the spine crease just above the page valley.
            let end_dip = ((z - (-half_page_h)) / (2.0 * half_page_h)).clamp(0.0, 1.0);
            let wave = (t * 7.5).sin() * 0.0015;
            gutter_y + 0.004 - 0.006 * (1.0 - end_dip).powi(3) + wave
        } else {
            // Curves smoothly off the bottom book edge onto the walnut desk.
            let s = ((z - half_page_h) / (z_end - half_page_h)).clamp(0.0, 1.0);
            let smooth = s * s * (3.0 - 2.0 * s);
            (gutter_y + 0.004) * (1.0 - smooth) + 0.004 * smooth
        };
        let tail_curve = if z > half_page_h {
            let s = ((z - half_page_h) / (z_end - half_page_h)).clamp(0.0, 1.0);
            0.032 * s * s
        } else {
            0.0
        };
        let x = (t * 4.2).sin() * 0.003 + tail_curve;
        centers.push([x, y, z]);
    }

    let base = verts.len() as u32;
    for i in 0..=segs {
        let t = i as f32 / segs as f32;
        let c = centers[i];
        let prev = centers[i.saturating_sub(1)];
        let next = centers[(i + 1).min(segs)];
        let tz = next[2] - prev[2];
        let ty = next[1] - prev[1];
        let len = (ty * ty + tz * tz).sqrt().max(1e-5);
        // Normal perpendicular to the ribbon tangent in the YZ plane, pointing upward (+Y).
        let ny = tz / len;
        let nz = -ty / len;
        let normal = [0.0, ny, nz];

        // Taper width slightly at the notched bottom end? Keep clean crisp ribbon strip.
        verts.push(SolidVertex {
            position: [c[0] - half_w, c[1], c[2]],
            normal,
            uv: [0.0, t],
            material_id: 3.0,
        });
        verts.push(SolidVertex {
            position: [c[0] + half_w, c[1], c[2]],
            normal,
            uv: [1.0, t],
            material_id: 3.0,
        });
    }

    for i in 0..segs as u32 {
        let i0 = base + i * 2;
        let i1 = i0 + 1;
        let i2 = i0 + 2;
        let i3 = i0 + 3;
        idxs.extend_from_slice(&[i0, i2, i1, i1, i2, i3]);
    }
}

#[allow(clippy::too_many_arguments)]
fn push_quad_up(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    x0: f32,
    x1: f32,
    z0: f32,
    z1: f32,
    y: f32,
    material_id: f32,
) {
    let base = verts.len() as u32;
    let n = [0.0, 1.0, 0.0];
    verts.extend_from_slice(&[
        SolidVertex {
            position: [x0, y, z0],
            normal: n,
            uv: [0.0, 0.0],
            material_id,
        },
        SolidVertex {
            position: [x0, y, z1],
            normal: n,
            uv: [0.0, 1.0],
            material_id,
        },
        SolidVertex {
            position: [x1, y, z1],
            normal: n,
            uv: [1.0, 1.0],
            material_id,
        },
        SolidVertex {
            position: [x1, y, z0],
            normal: n,
            uv: [1.0, 0.0],
            material_id,
        },
    ]);
    idxs.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

#[allow(clippy::too_many_arguments)]
fn push_box_world_uv(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    z0: f32,
    z1: f32,
    material_id: f32,
) {
    let dx = (x1 - x0).abs();
    let dy = (y1 - y0).abs();
    let dz = (z1 - z0).abs();

    // Top (+Y)
    push_face(
        verts,
        idxs,
        [x0, y1, z0],
        [x0, y1, z1],
        [x1, y1, z1],
        [x1, y1, z0],
        [0.0, 1.0, 0.0],
        [dx, dz],
        material_id,
    );
    // Front (+Z)
    push_face(
        verts,
        idxs,
        [x0, y1, z1],
        [x0, y0, z1],
        [x1, y0, z1],
        [x1, y1, z1],
        [0.0, 0.0, 1.0],
        [dx, dy],
        material_id,
    );
    // Back (-Z)
    push_face(
        verts,
        idxs,
        [x1, y1, z0],
        [x1, y0, z0],
        [x0, y0, z0],
        [x0, y1, z0],
        [0.0, 0.0, -1.0],
        [dx, dy],
        material_id,
    );
    // Right (+X)
    push_face(
        verts,
        idxs,
        [x1, y1, z1],
        [x1, y0, z1],
        [x1, y0, z0],
        [x1, y1, z0],
        [1.0, 0.0, 0.0],
        [dz, dy],
        material_id,
    );
    // Left (-X)
    push_face(
        verts,
        idxs,
        [x0, y1, z0],
        [x0, y0, z0],
        [x0, y0, z1],
        [x0, y1, z1],
        [-1.0, 0.0, 0.0],
        [dz, dy],
        material_id,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_face(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    p3: [f32; 3],
    normal: [f32; 3],
    uv_scale: [f32; 2],
    material_id: f32,
) {
    let base = verts.len() as u32;
    let u = uv_scale[0];
    let v = uv_scale[1];
    verts.extend_from_slice(&[
        SolidVertex {
            position: p0,
            normal,
            uv: [0.0, v],
            material_id,
        },
        SolidVertex {
            position: p1,
            normal,
            uv: [0.0, 0.0],
            material_id,
        },
        SolidVertex {
            position: p2,
            normal,
            uv: [u, 0.0],
            material_id,
        },
        SolidVertex {
            position: p3,
            normal,
            uv: [u, v],
            material_id,
        },
    ]);
    idxs.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}
