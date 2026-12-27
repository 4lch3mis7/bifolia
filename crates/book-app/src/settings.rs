use glam::{Vec2, Vec3};

/// Desk lamp lighting presets with distinct warmth and contrast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LampPreset {
    #[default]
    WarmDesk,
    Daylight,
    CoolStudy,
    CandleNight,
}

impl LampPreset {
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [LampPreset; 4] = [
        LampPreset::WarmDesk,
        LampPreset::Daylight,
        LampPreset::CoolStudy,
        LampPreset::CandleNight,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::WarmDesk => Self::Daylight,
            Self::Daylight => Self::CoolStudy,
            Self::CoolStudy => Self::CandleNight,
            Self::CandleNight => Self::WarmDesk,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WarmDesk => "Warm Desk",
            Self::Daylight => "Daylight",
            Self::CoolStudy => "Cool Study",
            Self::CandleNight => "Night Lamp",
        }
    }

    /// `(light_color, ambient_color)` HDR linear RGB triples calibrated for warm paper & ACES.
    pub fn colors(self) -> ([f32; 3], [f32; 3]) {
        match self {
            // Warm tungsten key (#FFE2BA linear ~[1.0, 0.76, 0.49]) + cool-neutral fill (#2A2E38)
            Self::WarmDesk => ([2.85, 2.17, 1.40], [0.22, 0.25, 0.33]),
            Self::Daylight => ([2.75, 2.70, 2.60], [0.34, 0.38, 0.44]),
            Self::CoolStudy => ([2.25, 2.52, 2.95], [0.22, 0.28, 0.38]),
            Self::CandleNight => ([2.65, 1.82, 1.05], [0.14, 0.16, 0.22]),
        }
    }
}

/// Paper tint options to reduce eye strain or match physical stock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaperTone {
    CrispWhite,
    #[default]
    NaturalCream,
    WarmSepia,
    SoftMatte,
}

impl PaperTone {
    #[cfg_attr(not(test), allow(dead_code))]
    pub const ALL: [PaperTone; 4] = [
        PaperTone::CrispWhite,
        PaperTone::NaturalCream,
        PaperTone::WarmSepia,
        PaperTone::SoftMatte,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::CrispWhite => Self::NaturalCream,
            Self::NaturalCream => Self::WarmSepia,
            Self::WarmSepia => Self::SoftMatte,
            Self::SoftMatte => Self::CrispWhite,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CrispWhite => "Crisp White",
            Self::NaturalCream => "Cream",
            Self::WarmSepia => "Sepia",
            Self::SoftMatte => "Soft Matte",
        }
    }

    /// Linear-space paper base albedo (NaturalCream matches `#E6D3B3` in linear RGB).
    pub fn tint_rgb(self) -> [f32; 3] {
        match self {
            Self::CrispWhite => [0.92, 0.90, 0.86],
            Self::NaturalCream => [0.797, 0.658, 0.459], // #E6D3B3 linear
            Self::WarmSepia => [0.74, 0.56, 0.36],
            Self::SoftMatte => [0.68, 0.67, 0.61],
        }
    }
}

/// Adjustable reading environment settings (lamp + paper + spine shadow).
#[derive(Debug, Clone, Copy)]
pub struct ReadingSettings {
    pub lamp_preset: LampPreset,
    /// Azimuth angle in degrees (`0°` = front, `+90°` = right, `-90°` = left).
    pub lamp_angle_deg: f32,
    /// Elevation angle above the desk plane in degrees.
    pub lamp_elevation_deg: f32,
    pub paper_tone: PaperTone,
    /// Ambient occlusion darkening inside the spine gutter `[0.0, 0.75]`.
    pub gutter_shadow: f32,
    /// Invert horizontal two-finger touchpad swipe direction for natural scroll configs.
    pub invert_touchpad_swipe: bool,
}

impl Default for ReadingSettings {
    fn default() -> Self {
        Self {
            lamp_preset: LampPreset::WarmDesk,
            // Positioned upper-left/above the book so warm tungsten light sweeps across the spine.
            lamp_angle_deg: -36.0,
            lamp_elevation_deg: 54.0,
            paper_tone: PaperTone::NaturalCream,
            gutter_shadow: 0.48,
            invert_touchpad_swipe: false,
        }
    }
}

