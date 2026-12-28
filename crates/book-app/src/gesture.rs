use std::time::{Duration, Instant};

use winit::event::TouchPhase;

/// Direction of a touchpad horizontal page-turn swipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDirection {
    Next,
    Prev,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GestureAxis {
    Undecided,
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GesturePhase {
    Idle,
    Tracking,
    Cooldown,
}

/// Output emitted by [`TouchpadGesture`] for a single `PixelDelta` or idle poll.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GestureAction {
    None,
    SwipeUpdate {
        direction: SwipeDirection,
        /// Normalized curl progress in `[0.0, 1.0]`.
        progress: f32,
    },
    SwipeRelease {
        commit: bool,
    },
    VerticalZoom {
        delta_y: f32,
    },
}

/// Two-finger Wayland/libinput & Windows Precision Touchpad gesture state machine
/// with axis locking, velocity tracking, live curl scrubbing, and trailing momentum suppression.
pub struct TouchpadGesture {
    phase: GesturePhase,
    axis: GestureAxis,
    acc_x: f32,
    acc_y: f32,
    cum_x: f32,
    /// Smoothed horizontal velocity in logical px/s (aligned with swipe sign).
    velocity_px_s: f32,
    direction: Option<SwipeDirection>,
    last_event: Option<Instant>,
    last_swipe_dist: f32,
    /// Whether the active gesture was driven by `LineDelta` (Windows Precision Touchpad,
    /// which omits `TouchPhase::Started`/`Ended` and carries longer inertia).
    line_delta_mode: bool,
}

impl Default for TouchpadGesture {
    fn default() -> Self {
        Self::new()
    }
}

impl TouchpadGesture {
    /// Minimum pixel motion before locking to Horizontal or Vertical.
    pub const DEADZONE_PX: f32 = 10.0;
    /// Conversion factor from `MouseScrollDelta::LineDelta` to equivalent scrub pixels.
    pub const PIXELS_PER_LINE: f32 = 54.0;
    /// Idle gap that treats the next event as a fresh gesture if compositor omits `Started`.
    pub const NEW_GESTURE_GAP: Duration = Duration::from_millis(120);
    /// Idle gap after horizontal `PixelDelta` movement that snaps/releases the curled page.
    pub const RELEASE_IDLE_GAP: Duration = Duration::from_millis(90);
    /// Idle gap after horizontal `LineDelta` movement (Windows never emits `TouchPhase::Ended`).
    pub const LINE_RELEASE_IDLE_GAP: Duration = Duration::from_millis(140);
    /// Quiet period required before accepting a new `PixelDelta` gesture after commit/cancel.
    pub const COOLDOWN_GAP: Duration = Duration::from_millis(180);
    /// Longer quiet period for Windows Precision Touchpad `LineDelta` inertia.
    pub const LINE_COOLDOWN_GAP: Duration = Duration::from_millis(350);
    /// Base horizontal swipe distance (logical px) for a full 0 -> 1 page curl.
    pub const SWIPE_DISTANCE_PX: f32 = 260.0;
    /// Progress threshold to commit a slow swipe on release.
    pub const COMMIT_PROGRESS: f32 = 0.25;
    /// Smoothed flick speed (px/s) that commits even below `COMMIT_PROGRESS`.
    pub const FLICK_VELOCITY_PX_S: f32 = 420.0;

    pub fn new() -> Self {
        Self {
            phase: GesturePhase::Idle,
            axis: GestureAxis::Undecided,
            acc_x: 0.0,
            acc_y: 0.0,
            cum_x: 0.0,
            velocity_px_s: 0.0,
            direction: None,
            last_event: None,
            last_swipe_dist: Self::SWIPE_DISTANCE_PX,
            line_delta_mode: false,
        }
    }

    fn release_gap(&self) -> Duration {
        if self.line_delta_mode {
            Self::LINE_RELEASE_IDLE_GAP
        } else {
            Self::RELEASE_IDLE_GAP
        }
    }

