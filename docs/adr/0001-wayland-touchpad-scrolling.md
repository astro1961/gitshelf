# 0001. Smooth Wayland pixel scrolling on redraw

Accepted on 2026-12-25.

## Context

Forwarding each touchpad sample immediately made bursts of events visible as jumps. Comparing five variants on a built-in touchpad led to the choice of the fifth variant, with short momentum after release.

## Decision

Keep the existing 3× gain on Wayland pixel deltas. Combine samples until the next winit redraw. Apply exponential smoothing with a 28 ms time constant during a drag and 90 ms for the remaining glide. Estimate velocity with a 35 ms time constant and a 5 ms minimum sample interval. If the gap between samples exceeds 100 ms, discard the stale speed estimate and keep the pending drag.

Glide starts on an axis if the last sample arrived less than 45 ms before release and the estimated speed exceeds 220 physical pixels per second. Add the distance the gesture would cover in 80 ms at that speed, capped at 220 physical pixels. The cap in logical pixels depends on display scale.

Slint 1.19 applies a wheel delta with `TouchPhase::Cancelled` directly. Use this phase for generated frames so that only GitShelf supplies momentum. Recheck this behavior when upgrading Slint or winit. Discrete wheel steps and X11 input follow the default backend path.

## Verification

Run `cargo test --locked --all-features scroll::tests` on Linux. In a Wayland session, try a slow drag, a flick, a pause before lifting, and a rapid reversal. Check both a catalog and a long README. Click during a glide, then verify that the page stays still. Confirm that a discrete mouse wheel still moves one normal step.
