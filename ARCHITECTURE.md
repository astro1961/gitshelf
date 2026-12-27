# GitShelf architecture

`src/main.rs` initializes `tracing` logging (`GITSHELF_LOG_LEVEL` → `RUST_LOG` → `gitshelf=info`), creates the Slint window, connects its callbacks to `src/app/`, and runs background work on Tokio. The library in `src/lib.rs` exposes the cross-platform layer (`src/platform/`), asset ranker, catalog, providers, installer, terminal launcher, i18n, theme, and SQLite storage services.

```mermaid
flowchart LR
    W["winit"] -->|"Wayland pixel scroll (Linux)"| S["TouchpadScroll"]
    W -->|"Other input"| UI["Slint window"]
    S -->|"One delta per redraw"| UI
    Platform["src/platform/ (Linux, macOS, Windows)"] --> UI
    Platform --> P["Providers and asset ranker"]
    Platform --> I["Transactional installer"]
    UI <-->|"Callbacks and models"| A["Application state"]
    A <--> B["Tokio tasks"]
    B <--> P
    B <--> I
    A <--> D["SQLite and local files"]
    P <--> D
    I <--> D
```

## Platform runtime architecture

`HostEnv::detect()` (`src/asset_ranker.rs`) detects `HostOs` (`Linux(LinuxDistro)`, `MacOs`, `Windows`) and CPU architecture once at startup and drives catalog filtering, asset ranking, install target copy, UI provider visibility, and 4-language OS-aware i18n. OS-specific side effects live behind `src/platform/{mod,linux,macos,windows}.rs`:

- **Linux (`src/platform/linux.rs`, `src/scroll.rs`):** `src/main.rs` registers `TouchpadScroll` with the winit backend before creating the window. The handler runs on the UI thread with no dependency on the catalog model, pagination, or background services. Flathub and AUR remain enabled alongside GitHub/GitLab/Codeberg. Installed ELF binaries are verified against the running `/proc/self/exe` ELF header (`class`, endianness, `e_machine`) and placed under `~/.local/share/gitshelf/apps`, `~/.local/bin`, and `~/.local/share/applications`. External URLs use `xdg-open`; clipboard uses `wl-copy`/`xclip` and `wl-paste`/`xsel`.
- **macOS (`src/platform/macos.rs`):** Flathub and AUR are hidden. Releases are validated with pure-Rust 64-bit Mach-O and Universal 2 fat-binary parsers (allowing `x86_64` slices on `aarch64` via Rosetta 2). `.dmg` images are mounted read-only via `hdiutil attach -nobrowse -readonly -noverify -noautoopen` behind an RAII `DmgMountGuard` (`hdiutil detach -force` on drop), copied with `/usr/bin/ditto` into `~/Applications/GitShelf`, and `.pkg`-only DMGs are saved to `~/Downloads` for manual install. CLI binaries link into `~/.local/bin`. Desktop integration uses `open`, `open -R` (Finder reveal), `pbcopy`/`pbpaste`, `defaults read -g AppleLanguages`, and `0700` temporary scripts launched in `Terminal.app`.
- **Windows (`src/platform/windows.rs`):** Flathub and AUR are hidden. Release builds use `#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]`, and `Cargo.toml` enables `slint/renderer-software` on Windows targets as a software renderer fallback alongside `renderer-femtovg`. Pure-Rust PE32/PE32+ header parsing validates architecture and GUI/Console subsystem. Installs live under `%LOCALAPPDATA%\gitshelf\{apps,bin,icons}` with Start Menu `.lnk` shortcuts created via `WScript.Shell` under `%APPDATA%\Microsoft\Windows\Start Menu\Programs\GitShelf` and marker-verified `.cmd` CLI shims (`:: gitshelf-shim`). Desktop integration uses `explorer.exe /select,`, hidden PowerShell (`-NoProfile -NonInteractive`, `CREATE_NO_WINDOW`) for URLs, UTF-8 clipboard, and `Get-UICulture` locale detection, and `-EncodedCommand` for terminal launches.

## CI and release pipelines

- **CI (`.github/workflows/ci.yml`):** 3-OS matrix (`ubuntu-latest`, `macos-latest`, `windows-latest`) running `cargo fmt --all -- --check` (on Linux), `cargo clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --locked --all-features`, and a headless first-frame `--features screenshots --screenshot` smoke check in an isolated profile on every OS.
- **Release (`.github/workflows/release.yml`):** Triggered by `v*` tags matching `Cargo.toml`. Three parallel build jobs produce verified artifacts (`gitshelf-linux-x86_64.{tar.gz,AppImage}`, `gitshelf-macos-universal.{dmg,tar.gz}`, and `gitshelf-windows-x86_64.zip`) plus UTF-8/LF `.sha256` checksums. The final `publish-release` job downloads all bundles, runs `sha256sum -c *.sha256`, and atomically publishes all 10 files in one GitHub Release.

See [interaction and platform design](DESIGN.md) and [the scrolling decision](docs/adr/0001-wayland-touchpad-scrolling.md).
