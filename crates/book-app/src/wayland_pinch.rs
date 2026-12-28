//! Native Wayland pinch-to-zoom listener via `zwp_pointer_gestures_v1`.
//!
//! `winit 0.30` only emits `WindowEvent::PinchGesture` on macOS and iOS. On Wayland
//! compositors such as Hyprland, Sway, GNOME, and KWin, two-finger pinch gestures are
//! delivered over `zwp_pointer_gestures_v1`. This module attaches a lightweight private
//! `wl_event_queue` to `winit`'s existing `wl_display` (non-owning) and drains pinch
//! scale factors non-blockingly on the main thread inside `about_to_wait` / `RedrawRequested`.

use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use wayland_client::backend::Backend;
use wayland_client::protocol::{wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::wp::pointer_gestures::zv1::client::{
    zwp_pointer_gesture_pinch_v1, zwp_pointer_gestures_v1,
};
use winit::window::Window;

/// Non-blocking Wayland pinch-to-zoom listener bound to `winit`'s display connection.
///
/// **Drop order:** Must be dropped *before* the `winit::window::Window` whose
/// `wl_display*` it borrows.
pub struct WaylandPinchListener {
    queue: EventQueue<PinchState>,
    state: PinchState,
    // Keep the borrowed `Connection` alive while `queue` and protocol proxies exist.
    // `Backend::from_foreign_display` sets `owns_display = false`, so dropping this
    // never closes `winit`'s Wayland display.
    _conn: Connection,
}

#[derive(Default)]
struct PinchState {
    seat: Option<wl_seat::WlSeat>,
    gestures: Option<zwp_pointer_gestures_v1::ZwpPointerGesturesV1>,
    pointer: Option<wl_pointer::WlPointer>,
    pinch: Option<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1>,
    active: bool,
    prev_scale: f64,
    pending_factors: Vec<f32>,
}

impl WaylandPinchListener {
    /// Attempt to bind `zwp_pointer_gestures_v1` on a Wayland window.
    /// Returns `None` gracefully on X11 or if the compositor lacks pointer gestures.
    pub fn try_new(window: &Window) -> Option<Self> {
        let display_handle = window.display_handle().ok()?;
        let RawDisplayHandle::Wayland(wd) = display_handle.as_raw() else {
            return None;
        };

        // SAFETY: `wd.display` is a valid `wl_display*` owned by `winit`'s event loop/window.
        // `Backend::from_foreign_display` does NOT take ownership (`owns_display = false`),
        // and callers guarantee `WaylandPinchListener` is dropped before `window`.
        let backend = unsafe { Backend::from_foreign_display(wd.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let mut queue: EventQueue<PinchState> = conn.new_event_queue();
        let qh = queue.handle();
        let mut state = PinchState::default();

        let _registry = conn.display().get_registry(&qh, ());
        if let Err(err) = queue.roundtrip(&mut state) {
            log::debug!("wayland pinch listener registry roundtrip failed: {err}");
            return None;
        }

        let (Some(seat), Some(gestures)) = (state.seat.clone(), state.gestures.clone()) else {
            log::debug!("wayland compositor does not expose wl_seat + zwp_pointer_gestures_v1");
            return None;
        };

        let pointer = seat.get_pointer(&qh, ());
        let pinch = gestures.get_pinch_gesture(&pointer, &qh, ());
        state.pointer = Some(pointer);
        state.pinch = Some(pinch);
        let _ = queue.roundtrip(&mut state);

        log::info!("enabled native Wayland pinch-to-zoom (zwp_pointer_gestures_v1)");
        Some(Self {
            queue,
            state,
            _conn: conn,
        })
    }

    /// Non-blockingly drain any queued pinch scale factors since the last poll.
    pub fn poll_factors(&mut self) -> Vec<f32> {
        let _ = self.queue.dispatch_pending(&mut self.state);
        std::mem::take(&mut self.state.pending_factors)
    }
}

impl Drop for WaylandPinchListener {
    fn drop(&mut self) {
        if let Some(pinch) = self.state.pinch.take() {
            pinch.destroy();
        }
        if let Some(pointer) = self.state.pointer.take() {
            pointer.release();
        }
        if let Some(gestures) = self.state.gestures.take() {
            gestures.release();
        }
        if let Some(seat) = self.state.seat.take() {
            seat.release();
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for PinchState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" if state.seat.is_none() => {
                    let seat = registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(8), qh, ());
                    state.seat = Some(seat);
                }
                "zwp_pointer_gestures_v1" if state.gestures.is_none() => {
                    let gestures = registry
                        .bind::<zwp_pointer_gestures_v1::ZwpPointerGesturesV1, _, _>(
                            name,
                            version.min(3),
                            qh,
                            (),
                        );
                    state.gestures = Some(gestures);
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for PinchState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for PinchState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_pointer::WlPointer,
        _event: wl_pointer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_pointer_gestures_v1::ZwpPointerGesturesV1, ()> for PinchState {
    fn event(
        _state: &mut Self,
        _proxy: &zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
        _event: zwp_pointer_gestures_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1, ()> for PinchState {
    fn event(
        state: &mut Self,
        _proxy: &zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
        event: zwp_pointer_gesture_pinch_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_pointer_gesture_pinch_v1::Event::Begin { .. } => {
                state.active = true;
                state.prev_scale = 1.0;
            }
            zwp_pointer_gesture_pinch_v1::Event::Update { scale, .. } => {
                if state.active && state.prev_scale > 0.01 && scale.is_finite() && scale > 0.01 {
                    let factor = (scale / state.prev_scale).clamp(0.75, 1.35) as f32;
                    state.prev_scale = scale;
                    if (factor - 1.0).abs() > 0.0005 {
                        state.pending_factors.push(factor);
                    }
                }
            }
            zwp_pointer_gesture_pinch_v1::Event::End { .. } => {
                state.active = false;
                state.prev_scale = 1.0;
            }
            _ => {}
        }
    }
}