impl ReadingSettings {
    pub fn light_dir(&self) -> Vec3 {
        let az = self.lamp_angle_deg.to_radians();
        let el = self.lamp_elevation_deg.clamp(15.0, 85.0).to_radians();
        let cos_el = el.cos();
        Vec3::new(az.sin() * cos_el, el.sin(), az.cos() * cos_el).normalize()
    }

    pub fn adjust_lamp_angle(&mut self, delta_deg: f32) {
        self.lamp_angle_deg = (self.lamp_angle_deg + delta_deg).clamp(-120.0, 120.0);
    }
}

/// Smooth perspective camera zoom, tilt, and pan controller.
#[derive(Debug, Clone, Copy)]
pub struct CameraState {
    pub zoom: f32,
    pub target_zoom: f32,
    pub pan: Vec2,
    pub target_pan: Vec2,
    /// Camera tilt backward from straight overhead in degrees (`0°` = flat top-down, `55°` = angled desk).
    pub tilt_deg: f32,
    pub target_tilt_deg: f32,
    /// Live open-book half extents in world units `(half_w, half_h)` for frustum-aware clamping.
    book_half_extents: Vec2,
    /// Live viewport aspect ratio (`width / height`).
    viewport_aspect: f32,
}

impl Default for CameraState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            target_zoom: 1.0,
            pan: Vec2::ZERO,
            target_pan: Vec2::ZERO,
            tilt_deg: Self::DEFAULT_TILT_DEG,
            target_tilt_deg: Self::DEFAULT_TILT_DEG,
            book_half_extents: Vec2::new(1.30, 0.87),
            viewport_aspect: 16.0 / 10.0,
        }
    }
}

impl CameraState {
    pub const MIN_ZOOM: f32 = 1.0;
    pub const MAX_ZOOM: f32 = 3.5;
    pub const MIN_TILT_DEG: f32 = 0.0;
    pub const MAX_TILT_DEG: f32 = 55.0;
    pub const DEFAULT_TILT_DEG: f32 = 14.0;
    pub const FOV_DEG: f32 = 30.0;
    const BASE_DISTANCE: f32 = 4.06;
    const FRAMING_Z_OFFSET: f32 = 0.095;

    /// Vertical field of view (in radians) for a given optical zoom level.
    /// Keeps the camera at `BASE_DISTANCE` so viewing angle never changes when zooming.
    pub fn fov_y_for(zoom: f32) -> f32 {
        let safe_zoom = if zoom.is_finite() {
            zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            Self::MIN_ZOOM
        };
        let half_base = (Self::FOV_DEG * 0.5).to_radians();
        2.0 * (half_base.tan() / safe_zoom).atan()
    }

    /// Active interpolated vertical field of view in radians.
    pub fn fov_y_rad(&self) -> f32 {
        Self::fov_y_for(self.zoom)
    }

    /// Update the live book footprint and viewport aspect so pan bounds stay exact.
    pub fn set_frustum_context(
        &mut self,
        book_half_w: f32,
        book_half_h: f32,
        viewport_aspect: f32,
    ) {
        if book_half_w.is_finite() && book_half_h.is_finite() && viewport_aspect.is_finite() {
            self.book_half_extents = Vec2::new(book_half_w.max(0.5), book_half_h.max(0.5));
            self.viewport_aspect = viewport_aspect.clamp(0.4, 4.0);
            self.clamp_pan();
        }
    }

