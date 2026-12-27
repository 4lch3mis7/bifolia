use bytemuck::{Pod, Zeroable};

/// Vertex for solid scene geometry (desk, beveled leather boards, tapered page stacks,
/// woven headband/tailband, and curved silk bookmark ribbon).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct SolidVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    /// `0` = walnut desk, `1` = pebble leather cover, `2` = page stack edges,
    /// `3` = silk bookmark ribbon, `4` = woven headband/tailband.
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

/// Dynamic page-stack thickness and Archive.org-style horizontal fore-edge fan metrics
/// scaled by total page count and the current open spread.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StackMetrics {
    pub book_scale: f32,
    pub max_total_h: f32,
    pub max_fan_w: f32,
    pub left_ratio: f32,
    pub right_ratio: f32,
    pub left_h: f32,
    pub right_h: f32,
    pub left_fan_w: f32,
    pub right_fan_w: f32,
    pub left_pages: f32,
    pub right_pages: f32,
    pub cover_pad_x: f32,
    pub cover_pad_z: f32,
}

impl StackMetrics {
    /// Sub-linear book thickness scaling with a wide Archive.org-style outward terrace
    /// (`fan_width ≈ 2.5x * stack_height`) so layered edges stay clearly visible at all zooms.
    pub fn compute(page_w: f32, page_h: f32, total_pages: usize, left_stack_pages: f32) -> Self {
        let total_f = total_pages.max(1) as f32;
        let book_scale = (total_f.sqrt() / 16.0).clamp(0.22, 1.0);
        let max_fan_w = page_w * 0.092 * book_scale;
        let max_total_h = max_fan_w / 2.5;
        let min_fan_w = page_w * 0.006;

        let left_pages = left_stack_pages.clamp(0.0, total_f);
        let right_pages = (total_f - left_pages).max(0.0);
        let left_ratio = left_pages / total_f;
        let right_ratio = right_pages / total_f;

        let left_fan_w = if left_pages < 0.5 {
            0.0
        } else if left_pages >= 2.0 {
            (max_fan_w * left_ratio).max(min_fan_w)
        } else {
            max_fan_w * left_ratio
        };
        let right_fan_w = if right_pages < 0.5 {
            0.0
        } else if right_pages >= 2.0 {
            (max_fan_w * right_ratio).max(min_fan_w)
        } else {
            max_fan_w * right_ratio
        };

        let left_h = if left_pages < 0.5 {
            0.0
        } else {
            (max_total_h * left_ratio).max(left_fan_w / 2.5)
        };
        let right_h = if right_pages < 0.5 {
            0.0
        } else {
            (max_total_h * right_ratio).max(right_fan_w / 2.5)
        };

        Self {
            book_scale,
            max_total_h,
            max_fan_w,
            left_ratio,
            right_ratio,
            left_h,
            right_h,
            left_fan_w,
            right_fan_w,
            left_pages,
            right_pages,
            // Always frame the widest possible fanned stack cleanly inside the leather overhang.
            cover_pad_x: max_fan_w.max(min_fan_w) + page_w * 0.036,
            cover_pad_z: page_h * 0.035,
        }
    }

    /// Fore-edge horizontal outward displacement offset for depth `s ∈ [0.0, 1.0]`
    /// (`0.0` = active top page edge, `1.0` = bottom sheet on the hardcover).
    #[inline]
    pub fn fan_offset(fan_w: f32, s: f32) -> f32 {
        fan_w * s.clamp(0.0, 1.0).powf(0.86)
    }
}

