use glam::{Mat4, Vec3, Vec4};

/// Exact mirror of `resting_arch(u, arch_h)` in `shaders/page_curl.wgsl`.
#[inline]
pub fn resting_arch(u: f32, arch_h: f32) -> f32 {
    let s = u.clamp(0.0, 1.0);
    let crest = s.max(0.0001).powf(0.50) * (1.0 - s).max(0.0).powf(1.42) * 3.15;
    let spine_dip = -0.56 * (1.0 - s).powf(7.0);
    (crest + spine_dip) * arch_h
}

/// Which resting visible page of the spread was hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSide {
    Left,
    Right,
}

/// Result of raycasting a screen pixel onto either curved resting page mesh.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageHit {
    pub side: PageSide,
    pub page_index: usize,
    /// Normalized top-left page UV `[0.0, 1.0]`.
    pub u: f32,
    /// Normalized top-left page UV `[0.0, 1.0]`.
    pub v: f32,
}

/// Intersect a screen-space cursor ray against the curved resting left and right page meshes,
/// matching `curl_position` / `resting_arch` and `back_uv` orientation in `shaders/page_curl.wgsl`.
#[allow(clippy::too_many_arguments)]
pub fn raycast_book_page(
    screen_x: f32,
    screen_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    view_proj: Mat4,
    page_w: f32,
    page_h: f32,
    y_left: f32,
    y_right: f32,
    arch_h: f32,
    left_page: Option<usize>,
    right_page: Option<usize>,
) -> Option<PageHit> {
    if viewport_w <= 0.0 || viewport_h <= 0.0 || (left_page.is_none() && right_page.is_none()) {
        return None;
    }
    let ndc_x = (screen_x / viewport_w) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_y / viewport_h) * 2.0;

    let inv = view_proj.inverse();
    let near = unproject(inv, Vec3::new(ndc_x, ndc_y, 0.0))?;
    let far = unproject(inv, Vec3::new(ndc_x, ndc_y, 1.0))?;
    let dir = (far - near).normalize_or_zero();
    if dir.length_squared() < 1e-6 {
        return None;
    }

    const U_STEPS: usize = 24;
    let half_h = page_h * 0.5;
    let mut best: Option<(f32, PageHit)> = None;

    for (side, page_opt, base_y, sign) in [
        (PageSide::Left, left_page, y_left, -1.0_f32),
        (PageSide::Right, right_page, y_right, 1.0_f32),
    ] {
        let Some(page_index) = page_opt else {
            continue;
        };
        for i in 0..U_STEPS {
            let mu0 = i as f32 / U_STEPS as f32;
            let mu1 = (i + 1) as f32 / U_STEPS as f32;
            let x0 = sign * mu0 * page_w;
            let x1 = sign * mu1 * page_w;
            let y0 = base_y + resting_arch(mu0, arch_h);
            let y1 = base_y + resting_arch(mu1, arch_h);

            let p00 = Vec3::new(x0, y0, -half_h);
            let p01 = Vec3::new(x0, y0, half_h);
            let p10 = Vec3::new(x1, y1, -half_h);
            let p11 = Vec3::new(x1, y1, half_h);

            for (v0, v1, v2, u0, vv0, u1, vv1, u2, vv2) in [
                (p00, p01, p10, mu0, 0.0_f32, mu0, 1.0_f32, mu1, 0.0_f32),
                (p10, p01, p11, mu1, 0.0_f32, mu0, 1.0_f32, mu1, 1.0_f32),
            ] {
                if let Some((t, b1, b2)) = moller_trumbore(near, dir, v0, v1, v2)
                    && best.is_none_or(|(best_t, _)| t < best_t)
                {
                    let b0 = 1.0 - b1 - b2;
                    let mesh_u = (u0 * b0 + u1 * b1 + u2 * b2).clamp(0.0, 1.0);
                    let mesh_v = (vv0 * b0 + vv1 * b1 + vv2 * b2).clamp(0.0, 1.0);
                    // Left resting page renders its back face sampled at `back_uv.x = 1.0 - in.uv.x`.
                    let page_u = match side {
                        PageSide::Left => (1.0 - mesh_u).clamp(0.0, 1.0),
                        PageSide::Right => mesh_u,
                    };
                    best = Some((
                        t,
                        PageHit {
                            side,
                            page_index,
                            u: page_u,
                            v: mesh_v,
                        },
                    ));
                }
            }
        }
    }

    best.map(|(_, hit)| hit)
}

