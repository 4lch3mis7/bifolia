use glam::{Mat4, Vec3, Vec4};

/// Result of raycasting a screen pixel onto the open 3D book spread.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageHit {
    pub page_index: usize,
    /// Normalized horizontal coordinate `[0.0, 1.0]` from the page's left edge.
    pub u: f32,
    /// Normalized vertical coordinate `[0.0, 1.0]` from the page's top edge.
    pub v: f32,
}

/// Intersect a screen-space cursor position with the resting left/right open book pages.
#[allow(clippy::too_many_arguments)]
pub fn raycast_open_pages(
    screen_x: f32,
    screen_y: f32,
    viewport_w: f32,
    viewport_h: f32,
    view_proj: Mat4,
    page_w: f32,
    page_h: f32,
    y_left: f32,
    y_right: f32,
    left_page: Option<usize>,
    right_page: Option<usize>,
) -> Option<PageHit> {
    if viewport_w <= 0.0 || viewport_h <= 0.0 {
        return None;
    }
    let ndc_x = (screen_x / viewport_w) * 2.0 - 1.0;
    let ndc_y = 1.0 - (screen_y / viewport_h) * 2.0;

    let inv = view_proj.inverse();
    let near = unproject(inv, Vec3::new(ndc_x, ndc_y, 0.0))?;
    let far = unproject(inv, Vec3::new(ndc_x, ndc_y, 1.0))?;
    let dir = (far - near).normalize_or_zero();
    if dir.y.abs() < 1e-5 {
        return None;
    }

    let half_h = page_h * 0.5;
    let mut best: Option<(f32, PageHit)> = None;

    if let Some(page_index) = left_page
        && let Some((t, x, z)) = intersect_plane_y(near, dir, y_left)
        && (-page_w..=0.0).contains(&x)
        && (-half_h..=half_h).contains(&z)
    {
        let u = ((x + page_w) / page_w).clamp(0.0, 1.0);
        let v = ((z + half_h) / page_h).clamp(0.0, 1.0);
        best = Some((t, PageHit { page_index, u, v }));
    }

    if let Some(page_index) = right_page
        && let Some((t, x, z)) = intersect_plane_y(near, dir, y_right)
        && (0.0..=page_w).contains(&x)
        && (-half_h..=half_h).contains(&z)
        && best.is_none_or(|(best_t, _)| t < best_t)
    {
        let u = (x / page_w).clamp(0.0, 1.0);
        let v = ((z + half_h) / page_h).clamp(0.0, 1.0);
        best = Some((t, PageHit { page_index, u, v }));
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

fn intersect_plane_y(origin: Vec3, dir: Vec3, plane_y: f32) -> Option<(f32, f32, f32)> {
    let t = (plane_y - origin.y) / dir.y;
    if t <= 0.0 {
        return None;
    }
    let hit = origin + dir * t;
    Some((t, hit.x, hit.z))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raycast_hits_right_and_left_pages() {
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

        // Slightly left of center should hit left page.
        let left_hit = raycast_open_pages(
            520.0,
            360.0,
            1280.0,
            720.0,
            vp,
            1.25,
            1.62,
            0.08,
            0.08,
            Some(1),
            Some(2),
        );
        assert_eq!(left_hit.map(|h| h.page_index), Some(1));

        // Slightly right of center should hit right page.
        let right_hit = raycast_open_pages(
            760.0,
            360.0,
            1280.0,
            720.0,
            vp,
            1.25,
            1.62,
            0.08,
            0.08,
            Some(1),
            Some(2),
        );
        assert_eq!(right_hit.map(|h| h.page_index), Some(2));

        // Far corner should miss the open book onto the desk.
        let miss = raycast_open_pages(
            20.0,
            20.0,
            1280.0,
            720.0,
            vp,
            1.25,
            1.62,
            0.08,
            0.08,
            Some(1),
            Some(2),
        );
        assert!(miss.is_none());
    }
}