/// Build the desk plane, beveled leather boards framing the max fanned stack + recessed spine
/// bridge, Archive.org-style fanned left/right page-stack skirts, woven headband/tailband,
/// and curved twisted silk ribbon.
pub fn build_book_scene_geometry(
    page_w: f32,
    page_h: f32,
    cover_h: f32,
    arch_h: f32,
    metrics: StackMetrics,
) -> (Vec<SolidVertex>, Vec<u32>) {
    let mut verts = Vec::with_capacity(2048);
    let mut idxs = Vec::with_capacity(4096);

    // 1. Horizontal walnut desk plane at y = 0.0.
    push_quad_up(&mut verts, &mut idxs, -8.5, 8.5, -6.0, 6.0, 0.0, 0.0);

    // 2. Thick beveled dark charcoal-brown leather boards framing the widest fanned stack.
    let pad_x = metrics.cover_pad_x;
    let pad_z = metrics.cover_pad_z;
    let half_cover_h = page_h * 0.5 + pad_z;
    let spine_half = 0.030;
    let bevel = 0.010;

    push_beveled_board(
        &mut verts,
        &mut idxs,
        -page_w - pad_x,
        -spine_half,
        0.0,
        cover_h,
        -half_cover_h,
        half_cover_h,
        bevel,
        1.0,
    );
    push_beveled_board(
        &mut verts,
        &mut idxs,
        spine_half,
        page_w + pad_x,
        0.0,
        cover_h,
        -half_cover_h,
        half_cover_h,
        bevel,
        1.0,
    );
    // Recessed spine bridge connecting left & right boards.
    push_box_world_uv(
        &mut verts,
        &mut idxs,
        -spine_half - 0.005,
        spine_half + 0.005,
        0.0,
        cover_h * 0.58,
        -half_cover_h,
        half_cover_h,
        1.0,
    );

    // 3. Fanned Archive.org-style left/right page stack skirts seamlessly meeting the resting arch.
    let stack_half_h = page_h * 0.5;
    let stack_inner = 0.020;
    if metrics.left_h > 0.0015 {
        push_fanned_stack(
            &mut verts,
            &mut idxs,
            page_w,
            stack_inner,
            cover_h,
            metrics.left_h,
            metrics.left_fan_w,
            metrics.left_pages,
            arch_h,
            -stack_half_h,
            stack_half_h,
            false,
        );
    }
    if metrics.right_h > 0.0015 {
        push_fanned_stack(
            &mut verts,
            &mut idxs,
            page_w,
            stack_inner,
            cover_h,
            metrics.right_h,
            metrics.right_fan_w,
            metrics.right_pages,
            arch_h,
            -stack_half_h,
            stack_half_h,
            true,
        );
    }

    // 4. Woven striped headband (top) & tailband (bottom) nestled in the spine crease.
    let band_y = cover_h * 0.58 + 0.008;
    let band_radius = 0.011;
    let band_half_w = 0.032;
    push_spine_band(
        &mut verts,
        &mut idxs,
        -stack_half_h + 0.004,
        band_y,
        band_radius,
        band_half_w,
    );
    push_spine_band(
        &mut verts,
        &mut idxs,
        stack_half_h - 0.004,
        band_y,
        band_radius,
        band_half_w,
    );

    // 5. Curved, slightly twisted 3D burgundy silk bookmark ribbon with swallowtail tip.
    let gutter_y = cover_h + (metrics.left_h + metrics.right_h) * 0.5;
    push_bookmark_ribbon(&mut verts, &mut idxs, stack_half_h, gutter_y);

    (verts, idxs)
}

#[allow(clippy::too_many_arguments)]
fn push_beveled_board(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    z0: f32,
    z1: f32,
    bevel: f32,
    material_id: f32,
) {
    let mid_y = (y1 - bevel * 0.7).max(y0 + 0.004);
    // Lower vertical skirt.
    push_box_world_uv(verts, idxs, x0, x1, y0, mid_y, z0, z1, material_id);

    // Upper beveled lip.
    let ix0 = x0 + bevel;
    let ix1 = x1 - bevel;
    let iz0 = z0 + bevel;
    let iz1 = z1 - bevel;
    if ix1 <= ix0 || iz1 <= iz0 {
        return;
    }

    // Flat top inside bevel.
    push_quad_up(verts, idxs, ix0, ix1, iz0, iz1, y1, material_id);

    // 4 angled bevel chamfer faces catching soft rim light.
    let bn_diag = std::f32::consts::FRAC_1_SQRT_2;
    // Front (+Z)
    push_face(
        verts,
        idxs,
        [ix0, y1, iz1],
        [x0, mid_y, z1],
        [x1, mid_y, z1],
        [ix1, y1, iz1],
        [0.0, bn_diag, bn_diag],
        [ix1 - ix0, bevel],
        material_id,
    );
    // Back (-Z)
    push_face(
        verts,
        idxs,
        [ix1, y1, iz0],
        [x1, mid_y, z0],
        [x0, mid_y, z0],
        [ix0, y1, iz0],
        [0.0, bn_diag, -bn_diag],
        [ix1 - ix0, bevel],
        material_id,
    );
    // Right (+X)
    push_face(
        verts,
        idxs,
        [ix1, y1, iz1],
        [x1, mid_y, z1],
        [x1, mid_y, z0],
        [ix1, y1, iz0],
        [bn_diag, bn_diag, 0.0],
        [iz1 - iz0, bevel],
        material_id,
    );
    // Left (-X)
    push_face(
        verts,
        idxs,
        [ix0, y1, iz0],
        [x0, mid_y, z0],
        [x0, mid_y, z1],
        [ix0, y1, iz1],
        [-bn_diag, bn_diag, 0.0],
        [iz1 - iz0, bevel],
        material_id,
    );
}

