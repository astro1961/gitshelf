# GitShelf architecture

`src/main.rs` creates the Slint window, connects its callbacks to `src/app/` and runs background work on Tokio. The library in `src/lib.rs` exposes the catalog, providers, installer and storage services.

```mermaid
flowchart LR
    W[winit] -->|Wayland pixel scroll| S[TouchpadScroll]
    W -->|Other input| UI[Slint window]
    S -->|One delta per redraw| UI
    UI <-->|Callbacks and models| A[Application state]
    A <--> B[Tokio tasks]
    B <--> P[Providers and installer]
    A <--> D[SQLite and local files]
    P <--> D
```

On Linux, `src/main.rs` registers `src/scroll.rs` with the winit backend before creating the window. The handler runs on the UI thread. Slint handles hit testing, scroll bounds and the viewport in each view. The handler has no dependency on the catalog model, pagination or background services.

See [input design](DESIGN.md) and [the scrolling decision](docs/adr/0001-wayland-touchpad-scrolling.md).
