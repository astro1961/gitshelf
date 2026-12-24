use slint::winit_030::{
    CustomApplicationHandler, EventResult, WinitWindowAccessor,
    winit::{
        event::{MouseScrollDelta, TouchPhase, WindowEvent},
        event_loop::ActiveEventLoop,
        window::{Window, WindowId},
    },
};

/// Wayland `wl_pointer::axis` reports ~10–15 logical units per scroll detent,
/// whereas Slint's `winit` adapter maps `LineDelta(1.0)` to 60 logical px and
/// Chromium/GTK/Qt scale continuous touchpad deltas by ~3–4x.
///
/// Additionally, Slint 1.19's `Flickable` ignores the delta on `TouchPhase::Started`,
/// subtracts an 8px threshold on the first `Moved`, and stacks `carried_momentum`
/// across rapid repeated swipes on `TouchPhase::Ended` — causing slow drags and
/// jerky acceleration on Linux touchpads.
///
/// Forwarding `PixelDelta` events with `TouchPhase::Cancelled` applies each
/// system-scaled touchpad delta directly via `Flickable::scroll_move`, matching
/// browser-like linear scrolling while respecting compositor settings such as
/// Hyprland's `input:touchpad:scroll_factor`.
const WAYLAND_PIXEL_DELTA_SCALE: f64 = 3.0;

pub struct NativeTouchpadScroll;

fn normalize_scroll(
    delta: &MouseScrollDelta,
    phase: TouchPhase,
) -> Option<(MouseScrollDelta, TouchPhase)> {
    let MouseScrollDelta::PixelDelta(mut pixels) = *delta else {
        return None;
    };
    if phase == TouchPhase::Cancelled {
        return None;
    }
    pixels.x *= WAYLAND_PIXEL_DELTA_SCALE;
    pixels.y *= WAYLAND_PIXEL_DELTA_SCALE;
    Some((MouseScrollDelta::PixelDelta(pixels), TouchPhase::Cancelled))
}

impl CustomApplicationHandler for NativeTouchpadScroll {
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _: WindowId,
        _: Option<&Window>,
        slint_window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        if let Some(window) = slint_window
            && let WindowEvent::MouseWheel {
                device_id,
                delta,
                phase,
            } = event
            && let Some((delta, phase)) = normalize_scroll(delta, *phase)
        {
            let normalized = WindowEvent::MouseWheel {
                device_id: *device_id,
                delta,
                phase,
            };
            if window
                .dispatch_winit_window_event(event_loop, &normalized)
                .is_ok()
            {
                return EventResult::PreventDefault;
            }
        }
        EventResult::Propagate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_pixel_deltas_and_preserves_mouse_wheel_detents() {
        let delta = MouseScrollDelta::PixelDelta((2.0, -4.0).into());
        assert_eq!(
            normalize_scroll(&delta, TouchPhase::Started),
            Some((
                MouseScrollDelta::PixelDelta((6.0, -12.0).into()),
                TouchPhase::Cancelled,
            ))
        );
        assert_eq!(
            normalize_scroll(&delta, TouchPhase::Moved),
            Some((
                MouseScrollDelta::PixelDelta((6.0, -12.0).into()),
                TouchPhase::Cancelled,
            ))
        );
        // Avoid re-processing already-normalized events dispatched back into winit
        assert_eq!(normalize_scroll(&delta, TouchPhase::Cancelled), None);
        // Discrete mouse wheel detents pass through untouched
        assert_eq!(
            normalize_scroll(&MouseScrollDelta::LineDelta(0.0, 1.0), TouchPhase::Moved),
            None
        );
    }
}