    pub fn adjust_zoom(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let prev = if self.target_zoom.is_finite() {
            self.target_zoom
        } else {
            Self::MIN_ZOOM
        };
        let next = (prev * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        // When zooming back out toward 1.0, smoothly pull pan back toward center (0, 0).
        if next < prev && prev > Self::MIN_ZOOM {
            let t = ((next - Self::MIN_ZOOM) / (prev - Self::MIN_ZOOM)).clamp(0.0, 1.0);
            self.target_pan *= t;
        }
        self.target_zoom = next;
        self.clamp_pan();
    }

    /// Zoom around an anchor point on the book plane `(world_before, world_after)`
    /// calculated from the target camera before/after changing zoom.
    pub fn zoom_toward_world_anchor(&mut self, factor: f32, screen_ndc: Vec2, plane_y: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let prev_zoom = if self.target_zoom.is_finite() {
            self.target_zoom
        } else {
            Self::MIN_ZOOM
        };
        let next_zoom = (prev_zoom * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        if (next_zoom - prev_zoom).abs() < 1e-5 {
            return;
        }

        let before = self.raycast_target_plane_y(screen_ndc, plane_y);
        self.target_zoom = next_zoom;
        let after = self.raycast_target_plane_y(screen_ndc, plane_y);

        if let (Some(wb), Some(wa)) = (before, after) {
            let delta = wb - wa;
            if delta.is_finite() {
                self.target_pan += delta;
            }
        }

        // Smoothly re-center pan as zoom returns toward 1.0.
        if next_zoom < prev_zoom && prev_zoom > Self::MIN_ZOOM {
            let ratio =
                ((next_zoom - Self::MIN_ZOOM) / (prev_zoom - Self::MIN_ZOOM)).clamp(0.0, 1.0);
            let pull = ratio.powf(0.85);
            self.target_pan *= pull;
        }

        self.clamp_pan();
    }

    /// Raycast an NDC point `(x, y) ∈ [-1, 1]` against horizontal plane `y = plane_y`
    /// using the **target** camera state (prevents lag/drift during rapid scrolling).
    fn raycast_target_plane_y(&self, ndc: Vec2, plane_y: f32) -> Option<Vec2> {
        let (eye, target) =
            self.view_vectors_for(self.target_zoom, self.target_pan, self.target_tilt_deg);
        let view = glam::Mat4::look_at_rh(eye, target, Vec3::Y);
        let proj = glam::Mat4::perspective_rh(
            Self::fov_y_for(self.target_zoom),
            self.viewport_aspect.max(0.4),
            0.1,
            40.0,
        );
        let inv = (proj * view).inverse();
        let unproj = |z: f32| -> Option<Vec3> {
            let p = inv * glam::Vec4::new(ndc.x, ndc.y, z, 1.0);
            (p.w.abs() > 1e-6).then(|| p.truncate() / p.w)
        };
        let near = unproj(0.0)?;
        let far = unproj(1.0)?;
        let dir = (far - near).normalize_or_zero();
        if dir.y.abs() < 1e-5 {
            return None;
        }
        let t = (plane_y - near.y) / dir.y;
        (t > 0.0).then(|| {
            let hit = near + dir * t;
            Vec2::new(hit.x, hit.z)
        })
    }

    pub fn adjust_tilt(&mut self, delta_deg: f32) {
        self.target_tilt_deg =
            (self.target_tilt_deg + delta_deg).clamp(Self::MIN_TILT_DEG, Self::MAX_TILT_DEG);
        self.clamp_pan();
    }

    pub fn add_pan(&mut self, delta: Vec2) {
        self.target_pan += delta;
        self.clamp_pan();
    }

    pub fn reset(&mut self) {
        self.target_zoom = 1.0;
        self.target_pan = Vec2::ZERO;
        self.target_tilt_deg = Self::DEFAULT_TILT_DEG;
    }

    pub fn is_default(&self) -> bool {
        (self.target_zoom - 1.0).abs() < 0.01
            && self.target_pan.length() < 0.01
            && (self.target_tilt_deg - Self::DEFAULT_TILT_DEG).abs() < 0.5
    }

    /// Returns `true` if the camera is still interpolating toward its target.
    pub fn is_animating(&self) -> bool {
        (self.zoom - self.target_zoom).abs() > 0.001
            || (self.pan - self.target_pan).length() > 0.001
            || (self.tilt_deg - self.target_tilt_deg).abs() > 0.05
    }

    /// Advance smooth exponential interpolation by `dt` seconds.
    pub fn tick(&mut self, dt: f32) -> bool {
        let alpha = 1.0 - (-12.0 * dt.clamp(0.0, 0.1)).exp();
        let before_z = self.zoom;
        let before_p = self.pan;
        let before_t = self.tilt_deg;
        self.zoom += (self.target_zoom - self.zoom) * alpha;
        self.pan += (self.target_pan - self.pan) * alpha;
        self.tilt_deg += (self.target_tilt_deg - self.tilt_deg) * alpha;

        if (self.zoom - self.target_zoom).abs() <= 0.001 {
            self.zoom = self.target_zoom;
        }
        if (self.pan - self.target_pan).length() <= 0.001 {
            self.pan = self.target_pan;
        }
        if (self.tilt_deg - self.target_tilt_deg).abs() <= 0.05 {
            self.tilt_deg = self.target_tilt_deg;
        }
        (self.zoom - before_z).abs() > 0.0001
            || (self.pan - before_p).length() > 0.0001
            || (self.tilt_deg - before_t).abs() > 0.01
    }

    /// Compute `(camera_pos, look_target)` for the active interpolated camera state.
    pub fn view_vectors(&self) -> (Vec3, Vec3) {
        self.view_vectors_for(self.zoom, self.pan, self.tilt_deg)
    }

    /// Compute `(camera_pos, look_target)` separating the 100% HUD framing offset
    /// from the zoom pivot so zooming transitions cleanly to the true book center.
    fn view_vectors_for(&self, zoom: f32, pan: Vec2, tilt_deg: f32) -> (Vec3, Vec3) {
        let safe_zoom = if zoom.is_finite() {
            zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            Self::MIN_ZOOM
        };
        let tilt = if tilt_deg.is_finite() {
            tilt_deg
        } else {
            Self::DEFAULT_TILT_DEG
        }
        .clamp(Self::MIN_TILT_DEG, Self::MAX_TILT_DEG)
        .to_radians();

        // Keep the subtle +Z framing offset ONLY at zoom == 1.0, fading smoothly out by 1.35x
        // so zooming centers symmetrically on the open spread instead of clipping the top edge.
        let offset_factor = 1.0 - smoothstep_f32(1.0, 1.35, safe_zoom);
        let persp_midpoint = -0.024 * tilt.sin() * (1.0 - offset_factor);
        let framing_z = Self::FRAMING_Z_OFFSET * offset_factor + persp_midpoint;

        let base_target = Vec3::new(0.0, 0.05, framing_z);
        // Optical FOV zoom: keep eye distance fixed so viewing angle and fore-edge
        // visibility remain identical across all zoom levels (zero parallax occlusion).
        let distance = Self::BASE_DISTANCE;
        // Keep a tiny z component at 0° so `look_at_rh` with `Vec3::Y` stays non-singular.
        let z_offset = (distance * tilt.sin()).max(0.02);
        let y_offset = distance * tilt.cos();
        let pan_x = if pan.x.is_finite() { pan.x } else { 0.0 };
        let pan_y = if pan.y.is_finite() { pan.y } else { 0.0 };
        let pan_3d = Vec3::new(pan_x, 0.0, pan_y);
        (
            base_target + pan_3d + Vec3::new(0.0, y_offset, z_offset),
            base_target + pan_3d,
        )
    }

    /// Discrete DPI tier height (in pixels) for page rasterization based on zoom.
    pub fn dpi_tier_height(&self) -> u32 {
        let z = if self.target_zoom.is_finite() {
            self.target_zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            Self::MIN_ZOOM
        };
        if z < 1.35 {
            1600
        } else if z < 2.2 {
            2400
        } else {
            3400
        }
    }

    /// Compute asymmetric HUD-aware pan bounds directly from the live camera frustum.
    fn clamp_pan(&mut self) {
        let z = if self.target_zoom.is_finite() {
            self.target_zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            Self::MIN_ZOOM
        };
        if z <= Self::MIN_ZOOM + 0.005 {
            self.target_pan = Vec2::ZERO;
            return;
        }
        let tilt = if self.target_tilt_deg.is_finite() {
            self.target_tilt_deg
        } else {
            Self::DEFAULT_TILT_DEG
        }
        .clamp(Self::MIN_TILT_DEG, Self::MAX_TILT_DEG)
        .to_radians();

        let distance = Self::BASE_DISTANCE;
        let half_vis_h = distance * (Self::fov_y_for(z) * 0.5).tan();
        let half_vis_w = half_vis_h * self.viewport_aspect.max(0.4);
        let half_vis_z = half_vis_h / tilt.cos().max(0.35);

        let book_hw = self.book_half_extents.x;
        let book_hh = self.book_half_extents.y;

        // Extra top/bottom clearance (~6% of book height) when zoomed in so the very top
        // and bottom lines can always clear the floating top and bottom HUD bars.
        let margin_fade = smoothstep_f32(1.0, 1.15, z);
        let margin_z = book_hh * 0.12 * margin_fade;
        let margin_x = book_hw * 0.04 * margin_fade;

        let offset_factor = 1.0 - smoothstep_f32(1.0, 1.35, z);
        let framing_z =
            Self::FRAMING_Z_OFFSET * offset_factor - 0.024 * tilt.sin() * (1.0 - offset_factor);

        let max_pan_x = (book_hw + margin_x - half_vis_w).max(0.0);
        // Asymmetric Z bounds relative to framing_z so top and bottom edges both reach HUD clearance.
        let min_pan_z = (-book_hh - margin_z + half_vis_z - framing_z).min(0.0);
        let max_pan_z = (book_hh + margin_z - half_vis_z - framing_z).max(0.0);

        self.target_pan.x = self.target_pan.x.clamp(-max_pan_x, max_pan_x);
        self.target_pan.y = self.target_pan.y.clamp(min_pan_z, max_pan_z);
    }
}

#[inline]
fn smoothstep_f32(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lamp_preset_cycles_full_loop() {
        let mut preset = LampPreset::WarmDesk;
        for _ in 0..LampPreset::ALL.len() {
            preset = preset.next();
        }
        assert_eq!(preset, LampPreset::WarmDesk);
    }

    #[test]
    fn paper_tone_cycles_full_loop() {
        let mut tone = PaperTone::NaturalCream;
        for _ in 0..PaperTone::ALL.len() {
            tone = tone.next();
        }
        assert_eq!(tone, PaperTone::NaturalCream);
    }

    #[test]
    fn light_dir_is_normalized_and_above_desk() {
        let settings = ReadingSettings::default();
        let dir = settings.light_dir();
        assert!((dir.length() - 1.0).abs() < 1e-5);
        assert!(dir.y > 0.2);
    }

    #[test]
    fn camera_zoom_clamps_and_resets() {
        let mut cam = CameraState::default();
        cam.adjust_zoom(100.0);
        assert_eq!(cam.target_zoom, CameraState::MAX_ZOOM);
        assert_eq!(cam.dpi_tier_height(), 3400);
        cam.adjust_zoom(0.001);
        assert_eq!(cam.target_zoom, CameraState::MIN_ZOOM);
        assert_eq!(cam.dpi_tier_height(), 1600);
        cam.adjust_zoom(f32::NAN);
        assert_eq!(cam.target_zoom, CameraState::MIN_ZOOM);
        cam.adjust_zoom(1.6);
        assert_eq!(cam.dpi_tier_height(), 2400);
        cam.reset();
        assert!(cam.is_default());
    }

    #[test]
    fn framing_offset_fades_out_when_zooming_in() {
        let mut cam = CameraState::default();
        let (_, t1) = cam.view_vectors();
        assert!(t1.z > 0.08); // 100% framing offset intact

        cam.zoom = 1.4;
        cam.target_zoom = 1.4;
        let (_, t2) = cam.view_vectors();
        assert!(t2.z.abs() < 0.02); // faded cleanly to geometric book center
    }

    #[test]
    fn optical_fov_zoom_keeps_distance_constant_and_narrows_fov() {
        let mut cam = CameraState::default();
        let (eye1, target1) = cam.view_vectors();
        let dist1 = (eye1 - target1).length();
        let fov1 = cam.fov_y_rad();

        cam.zoom = 2.0;
        cam.target_zoom = 2.0;
        let (eye2, target2) = cam.view_vectors();
        let dist2 = (eye2 - target2).length();
        let fov2 = cam.fov_y_rad();

        assert!((dist1 - dist2).abs() < 1e-4);
        assert!(fov2 < fov1);
        let half_tan_ratio = (fov1 * 0.5).tan() / (fov2 * 0.5).tan();
        assert!((half_tan_ratio - 2.0).abs() < 1e-4);
    }
}
