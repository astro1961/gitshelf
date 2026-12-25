# GitShelf interaction design

## Wayland scrolling

Use the same gesture in the catalog, settings and detail views. A short drag should reveal small amounts of content. A quick swipe should coast briefly. Reversing direction should take effect on the next frame. The behavior is automatic and adds no shortcut or saved preference.

`TouchpadScroll` keeps one active window and device pair. Each axis stores the pending drag, estimated velocity, remaining glide and timestamps. All distances are physical pixels until Slint converts them at the window's scale. A new gesture stops the old glide and keeps any unrendered drag in the same direction.

A click, cursor movement, keyboard input, focus loss or scale change stops pending motion. A discrete wheel step also stops it and goes to Slint unchanged. When both axes settle, the handler stops requesting frames.

On dispatch failure, the handler drops pending movement and emits a `tracing` warning without pointer coordinates or device identifiers. The handler performs no logging or disk I/O on the normal input path.