    fn cooldown_gap(&self) -> Duration {
        if self.line_delta_mode {
            Self::LINE_COOLDOWN_GAP
        } else {
            Self::COOLDOWN_GAP
        }
    }

    /// Return the next idle timer deadline (release fallback or cooldown expiry), if active.
    pub fn next_deadline(&self) -> Option<Instant> {
        let last = self.last_event?;
        match self.phase {
            GesturePhase::Tracking if self.axis == GestureAxis::Horizontal => {
                Some(last + self.release_gap())
            }
            GesturePhase::Cooldown => Some(last + self.cooldown_gap()),
            _ => None,
        }
    }

    /// Cancel any active gesture immediately (e.g., when switching modes or opening a PDF).
    pub fn reset(&mut self) {
        self.phase = GesturePhase::Idle;
        self.axis = GestureAxis::Undecided;
        self.acc_x = 0.0;
        self.acc_y = 0.0;
        self.cum_x = 0.0;
        self.velocity_px_s = 0.0;
        self.direction = None;
        self.last_event = None;
        self.line_delta_mode = false;
    }

    /// Advance idle release / cooldown timers.
    pub fn poll_idle(&mut self, now: Instant) -> GestureAction {
        let Some(last) = self.last_event else {
            return GestureAction::None;
        };
        let elapsed = now.saturating_duration_since(last);

        match self.phase {
            GesturePhase::Tracking
                if self.axis == GestureAxis::Horizontal && elapsed >= self.release_gap() =>
            {
                return self.finish_swipe(now);
            }
            GesturePhase::Cooldown if elapsed >= self.cooldown_gap() => {
                self.reset();
            }
            _ => {}
        }
        GestureAction::None
    }

    /// Default horizontal sign adjustment for `LineDelta` events.
    /// `winit` negates Win32 `WM_MOUSEHWHEEL` assuming wheel-tilt polarity, which is
    /// opposite to Wayland's `PixelDelta.x` on default Windows Precision Touchpad settings.
    #[inline]
    pub const fn default_line_dx_sign() -> f32 {
        if cfg!(target_os = "windows") {
            -1.0
        } else {
            1.0
        }
    }