#[allow(clippy::too_many_arguments)]
fn push_fanned_stack(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    page_w: f32,
    stack_inner: f32,
    base_y: f32,
    outer_h: f32,
    fan_w: f32,
    stack_pages: f32,
    arch_h: f32,
    z0: f32,
    z1: f32,
    is_right: bool,
) {
    let sign = if is_right { 1.0_f32 } else { -1.0_f32 };
    let t_segs = 16usize;
    let s_segs = 8usize;
    let u_min = (stack_inner / page_w.max(0.1)).clamp(0.0, 0.25);

    let top_y_at_u = |u: f32| -> f32 {
        (base_y + outer_h + crate::raycast::resting_arch(u, arch_h)).max(base_y + 0.002)
    };
    let pos_top_bottom = |t: f32, s: f32| -> (f32, f32) {
        let u = u_min + (1.0 - u_min) * t;
        let x = sign * (u * page_w + StackMetrics::fan_offset(fan_w, s) * t * t);
        let y_top = top_y_at_u(u);
        let y = base_y + (y_top - base_y) * (1.0 - s);
        (x, y)
    };

    // 1. Top (-Z) and bottom (+Z) tapered edge skirts following the exact resting arch
    //    and flaring cleanly at the outer corner to meet the fanned fore-edge with zero seam.
    for j in 0..s_segs {
        let s0 = j as f32 / s_segs as f32;
        let s1 = (j + 1) as f32 / s_segs as f32;
        for i in 0..t_segs {
            let t0 = i as f32 / t_segs as f32;
            let t1 = (i + 1) as f32 / t_segs as f32;
            // Order columns left-to-right in world X so CCW winding is always outward.
            let (ta, tb) = if is_right { (t0, t1) } else { (t1, t0) };

            let (xa0, ya0) = pos_top_bottom(ta, s0);
            let (xa1, ya1) = pos_top_bottom(ta, s1);
            let (xb0, yb0) = pos_top_bottom(tb, s0);
            let (xb1, yb1) = pos_top_bottom(tb, s1);

            // Front (+Z) edge segment.
            push_raw_quad(
                verts,
                idxs,
                [xa0, ya0, z1],
                [xa1, ya1, z1],
                [xb1, yb1, z1],
                [xb0, yb0, z1],
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
                [0.0, 0.0, 1.0],
                [s0, stack_pages],
                [s1, stack_pages],
                [s1, stack_pages],
                [s0, stack_pages],
                2.0,
            );
            // Back (-Z) edge segment.
            push_raw_quad(
                verts,
                idxs,
                [xb0, yb0, z0],
                [xb1, yb1, z0],
                [xa1, ya1, z0],
                [xa0, ya0, z0],
                [0.0, 0.0, -1.0],
                [0.0, 0.0, -1.0],
                [0.0, 0.0, -1.0],
                [0.0, 0.0, -1.0],
                [s0, stack_pages],
                [s1, stack_pages],
                [s1, stack_pages],
                [s0, stack_pages],
                2.0,
            );
        }
    }

    // 2. Curved/beveled Archive.org-style outer fore-edge skirt sloping outward from
    //    the active top page (±page_w, base_y + outer_h) down to (±(page_w + fan_w), base_y).
    let fore_point = |s: f32| -> (f32, f32) {
        let x = sign * (page_w + StackMetrics::fan_offset(fan_w, s));
        let y = base_y + outer_h * (1.0 - s);
        (x, y)
    };
    let fore_normal = |s: f32| -> [f32; 3] {
        let eps = 0.02;
        let sa = (s - eps).max(0.0);
        let sb = (s + eps).min(1.0);
        let (xa, ya) = fore_point(sa);
        let (xb, yb) = fore_point(sb);
        // Tangent down the slope is (dx, dy); outward normal is rotated 90° upward & outward.
        let dx = xb - xa;
        let dy = yb - ya;
        let (nx, ny) = if is_right { (-dy, dx) } else { (dy, -dx) };
        let len = (nx * nx + ny * ny).sqrt().max(1e-5);
        [nx / len, ny / len, 0.0]
    };

    for j in 0..s_segs {
        let s0 = j as f32 / s_segs as f32;
        let s1 = (j + 1) as f32 / s_segs as f32;
        let (x0, y0) = fore_point(s0);
        let (x1, y1) = fore_point(s1);
        let n0 = fore_normal(s0);
        let n1 = fore_normal(s1);

        if is_right {
            push_raw_quad(
                verts,
                idxs,
                [x0, y0, z1],
                [x1, y1, z1],
                [x1, y1, z0],
                [x0, y0, z0],
                n0,
                n1,
                n1,
                n0,
                [s0, stack_pages],
                [s1, stack_pages],
                [s1, stack_pages],
                [s0, stack_pages],
                2.0,
            );
        } else {
            push_raw_quad(
                verts,
                idxs,
                [x0, y0, z0],
                [x1, y1, z0],
                [x1, y1, z1],
                [x0, y0, z1],
                n0,
                n1,
                n1,
                n0,
                [s0, stack_pages],
                [s1, stack_pages],
                [s1, stack_pages],
                [s0, stack_pages],
                2.0,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_raw_quad(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    p0: [f32; 3],
    p1: [f32; 3],
    p2: [f32; 3],
    p3: [f32; 3],
    n0: [f32; 3],
    n1: [f32; 3],
    n2: [f32; 3],
    n3: [f32; 3],
    uv0: [f32; 2],
    uv1: [f32; 2],
    uv2: [f32; 2],
    uv3: [f32; 2],
    material_id: f32,
) {
    let base = verts.len() as u32;
    verts.extend_from_slice(&[
        SolidVertex {
            position: p0,
            normal: n0,
            uv: uv0,
            material_id,
        },
        SolidVertex {
            position: p1,
            normal: n1,
            uv: uv1,
            material_id,
        },
        SolidVertex {
            position: p2,
            normal: n2,
            uv: uv2,
            material_id,
        },
        SolidVertex {
            position: p3,
            normal: n3,
            uv: uv3,
            material_id,
        },
    ]);
    idxs.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
}

fn push_spine_band(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    z_center: f32,
    y_center: f32,
    radius: f32,
    half_width: f32,
) {
    let segs = 12usize;
    let half_depth = 0.011_f32;
    let base = verts.len() as u32;

    for i in 0..=segs {
        let t = i as f32 / segs as f32;
        let angle = std::f32::consts::PI * t;
        let nx = angle.cos();
        let ny = angle.sin();
        let x = -half_width * nx;
        let y = y_center + radius * ny;

        verts.push(SolidVertex {
            position: [x, y, z_center - half_depth],
            normal: [-nx * 0.7, ny, -0.35],
            uv: [t, 0.0],
            material_id: 4.0,
        });
        verts.push(SolidVertex {
            position: [x, y, z_center + half_depth],
            normal: [-nx * 0.7, ny, 0.35],
            uv: [t, 1.0],
            material_id: 4.0,
        });
    }

    for i in 0..segs as u32 {
        let i0 = base + i * 2;
        let i1 = i0 + 1;
        let i2 = i0 + 2;
        let i3 = i0 + 3;
        idxs.extend_from_slice(&[i0, i1, i2, i1, i3, i2]);
    }
}

fn push_bookmark_ribbon(
    verts: &mut Vec<SolidVertex>,
    idxs: &mut Vec<u32>,
    half_page_h: f32,
    gutter_y: f32,
) {
    let segs = 32usize;
    let half_w = 0.015_f32;
    let z_start = -half_page_h + 0.02;
    // Shortened so the V-notched tail rests cleanly above the bottom floating toolbar.
    let z_end = half_page_h + 0.132;

    let mut centers = Vec::with_capacity(segs + 1);
    let mut twists = Vec::with_capacity(segs + 1);

    for i in 0..=segs {
        let t = i as f32 / segs as f32;
        let z = z_start + (z_end - z_start) * t;
        let (y, x, twist) = if z <= half_page_h {
            let u_spine = ((z + half_page_h) / (2.0 * half_page_h)).clamp(0.0, 1.0);
            let wave = (u_spine * 7.2).sin() * 0.0014;
            let drop_ends = 0.009 * (1.0 - (2.0 * u_spine - 1.0).abs()).min(1.0);
            let y_pos = (gutter_y - 0.012) + drop_ends * 0.30 + wave;
            let x_pos = (u_spine * 4.4).sin() * 0.003;
            let twist_rad = (u_spine * 3.6).sin() * 0.08;
            (y_pos, x_pos, twist_rad)
        } else {
            let s = ((z - half_page_h) / (z_end - half_page_h)).clamp(0.0, 1.0);
            let smooth = s * s * (3.0 - 2.0 * s);
            let y_pos = (gutter_y - 0.008) * (1.0 - smooth) + 0.004 * smooth;
            let x_pos = 0.003 + 0.048 * s.powf(1.45);
            let twist_rad = 0.12 * (s * std::f32::consts::PI).sin();
            (y_pos, x_pos, twist_rad)
        };
        centers.push([x, y, z]);
        twists.push(twist);
    }

    // 3 vertices across the ribbon width (left edge, softly crowned center, right edge)
    // so light rolls smoothly across the curved silk fabric.
    let base = verts.len() as u32;
    let crown = 0.0022_f32;
    for i in 0..=segs {
        let t = i as f32 / segs as f32;
        let c = centers[i];
        let prev = centers[i.saturating_sub(1)];
        let next = centers[(i + 1).min(segs)];
        let tz = next[2] - prev[2];
        let ty = next[1] - prev[1];
        let len = (ty * ty + tz * tz).sqrt().max(1e-5);
        let twist = twists[i];
        let (st, ct) = twist.sin_cos();

        let ny_base = (tz / len) * ct;
        let nz_base = -ty / len;
        let rx = half_w * ct;
        let ry = half_w * st;

        let make_norm = |side_tilt: f32| -> [f32; 3] {
            let nx = st * 0.65 + side_tilt;
            let ny = ny_base;
            let nz = nz_base;
            let n_len = (nx * nx + ny * ny + nz * nz).sqrt().max(1e-5);
            [nx / n_len, ny / n_len, nz / n_len]
        };

        // Slight taper toward the swallowtail end.
        let width_scale = if t > 0.85 {
            1.0 - (t - 0.85) * 0.35
        } else {
            1.0
        };

        verts.push(SolidVertex {
            position: [c[0] - rx * width_scale, c[1] - ry * width_scale, c[2]],
            normal: make_norm(-0.22),
            uv: [0.0, t],
            material_id: 3.0,
        });
        verts.push(SolidVertex {
            position: [c[0], c[1] + crown, c[2]],
            normal: make_norm(0.0),
            uv: [0.5, t],
            material_id: 3.0,
        });
        verts.push(SolidVertex {
            position: [c[0] + rx * width_scale, c[1] + ry * width_scale, c[2]],
            normal: make_norm(0.22),
            uv: [1.0, t],
            material_id: 3.0,
        });
    }

    for i in 0..segs as u32 {
        let r0 = base + i * 3;
        let r1 = r0 + 3;
        // Left half strip
        idxs.extend_from_slice(&[r0, r1, r0 + 1, r0 + 1, r1, r1 + 1]);
        // Right half strip
        idxs.extend_from_slice(&[r0 + 1, r1 + 1, r0 + 2, r0 + 2, r1 + 1, r1 + 2]);
    }

    // Compact V-notched swallowtail tip resting on the desk.
    let last_c = centers[segs];
    let tip_w = half_w * 0.94;
    let tip_len = 0.020_f32;
    let tip_base = verts.len() as u32;
    let n = [0.0, 1.0, 0.0];
    verts.extend_from_slice(&[
        SolidVertex {
            position: [last_c[0] - tip_w, last_c[1], last_c[2]],
            normal: n,
            uv: [0.0, 1.0],
            material_id: 3.0,
        },
        SolidVertex {
            position: [last_c[0], last_c[1] + crown * 0.4, last_c[2]],
            normal: n,
            uv: [0.5, 1.0],
            material_id: 3.0,
        },
        SolidVertex {
            position: [last_c[0] + tip_w, last_c[1], last_c[2]],
            normal: n,
            uv: [1.0, 1.0],
            material_id: 3.0,
        },
        SolidVertex {
            position: [last_c[0] - tip_w + 0.008, 0.004, last_c[2] + tip_len],
            normal: n,
            uv: [0.0, 1.04],
            material_id: 3.0,
        },
        SolidVertex {
            position: [last_c[0] + 0.004, 0.004, last_c[2] + 0.005],
            normal: n,
            uv: [0.5, 1.02],
            material_id: 3.0,
        },
        SolidVertex {
            position: [last_c[0] + tip_w + 0.009, 0.004, last_c[2] + tip_len],
            normal: n,
            uv: [1.0, 1.04],
            material_id: 3.0,
        },
    ]);
    idxs.extend_from_slice(&[
        tip_base,
        tip_base + 3,
        tip_base + 4,
        tip_base,
        tip_base + 4,
        tip_base + 1,
        tip_base + 1,
        tip_base + 4,
        tip_base + 2,
        tip_base + 2,
        tip_base + 4,
        tip_base + 5,
    ]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stack_metrics_scales_sublinearly_and_splits_spread() {
        let thin = StackMetrics::compute(1.25, 1.62, 5, 0.0);
        let thick = StackMetrics::compute(1.25, 1.62, 317, 0.0);
        assert!((thin.book_scale - 0.22).abs() < 1e-4);
        assert!((thick.book_scale - 1.0).abs() < 1e-4);
        assert!(thick.max_total_h > thin.max_total_h * 4.0);
        assert!(thick.max_fan_w > thin.max_fan_w * 4.0);
        assert!((thick.max_fan_w / thick.max_total_h - 2.5).abs() < 1e-4);
        assert!(thick.max_fan_w / 1.25 > 0.085 && thick.max_fan_w / 1.25 < 0.10);
        assert!(thick.cover_pad_x > thick.max_fan_w);

        // Spread 0 (inside front cover): left stack empty, right stack full.
        assert_eq!(thick.left_h, 0.0);
        assert_eq!(thick.left_fan_w, 0.0);
        assert!((thick.right_ratio - 1.0).abs() < 1e-5);

        // Back cover spread: right stack empty, left stack full.
        let end = StackMetrics::compute(1.25, 1.62, 317, 317.0);
        assert_eq!(end.right_h, 0.0);
        assert_eq!(end.right_fan_w, 0.0);
        assert!((end.left_ratio - 1.0).abs() < 1e-5);

        // Page 84/317: left ~26.5%, right ~2.77x wider than left.
        let p84 = StackMetrics::compute(1.25, 1.62, 317, 84.0);
        assert!((p84.right_fan_w / p84.left_fan_w - (233.0 / 84.0)).abs() < 1e-3);

        // Minimum terrace whenever a side has >= 2 pages.
        let edge = StackMetrics::compute(1.25, 1.62, 400, 2.0);
        assert!(edge.left_fan_w >= 1.25 * 0.006 - 1e-5);
        assert!(edge.left_h >= edge.left_fan_w / 2.5 - 1e-5);

        // Mid-book split.
        let mid = StackMetrics::compute(1.25, 1.62, 200, 100.0);
        assert!((mid.left_h - mid.right_h).abs() < 1e-5);
        assert!((mid.left_fan_w - mid.right_fan_w).abs() < 1e-5);
    }
}
