use slint::winit_030::{
    CustomApplicationHandler, EventResult, WinitWindowAccessor,
    winit::{
        event::{DeviceId, MouseScrollDelta, TouchPhase, WindowEvent},
        event_loop::ActiveEventLoop,
        platform::wayland::ActiveEventLoopExtWayland,
        window::{Window, WindowId},
    },
};
use std::time::{Duration, Instant};

// Accumulate winit's physical pixels. Slint converts the synthetic wheel event
// to logical coordinates once, at the current window scale.
const GAIN: f64 = 3.;
const MIN_GLIDE_SPEED: f64 = 220.; // physical pixels per second
const MAX_GLIDE: f64 = 220.; // physical pixels after release

#[derive(Default)]
struct Axis {
    pending: f64,
    velocity: f64,
    glide: f64,
    last_sample: Option<Instant>,
    last_frame: Option<Instant>,
}

impl Axis {
    fn active(&self) -> bool {
        self.pending != 0. || self.glide != 0.
    }

    fn push(&mut self, delta: f64, phase: TouchPhase, now: Instant) {
        let delta = delta * GAIN;
        if phase == TouchPhase::Started {
            // Keep unpainted drag in the same direction, never the previous fling.
            let pending = if delta * self.pending > 0. {
                self.pending
            } else {
                0.
            };
            *self = Self {
                pending,
                ..Self::default()
            };
        } else if delta * (self.pending + self.glide) < 0. {
            *self = Self::default();
        }

        let gap = self.last_sample.map(|t| now.duration_since(t));
        if delta != 0. {
            self.glide = 0.;
            self.pending += delta;
            if let Some(dt) = gap.filter(|dt| *dt <= Duration::from_millis(100)) {
                // Wayland can deliver several samples in one event-loop turn.
                let dt = dt.as_secs_f64().max(0.005);
                let weight = 1. - (-dt / 0.035).exp();
                self.velocity += (delta / dt - self.velocity) * weight;
            } else {
                // A long gap invalidates the speed estimate. Keep any unpainted drag.
                self.velocity = 0.;
            }
            self.last_sample = Some(now);
        }

        if phase == TouchPhase::Ended {
            if gap.is_some_and(|dt| dt < Duration::from_millis(45))
                && self.velocity.abs() > MIN_GLIDE_SPEED
            {
                self.glide = (self.velocity * 0.080).clamp(-MAX_GLIDE, MAX_GLIDE);
            }
            self.velocity = 0.;
            self.last_sample = None;
        }
    }

    fn step(&mut self, now: Instant) -> f64 {
        if !self.active() {
            return 0.;
        }
        let dt = self
            .last_frame
            .replace(now)
            .map_or(1. / 60., |t| now.duration_since(t).as_secs_f64())
            .clamp(0.001, 0.040);
        // Follow the fingers closely, then ease out the short release distance.
        // Drain the final fraction so we stop scheduling redraws.
        let take = |remaining: &mut f64, tau: f64| {
            let step = if remaining.abs() <= 0.2 {
                *remaining
            } else {
                *remaining * (1. - (-dt / tau).exp())
            };
            *remaining -= step;
            step
        };
        take(&mut self.pending, 0.028) + take(&mut self.glide, 0.090)
    }
}

#[derive(Default)]
pub struct TouchpadScroll {
    source: Option<(WindowId, DeviceId)>,
    x: Axis,
    y: Axis,
}

impl TouchpadScroll {
    fn active(&self) -> bool {
        self.x.active() || self.y.active()
    }

    fn wheel(
        &mut self,
        source: (WindowId, DeviceId),
        delta: MouseScrollDelta,
        phase: TouchPhase,
        now: Instant,
    ) -> bool {
        let pixels = match delta {
            MouseScrollDelta::PixelDelta(p) if phase != TouchPhase::Cancelled => p,
            _ => {
                *self = Self::default();
                return false;
            }
        };
        if self.source != Some(source) {
            *self = Self {
                source: Some(source),
                ..Self::default()
            };
        }
        self.x.push(pixels.x, phase, now);
        self.y.push(pixels.y, phase, now);
        true
    }

