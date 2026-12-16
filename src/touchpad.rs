use slint::winit_030::{
    CustomApplicationHandler, EventResult, WinitWindowAccessor,
    winit::{
        event::{MouseScrollDelta, WindowEvent},
        event_loop::ActiveEventLoop,
        window::{Window, WindowId},
    },
};
use std::{cell::Cell, rc::Rc};

pub struct TouchpadSpeed(pub Rc<Cell<i32>>);

fn scaled_delta(delta: &MouseScrollDelta, percent: i32) -> Option<MouseScrollDelta> {
    let MouseScrollDelta::PixelDelta(mut pixels) = *delta else {
        return None;
    };
    if percent == 100 {
        return None;
    }
    let factor = f64::from(percent.clamp(40, 300)) / 100.;
    pixels.x *= factor;
    pixels.y *= factor;
    Some(MouseScrollDelta::PixelDelta(pixels))
}

impl CustomApplicationHandler for TouchpadSpeed {
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _: WindowId,
        _: Option<&Window>,
        slint_window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        // Forward through Slint's normal dispatcher to retain gesture phases,
        // cursor position and native DPI handling. Wheel detents pass through.
        if let Some(window) = slint_window
            && let WindowEvent::MouseWheel {
                device_id,
                delta,
                phase,
            } = event
            && let Some(delta) = scaled_delta(delta, self.0.get())
        {
            let scaled = WindowEvent::MouseWheel {
                device_id: *device_id,
                delta,
                phase: *phase,
            };
            if window
                .dispatch_winit_window_event(event_loop, &scaled)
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
    fn scales_pixels_and_preserves_wheel_and_default_speed() {
        let delta = MouseScrollDelta::PixelDelta((10., -20.).into());
        assert_eq!(
            scaled_delta(&delta, 160),
            Some(MouseScrollDelta::PixelDelta((16., -32.).into()))
        );
        assert_eq!(scaled_delta(&delta, 100), None);
        assert_eq!(
            scaled_delta(&MouseScrollDelta::LineDelta(0., 1.), 160),
            None
        );
    }
}