/// Project a normalized top-left page UV `(u, v)` on a resting curved page back to physical
/// viewport pixels `(x, y)` (for anchoring the floating `Copy` pill).
#[allow(clippy::too_many_arguments)]
pub fn project_page_uv(
    view_proj: Mat4,
    page_w: f32,
    page_h: f32,
    y_left: f32,
    y_right: f32,
    arch_h: f32,
    side: PageSide,
    u: f32,
    v: f32,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<(f32, f32)> {
    let pu = u.clamp(0.0, 1.0);
    let pv = v.clamp(0.0, 1.0);
    let (mesh_u, sign, base_y) = match side {
        PageSide::Left => (1.0 - pu, -1.0_f32, y_left),
        PageSide::Right => (pu, 1.0_f32, y_right),
    };
    let world = Vec3::new(
        sign * mesh_u * page_w,
        base_y + resting_arch(mesh_u, arch_h),
        (pv - 0.5) * page_h,
    );
    let clip = view_proj * world.extend(1.0);
    if clip.w <= 1e-5 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    Some((
        (ndc.x * 0.5 + 0.5) * viewport_w,
        (0.5 - ndc.y * 0.5) * viewport_h,
    ))
}

/// Which fanned outer fore-edge stack was hovered or clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeEdgeSide {
    Left,
    Right,
}

/// Result of raycasting a screen pixel onto the fanned left or right outer fore-edge stack.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ForeEdgeHit {
    pub side: ForeEdgeSide,
    /// `0.0` = near the active top page, `1.0` = deep near the hardcover board.
    pub depth: f32,
    /// Zero-based destination page index.
    pub target_page: usize,
}

/// Intersect a screen-space cursor ray against the fanned Archive.org-style left and right
/// outer fore-edge skirts for proportional click-to-jump navigation.
#[allow(clippy::too_many_arguments)]
pub fn raycast_fore_edge(
    screen_x: f32,
    screen_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    view_proj: Mat4,
    page_w: f32,
    page_h: f32,
    cover_h: f32,
    metrics: crate::mesh::StackMetrics,
    curr_left_page: Option<usize>,
    curr_right_page: Option<usize>,
    total_pages: usize,
) -> Option<ForeEdgeHit> {
    if viewport_w <= 0.0 || viewport_h <= 0.0 || total_pages <= 1 {
        return None;
    }
    let ndc_x = (screen_x / viewport_w) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_y / viewport_h) * 2.0;

    let inv = view_proj.inverse();
    let near = unproject(inv, Vec3::new(ndc_x, ndc_y, 0.0))?;
    let far = unproject(inv, Vec3::new(ndc_x, ndc_y, 1.0))?;
    let dir = (far - near).normalize_or_zero();
    if dir.length_squared() < 1e-6 {
        return None;
    }

    const S_STEPS: usize = 8;
    let half_h = page_h * 0.5;
    let last_page = total_pages - 1;
    let mut best: Option<(f32, ForeEdgeHit)> = None;

    for (side, fan_w, stack_h) in [
        (ForeEdgeSide::Left, metrics.left_fan_w, metrics.left_h),
        (ForeEdgeSide::Right, metrics.right_fan_w, metrics.right_h),
    ] {
        if fan_w <= 0.002 || stack_h <= 0.002 {
            continue;
        }
        let target_ok = match side {
            ForeEdgeSide::Left => curr_left_page.is_some_and(|p| p > 0),
            ForeEdgeSide::Right => curr_right_page.is_some_and(|p| p < last_page),
        };
        if !target_ok {
            continue;
        }
        let sign = match side {
            ForeEdgeSide::Right => 1.0_f32,
            ForeEdgeSide::Left => -1.0_f32,
        };

        for j in 0..S_STEPS {
            let s0 = j as f32 / S_STEPS as f32;
            let s1 = (j + 1) as f32 / S_STEPS as f32;
            let x0 = sign * (page_w + crate::mesh::StackMetrics::fan_offset(fan_w, s0));
            let x1 = sign * (page_w + crate::mesh::StackMetrics::fan_offset(fan_w, s1));
            let y0 = cover_h + stack_h * (1.0 - s0);
            let y1 = cover_h + stack_h * (1.0 - s1);

            let p00 = Vec3::new(x0, y0, -half_h);
            let p01 = Vec3::new(x0, y0, half_h);
            let p10 = Vec3::new(x1, y1, -half_h);
            let p11 = Vec3::new(x1, y1, half_h);

            for (v0, v1, v2, sd0, sd1, sd2) in
                [(p00, p01, p10, s0, s0, s1), (p10, p01, p11, s1, s0, s1)]
            {
                if let Some((t, b1, b2)) = moller_trumbore(near, dir, v0, v1, v2)
                    && best.is_none_or(|(best_t, _)| t < best_t)
                {
                    let b0 = 1.0 - b1 - b2;
                    let depth = (sd0 * b0 + sd1 * b1 + sd2 * b2).clamp(0.0, 1.0);
                    let target_page = match side {
                        ForeEdgeSide::Left => {
                            let l = curr_left_page.unwrap_or(0) as f32;
                            ((1.0 - depth) * l).round().clamp(0.0, l) as usize
                        }
                        ForeEdgeSide::Right => {
                            let r = curr_right_page.unwrap_or(0) as f32;
                            let last_f = last_page as f32;
                            (r + depth * (last_f - r)).round().clamp(r, last_f) as usize
                        }
                    };
                    best = Some((
                        t,
                        ForeEdgeHit {
                            side,
                            depth,
                            target_page,
                        },
                    ));
                }
            }
        }
    }

    best.map(|(_, hit)| hit)
}