    fn frame(&mut self, id: WindowId, now: Instant) -> Option<WindowEvent> {
        let (owner, device_id) = self.source?;
        if owner != id || !self.active() {
            return None;
        }
        // In Slint 1.19 Cancelled applies the delta directly without
        // starting a second Flickable animation on finger release.
        let pixels = (self.x.step(now), self.y.step(now));
        Some(WindowEvent::MouseWheel {
            device_id,
            delta: MouseScrollDelta::PixelDelta(pixels.into()),
            phase: TouchPhase::Cancelled,
        })
    }
}

impl CustomApplicationHandler for TouchpadScroll {
    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        winit_window: Option<&Window>,
        slint_window: Option<&slint::Window>,
        event: &WindowEvent,
    ) -> EventResult {
        let (Some(window), Some(ui)) = (winit_window, slint_window) else {
            return EventResult::Propagate;
        };
        if !event_loop.is_wayland() {
            return EventResult::Propagate;
        }

        match event {
            WindowEvent::MouseWheel {
                device_id,
                delta,
                phase,
                ..
            } => {
                if self.wheel((id, *device_id), *delta, *phase, Instant::now()) {
                    if self.active() {
                        window.request_redraw();
                    }
                    return EventResult::PreventDefault;
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(movement) = self.frame(id, Instant::now()) {
                    if ui
                        .dispatch_winit_window_event(event_loop, &movement)
                        .is_err()
                    {
                        *self = Self::default();
                        tracing::warn!("Could not dispatch touchpad scroll frame");
                    } else if self.active() {
                        window.request_redraw();
                    }
                }
            }
            WindowEvent::CursorLeft { .. }
            | WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::KeyboardInput { .. }
            | WindowEvent::Focused(false)
            | WindowEvent::Occluded(true)
            | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::Destroyed => *self = Self::default(),
            _ => {}
        }
        EventResult::Propagate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn finish(axis: &mut Axis, start: Instant, interval: u64) -> f64 {
        let mut total = 0.;
        for i in 1..=150 {
            if !axis.active() {
                return total;
            }
            total += axis.step(start + ms(i * interval));
        }
        panic!("scrolling did not come to rest");
    }

    #[test]
    fn distributes_input_across_frames_without_losing_small_movements() {
        let now = Instant::now();
        let mut axis = Axis::default();
        axis.push(10., TouchPhase::Started, now);
        let first = axis.step(now);
        assert!((first - 13.457).abs() < 0.001);
        axis.push(0., TouchPhase::Ended, now + ms(1));
        assert!((first + finish(&mut axis, now, 16) - 30.).abs() < 1e-6);

        axis.push(-0.02, TouchPhase::Started, now + ms(500));
        assert_eq!(axis.step(now + ms(516)), -0.06);
        assert!(!axis.active());
    }

    #[test]
    fn quick_swipe_has_the_same_short_glide_at_different_frame_rates() {
        for interval in [8, 16, 33] {
            let mut axis = Axis::default();
            let t = Instant::now();
            let mut total = 0.;
            for i in 0..=100 {
                if i % 10 == 0 {
                    let phase = if i == 0 {
                        TouchPhase::Started
                    } else {
                        TouchPhase::Moved
                    };
                    axis.push(6., phase, t + ms(i));
                }
                if i % interval == 0 {
                    total += axis.step(t + ms(i));
                }
            }
            axis.push(0., TouchPhase::Ended, t + ms(110));
            total += finish(&mut axis, t + ms(110), interval);
            // Mode 5 reference swipe: 198 physical px of drag and ~136 px of glide.
            assert!((total - 333.73).abs() < 0.01, "{interval} ms: {total}");
        }
    }

    #[test]
    fn slow_drag_or_pause_before_release_does_not_add_momentum() {
        for (delta, release_ms) in [(0.1, 20), (8., 65)] {
            let t = Instant::now();
            let mut axis = Axis::default();
            axis.push(delta, TouchPhase::Started, t);
            axis.push(delta, TouchPhase::Moved, t + ms(10));
            axis.push(0., TouchPhase::Ended, t + ms(release_ms));
            let total = finish(&mut axis, t + ms(release_ms), 16);
            assert!((total - 6. * delta).abs() < 1e-6);
        }
    }

    #[test]
    fn delayed_frame_does_not_lose_drag_or_carry_stale_velocity() {
        let t = Instant::now();
        let mut axis = Axis::default();
        axis.push(6., TouchPhase::Started, t);
        axis.push(6., TouchPhase::Moved, t + ms(10));
        // A blocked event loop delivers the next sample before painting the first two.
        axis.push(1., TouchPhase::Moved, t + ms(160));
        axis.push(0., TouchPhase::Ended, t + ms(170));
        assert!((finish(&mut axis, t + ms(170), 16) - 39.).abs() < 1e-6);

        axis.push(-2., TouchPhase::Started, t + ms(500));
        axis.push(0., TouchPhase::Ended, t + ms(650));
        assert!((finish(&mut axis, t + ms(650), 16) + 6.).abs() < 1e-6);
    }

    #[test]
    fn bursts_have_bounded_inertia_and_a_new_gesture_stops_it() {
        let t = Instant::now();
        let mut axis = Axis::default();
        axis.push(40., TouchPhase::Started, t);
        axis.push(40., TouchPhase::Moved, t);
        axis.push(0., TouchPhase::Ended, t + ms(1));
        let total = finish(&mut axis, t + ms(1), 16);
        assert!((total - 460.).abs() < 1e-6);

        axis.push(10., TouchPhase::Started, t + ms(1000));
        axis.push(10., TouchPhase::Moved, t + ms(1010));
        axis.push(0., TouchPhase::Ended, t + ms(1020));
        axis.push(-1., TouchPhase::Started, t + ms(1030));
        assert!((finish(&mut axis, t + ms(1030), 16) + 3.).abs() < 1e-6);
    }

    #[test]
    fn reversing_mid_gesture_changes_direction_on_the_next_frame() {
        let t = Instant::now();
        let mut axis = Axis::default();
        axis.push(20., TouchPhase::Started, t);
        assert!(axis.step(t) > 0.);
        axis.push(-1., TouchPhase::Moved, t + ms(10));
        assert!(axis.step(t + ms(16)) < 0.);
    }

    #[test]
    fn frame_combines_both_axes_and_keeps_unpainted_drag_between_swipes() {
        let mut scroll = TouchpadScroll::default();
        let source = (WindowId::dummy(), DeviceId::dummy());
        let t = Instant::now();
        for (phase, x, y) in [
            (TouchPhase::Started, 1., -4.),
            (TouchPhase::Ended, 0., 0.),
            (TouchPhase::Started, 2., -1.),
        ] {
            let delta = MouseScrollDelta::PixelDelta((x, y).into());
            assert!(scroll.wheel(source, delta, phase, t));
        }
        let mut distance = (0., 0.);
        for i in 0..40 {
            let Some(event) = scroll.frame(source.0, t + ms(i * 16)) else {
                break;
            };
            let WindowEvent::MouseWheel {
                delta: MouseScrollDelta::PixelDelta(p),
                phase: TouchPhase::Cancelled,
                ..
            } = event
            else {
                panic!("expected a direct pixel scroll");
            };
            distance.0 += p.x;
            distance.1 += p.y;
        }
        assert!(!scroll.active());
        assert!((distance.0 - 9.).abs() < 1e-6);
        assert!((distance.1 + 15.).abs() < 1e-6);
    }

    #[test]
    fn wheel_detents_and_cancellation_interrupt_pending_frames_and_pass_through() {
        let mut scroll = TouchpadScroll::default();
        let source = (WindowId::dummy(), DeviceId::dummy());
        let pixels = MouseScrollDelta::PixelDelta((1., -4.).into());
        let lines = MouseScrollDelta::LineDelta(0., 1.);
        let now = Instant::now();
        for (delta, phase) in [(lines, TouchPhase::Moved), (pixels, TouchPhase::Cancelled)] {
            assert!(scroll.wheel(source, pixels, TouchPhase::Started, now));
            assert!(scroll.active());
            assert!(!scroll.wheel(source, delta, phase, now));
            assert!(!scroll.active());
        }
    }
}