    /// Feed a `MouseScrollDelta::LineDelta` event (Windows Precision Touchpad) scaled into
    /// equivalent pixel space with longer idle release and inertia cooldown guards.
    pub fn handle_line_delta(
        &mut self,
        raw_lx: f32,
        raw_ly: f32,
        touch_phase: TouchPhase,
        scale_factor: f32,
        invert_swipe: bool,
        now: Instant,
    ) -> GestureAction {
        self.handle_line_delta_with_sign(
            raw_lx,
            raw_ly,
            Self::default_line_dx_sign(),
            touch_phase,
            scale_factor,
            invert_swipe,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn handle_line_delta_with_sign(
        &mut self,
        raw_lx: f32,
        raw_ly: f32,
        dx_sign: f32,
        touch_phase: TouchPhase,
        scale_factor: f32,
        invert_swipe: bool,
        now: Instant,
    ) -> GestureAction {
        let scale = scale_factor.clamp(0.5, 4.0);
        let px_per_line = Self::PIXELS_PER_LINE * scale;
        self.handle_scroll_inner(
            raw_lx * dx_sign * px_per_line,
            raw_ly * px_per_line,
            touch_phase,
            scale,
            invert_swipe,
            true,
            now,
        )
    }

    /// Feed a `MouseScrollDelta::PixelDelta` event with its `TouchPhase`.
    pub fn handle_pixel_delta(
        &mut self,
        raw_dx: f32,
        raw_dy: f32,
        touch_phase: TouchPhase,
        scale_factor: f32,
        invert_swipe: bool,
        now: Instant,
    ) -> GestureAction {
        self.handle_scroll_inner(
            raw_dx,
            raw_dy,
            touch_phase,
            scale_factor,
            invert_swipe,
            false,
            now,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_scroll_inner(
        &mut self,
        raw_dx: f32,
        raw_dy: f32,
        touch_phase: TouchPhase,
        scale_factor: f32,
        invert_swipe: bool,
        is_line_delta: bool,
        now: Instant,
    ) -> GestureAction {
        if !raw_dx.is_finite() || !raw_dy.is_finite() {
            return GestureAction::None;
        }
        let scale = scale_factor.clamp(0.5, 4.0);
        let swipe_dist = (Self::SWIPE_DISTANCE_PX * scale).max(120.0);
        self.last_swipe_dist = swipe_dist;
        let deadzone = Self::DEADZONE_PX * scale;

        // Track elapsed time before updating `last_event`.
        let dt_opt = self
            .last_event
            .map(|prev| now.saturating_duration_since(prev));

        // Compositor-signaled end/cancel releases an active horizontal swipe immediately.
        if matches!(touch_phase, TouchPhase::Ended | TouchPhase::Cancelled) {
            if self.phase == GesturePhase::Tracking && self.axis == GestureAxis::Horizontal {
                return self.finish_swipe(now);
            }
            self.last_event = Some(now);
            self.phase = GesturePhase::Idle;
            self.axis = GestureAxis::Undecided;
            self.acc_x = 0.0;
            self.acc_y = 0.0;
            return GestureAction::None;
        }

        // Start of a brand-new touch gesture always breaks cooldown.
        if touch_phase == TouchPhase::Started {
            self.begin_tracking(now, is_line_delta);
        } else if self.phase == GesturePhase::Cooldown {
            // Suppress decaying kinetic tail unless a clean cooldown gap elapsed.
            if let Some(gap) = dt_opt
                && gap >= self.cooldown_gap()
            {
                self.begin_tracking(now, is_line_delta);
            } else {
                self.last_event = Some(now);
                return GestureAction::None;
            }
        } else if self.phase == GesturePhase::Idle
            || dt_opt.is_some_and(|gap| gap > Self::NEW_GESTURE_GAP)
        {
            self.begin_tracking(now, is_line_delta);
        } else {
            self.line_delta_mode |= is_line_delta;
        }

        let dt_s = dt_opt
            .map(|d| d.as_secs_f32().clamp(0.002, 0.12))
            .unwrap_or(0.016);
        self.last_event = Some(now);

        // Apply optional natural-scroll inversion to horizontal page swipes.
        let dx = if invert_swipe { -raw_dx } else { raw_dx };

        // Lock axis once accumulated motion crosses the deadzone.
        if self.axis == GestureAxis::Undecided {
            self.acc_x += dx;
            self.acc_y += raw_dy;
            if self.acc_x.abs() >= deadzone || self.acc_y.abs() >= deadzone {
                if self.acc_x.abs() > self.acc_y.abs() * 1.25 {
                    self.axis = GestureAxis::Horizontal;
                    self.cum_x = self.acc_x;
                    // Negative dx (fingers moving left) turns forward to next spread.
                    self.direction = Some(if self.acc_x < 0.0 {
                        SwipeDirection::Next
                    } else {
                        SwipeDirection::Prev
                    });
                    let progress = (self.cum_x.abs() / swipe_dist).clamp(0.0, 1.0);
                    return GestureAction::SwipeUpdate {
                        direction: self.direction.unwrap_or(SwipeDirection::Next),
                        progress,
                    };
                } else {
                    self.axis = GestureAxis::Vertical;
                    return GestureAction::VerticalZoom {
                        delta_y: self.acc_y,
                    };
                }
            }
            return GestureAction::None;
        }

        match self.axis {
            GestureAxis::Horizontal => {
                let dir = self.direction.unwrap_or(SwipeDirection::Next);
                let signed_dx = match dir {
                    SwipeDirection::Next => -dx,
                    SwipeDirection::Prev => dx,
                };
                self.cum_x = (self.cum_x + dx).clamp(-swipe_dist, swipe_dist);
                // Keep progress strictly non-negative in the locked swipe direction.
                let dir_cum = match dir {
                    SwipeDirection::Next => (-self.cum_x).max(0.0),
                    SwipeDirection::Prev => self.cum_x.max(0.0),
                };
                let inst_vel = (signed_dx / scale) / dt_s;
                self.velocity_px_s = self.velocity_px_s * 0.55 + inst_vel * 0.45;
                let progress = (dir_cum / swipe_dist).clamp(0.0, 1.0);
                GestureAction::SwipeUpdate {
                    direction: dir,
                    progress,
                }
            }
            GestureAxis::Vertical => GestureAction::VerticalZoom { delta_y: raw_dy },
            GestureAxis::Undecided => GestureAction::None,
        }
    }

    fn begin_tracking(&mut self, now: Instant, is_line_delta: bool) {
        self.phase = GesturePhase::Tracking;
        self.axis = GestureAxis::Undecided;
        self.acc_x = 0.0;
        self.acc_y = 0.0;
        self.cum_x = 0.0;
        self.velocity_px_s = 0.0;
        self.direction = None;
        self.last_event = Some(now);
        self.line_delta_mode = is_line_delta;
    }

    fn finish_swipe(&mut self, now: Instant) -> GestureAction {
        let dir = self.direction.unwrap_or(SwipeDirection::Next);
        let dir_cum = match dir {
            SwipeDirection::Next => (-self.cum_x).max(0.0),
            SwipeDirection::Prev => self.cum_x.max(0.0),
        };
        let progress = (dir_cum / self.last_swipe_dist.max(120.0)).clamp(0.0, 1.0);
        let commit =
            progress >= Self::COMMIT_PROGRESS || self.velocity_px_s >= Self::FLICK_VELOCITY_PX_S;

        self.phase = GesturePhase::Cooldown;
        self.axis = GestureAxis::Undecided;
        self.acc_x = 0.0;
        self.acc_y = 0.0;
        self.cum_x = 0.0;
        self.velocity_px_s = 0.0;
        self.direction = None;
        self.last_event = Some(now);
        GestureAction::SwipeRelease { commit }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_swipe_locks_axis_and_suppresses_vertical_zoom() {
        let mut g = TouchpadGesture::new();
        let t0 = Instant::now();
        let a = g.handle_pixel_delta(-30.0, 4.0, TouchPhase::Started, 1.0, false, t0);
        assert!(matches!(
            a,
            GestureAction::SwipeUpdate {
                direction: SwipeDirection::Next,
                ..
            }
        ));

        // Even a large vertical wobble after lock stays Horizontal (no zoom wobble).
        let b = g.handle_pixel_delta(
            -20.0,
            60.0,
            TouchPhase::Moved,
            1.0,
            false,
            t0 + Duration::from_millis(16),
        );
        assert!(matches!(b, GestureAction::SwipeUpdate { .. }));
    }

    #[test]
    fn release_commits_on_progress_or_quick_flick_and_guards_momentum() {
        let mut g = TouchpadGesture::new();
        let t0 = Instant::now();
        // Fast short flick (< 0.25 progress, high velocity).
        let _ = g.handle_pixel_delta(-20.0, 0.0, TouchPhase::Started, 1.0, false, t0);
        let _ = g.handle_pixel_delta(
            -24.0,
            0.0,
            TouchPhase::Moved,
            1.0,
            false,
            t0 + Duration::from_millis(12),
        );
        let rel = g.handle_pixel_delta(
            0.0,
            0.0,
            TouchPhase::Ended,
            1.0,
            false,
            t0 + Duration::from_millis(24),
        );
        assert_eq!(rel, GestureAction::SwipeRelease { commit: true });

        // Trailing kinetic momentum events within 180ms are discarded.
        let tail = g.handle_pixel_delta(
            -40.0,
            0.0,
            TouchPhase::Moved,
            1.0,
            false,
            t0 + Duration::from_millis(80),
        );
        assert_eq!(tail, GestureAction::None);

        // Fresh Started gesture immediately breaks cooldown.
        let fresh = g.handle_pixel_delta(
            20.0,
            0.0,
            TouchPhase::Started,
            1.0,
            false,
            t0 + Duration::from_millis(120),
        );
        assert!(matches!(
            fresh,
            GestureAction::SwipeUpdate {
                direction: SwipeDirection::Prev,
                ..
            }
        ));
    }

    #[test]
    fn line_delta_scrubs_releases_on_idle_and_guards_windows_inertia() {
        let mut g = TouchpadGesture::new();
        let t0 = Instant::now();
        let sign = TouchpadGesture::default_line_dx_sign();
        // Fractional Windows Precision Touchpad events always arrive as TouchPhase::Moved.
        // Multiply by `default_line_dx_sign()` so the test asserts the normalized direction
        // accurately on both Linux (sign = 1.0) and Windows (sign = -1.0).
        let a = g.handle_line_delta(-0.6 * sign, 0.0, TouchPhase::Moved, 1.0, false, t0);
        assert!(matches!(
            a,
            GestureAction::SwipeUpdate {
                direction: SwipeDirection::Next,
                ..
            }
        ));
        let b = g.handle_line_delta(
            -0.9 * sign,
            0.05,
            TouchPhase::Moved,
            1.0,
            false,
            t0 + Duration::from_millis(20),
        );
        assert!(matches!(b, GestureAction::SwipeUpdate { .. }));

        // Before 140ms idle, swipe stays open.
        assert_eq!(
            g.poll_idle(t0 + Duration::from_millis(120)),
            GestureAction::None
        );
        // After 140ms idle, commits cleanly.
        assert_eq!(
            g.poll_idle(t0 + Duration::from_millis(170)),
            GestureAction::SwipeRelease { commit: true }
        );

        // Windows inertia within 350ms cooldown is discarded.
        assert_eq!(
            g.handle_line_delta(
                -sign,
                0.0,
                TouchPhase::Moved,
                1.0,
                false,
                t0 + Duration::from_millis(380),
            ),
            GestureAction::None
        );

        // After >= 350ms quiet gap, a new swipe starts cleanly.
        let next = g.handle_line_delta(
            0.6 * sign,
            0.0,
            TouchPhase::Moved,
            1.0,
            false,
            t0 + Duration::from_millis(750),
        );
        assert!(matches!(
            next,
            GestureAction::SwipeUpdate {
                direction: SwipeDirection::Prev,
                ..
            }
        ));
    }

    #[test]
    fn windows_line_dx_sign_matches_wayland_direction() {
        let mut g = TouchpadGesture::new();
        let t0 = Instant::now();
        // On Windows default Precision Touchpad, swiping LEFT emits `+1.0` after winit's negation;
        // applying Windows dx_sign (-1.0) maps it to Next spread (matching Wayland PixelDelta < 0).
        let a = g.handle_line_delta_with_sign(0.8, 0.0, -1.0, TouchPhase::Moved, 1.0, false, t0);
        assert!(matches!(
            a,
            GestureAction::SwipeUpdate {
                direction: SwipeDirection::Next,
                ..
            }
        ));
    }

    #[test]
    fn invert_swipe_flips_direction() {
        let mut g = TouchpadGesture::new();
        let t0 = Instant::now();
        let a = g.handle_pixel_delta(-25.0, 0.0, TouchPhase::Started, 1.0, true, t0);
        assert!(matches!(
            a,
            GestureAction::SwipeUpdate {
                direction: SwipeDirection::Prev,
                ..
            }
        ));
    }
}