fn unproject(inv_vp: Mat4, ndc: Vec3) -> Option<Vec3> {
    let p = inv_vp * Vec4::new(ndc.x, ndc.y, ndc.z, 1.0);
    if p.w.abs() < 1e-6 {
        None
    } else {
        Some(p.truncate() / p.w)
    }
}

/// Standard double-sided Möller–Trumbore ray-triangle intersection returning `(t, b1, b2)`.
fn moller_trumbore(orig: Vec3, dir: Vec3, v0: Vec3, v1: Vec3, v2: Vec3) -> Option<(f32, f32, f32)> {
    let e1 = v1 - v0;
    let e2 = v2 - v0;
    let pvec = dir.cross(e2);
    let det = e1.dot(pvec);
    if det.abs() < 1e-7 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = orig - v0;
    let b1 = tvec.dot(pvec) * inv_det;
    if !(0.0..=1.0).contains(&b1) {
        return None;
    }
    let qvec = tvec.cross(e1);
    let b2 = dir.dot(qvec) * inv_det;
    if b2 < 0.0 || b1 + b2 > 1.0 {
        return None;
    }
    let t = e2.dot(qvec) * inv_det;
    (t > 0.0).then_some((t, b1, b2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raycast_fore_edge_maps_depth_proportionally() {
        let cam = crate::settings::CameraState::default();
        let (eye, target) = cam.view_vectors();
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let proj = Mat4::perspective_rh(
            crate::settings::CameraState::FOV_DEG.to_radians(),
            16.0 / 9.0,
            0.1,
            40.0,
        );
        let vp = proj * view;

        let page_w = 1.25_f32;
        let page_h = 1.62_f32;
        let cover_h = 0.036_f32;
        let metrics = crate::mesh::StackMetrics::compute(page_w, page_h, 360, 180.0);

        let project = |world: Vec3| -> (f32, f32) {
            let clip = vp * world.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            ((ndc.x * 0.5 + 0.5) * 1280.0, (0.5 - ndc.y * 0.5) * 720.0)
        };

        // Right fore-edge shallow vs deep.
        let r_shallow_s = 0.15_f32;
        let r_deep_s = 0.85_f32;
        let (rsx, rsy) = project(Vec3::new(
            page_w + crate::mesh::StackMetrics::fan_offset(metrics.right_fan_w, r_shallow_s),
            cover_h + metrics.right_h * (1.0 - r_shallow_s),
            0.0,
        ));
        let (rdx, rdy) = project(Vec3::new(
            page_w + crate::mesh::StackMetrics::fan_offset(metrics.right_fan_w, r_deep_s),
            cover_h + metrics.right_h * (1.0 - r_deep_s),
            0.0,
        ));
        let r_shallow = raycast_fore_edge(
            rsx,
            rsy,
            1280.0,
            720.0,
            vp,
            page_w,
            page_h,
            cover_h,
            metrics,
            Some(179),
            Some(180),
            360,
        )
        .unwrap();
        let r_deep = raycast_fore_edge(
            rdx,
            rdy,
            1280.0,
            720.0,
            vp,
            page_w,
            page_h,
            cover_h,
            metrics,
            Some(179),
            Some(180),
            360,
        )
        .unwrap();
        assert_eq!(r_shallow.side, ForeEdgeSide::Right);
        assert_eq!(r_deep.side, ForeEdgeSide::Right);
        assert!(r_deep.target_page > r_shallow.target_page);
        assert!(r_shallow.target_page > 180);

        // Left fore-edge shallow vs deep.
        let (lsx, lsy) = project(Vec3::new(
            -(page_w + crate::mesh::StackMetrics::fan_offset(metrics.left_fan_w, 0.15)),
            cover_h + metrics.left_h * 0.85,
            0.0,
        ));
        let (ldx, ldy) = project(Vec3::new(
            -(page_w + crate::mesh::StackMetrics::fan_offset(metrics.left_fan_w, 0.85)),
            cover_h + metrics.left_h * 0.15,
            0.0,
        ));
        let l_shallow = raycast_fore_edge(
            lsx,
            lsy,
            1280.0,
            720.0,
            vp,
            page_w,
            page_h,
            cover_h,
            metrics,
            Some(179),
            Some(180),
            360,
        )
        .unwrap();
        let l_deep = raycast_fore_edge(
            ldx,
            ldy,
            1280.0,
            720.0,
            vp,
            page_w,
            page_h,
            cover_h,
            metrics,
            Some(179),
            Some(180),
            360,
        )
        .unwrap();
        assert_eq!(l_shallow.side, ForeEdgeSide::Left);
        assert_eq!(l_deep.side, ForeEdgeSide::Left);
        assert!(l_deep.target_page < l_shallow.target_page);
        assert!(l_shallow.target_page < 179);
    }

    #[test]
    fn raycast_book_page_round_trips_left_and_right_curved_uv() {
        let cam = crate::settings::CameraState::default();
        let (eye, target) = cam.view_vectors();
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let proj = Mat4::perspective_rh(
            crate::settings::CameraState::FOV_DEG.to_radians(),
            16.0 / 9.0,
            0.1,
            40.0,
        );
        let vp = proj * view;

        let page_w = 1.25_f32;
        let page_h = 1.62_f32;
        let y_left = 0.08_f32;
        let y_right = 0.07_f32;
        let arch_h = 0.056_f32;

        for (side, page_index, u, v) in [
            (PageSide::Left, 1, 0.15, 0.25),
            (PageSide::Left, 1, 0.85, 0.70),
            (PageSide::Right, 2, 0.18, 0.30),
            (PageSide::Right, 2, 0.82, 0.80),
        ] {
            let (sx, sy) = project_page_uv(
                vp, page_w, page_h, y_left, y_right, arch_h, side, u, v, 1280.0, 720.0,
            )
            .unwrap();
            let hit = raycast_book_page(
                sx,
                sy,
                1280.0,
                720.0,
                vp,
                page_w,
                page_h,
                y_left,
                y_right,
                arch_h,
                Some(1),
                Some(2),
            )
            .unwrap();
            assert_eq!(hit.side, side);
            assert_eq!(hit.page_index, page_index);
            assert!((hit.u - u).abs() < 0.015, "got u={}, expected {}", hit.u, u);
            assert!((hit.v - v).abs() < 0.015, "got v={}, expected {}", hit.v, v);
        }
    }
}
