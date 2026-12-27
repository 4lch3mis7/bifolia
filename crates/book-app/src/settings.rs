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

    pub fn adjust_zoom(&mut self, factor: f32) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let base = if self.target_zoom.is_finite() {
            self.target_zoom
        } else {
            Self::MIN_ZOOM
        };
        self.target_zoom = (base * factor).clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        self.clamp_pan();
    }

    pub fn adjust_tilt(&mut self, delta_deg: f32) {
        self.target_tilt_deg =
            (self.target_tilt_deg + delta_deg).clamp(Self::MIN_TILT_DEG, Self::MAX_TILT_DEG);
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

    /// Compute `(camera_pos, look_target)` for the telephoto `30°` FOV with clean desk margin below.
    pub fn view_vectors(&self) -> (Vec3, Vec3) {
        // Shift target slightly forward (+Z) and pull back ~6% so the bottom toolbar & ribbon tail
        // sit cleanly on dark walnut margin without clipping.
        let base_target = Vec3::new(0.0, 0.05, 0.095);
        let safe_zoom = if self.zoom.is_finite() {
            self.zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM)
        } else {
            Self::MIN_ZOOM
        };
        let distance = (4.06 / safe_zoom).max(0.5);
        let tilt = if self.tilt_deg.is_finite() {
            self.tilt_deg
        } else {
            Self::DEFAULT_TILT_DEG
        }
        .clamp(Self::MIN_TILT_DEG, Self::MAX_TILT_DEG)
        .to_radians();
        // Keep a tiny z component at 0° so `look_at_rh` with `Vec3::Y` stays non-singular.
        let z_offset = (distance * tilt.sin()).max(0.02);
        let y_offset = distance * tilt.cos();
        let pan_x = if self.pan.x.is_finite() { self.pan.x } else { 0.0 };
        let pan_y = if self.pan.y.is_finite() { self.pan.y } else { 0.0 };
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

    fn clamp_pan(&mut self) {
        let max_pan_x = (self.target_zoom - 0.95).max(0.0) * 0.95;
        let max_pan_z = (self.target_zoom - 0.95).max(0.0) * 0.72;
        self.target_pan.x = self.target_pan.x.clamp(-max_pan_x, max_pan_x);
        self.target_pan.y = self.target_pan.y.clamp(-max_pan_z, max_pan_z);
    }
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
}
