# GitShelf interaction design

## Wayland scrolling

Use the same gesture in the catalog, settings and detail views. A short drag should reveal small amounts of content. A quick swipe should coast briefly. Reversing direction should take effect on the next frame. The behavior is automatic and adds no shortcut or saved preference.

`TouchpadScroll` keeps one active window and device pair. Each axis stores the pending drag, estimated velocity, remaining glide and timestamps. All distances are physical pixels until Slint converts them at the window's scale. A new gesture stops the old glide and keeps any unrendered drag in the same direction.

A click, cursor movement, keyboard input, focus loss or scale change stops pending motion. A discrete wheel step also stops it and goes to Slint unchanged. When both axes settle, the handler stops requesting frames.

On dispatch failure, the handler drops pending movement and emits a `tracing` warning without pointer coordinates or device identifiers. The handler performs no logging or disk I/O on the normal input path.

## Cross-Platform Native Installation

GitShelf selects and installs native artifacts for the detected `HostOs` and CPU architecture without external package managers for direct forge releases:

| Platform | Managed Install Roots | Artifact Handling & Launchers |
| --- | --- | --- |
| Linux | `~/.local/share/gitshelf/apps`, `~/.local/bin`, `~/.local/share/applications`, `~/.local/share/gitshelf/icons` | AppImage, archive, and raw ELF binaries with `.desktop` integration; Flathub (`flatpak --user`) and AUR stay available on Linux only. |
| macOS | `~/Applications/GitShelf`, `~/Library/Application Support/gitshelf/{apps,icons}`, `~/.local/bin` | `.dmg` images mount read-only via `hdiutil` (`DmgMountGuard` detaches on drop) and copy `.app` bundles with `/usr/bin/ditto`; `.pkg`-only DMGs hand off to `~/Downloads`; CLI archives/binaries symlink into `~/.local/bin`. |
| Windows | `%LOCALAPPDATA%\gitshelf\{apps,bin,icons}`, `%APPDATA%\Microsoft\Windows\Start Menu\Programs\GitShelf` | Portable `.zip`/archive/binary installs commit atomically with Start Menu `.lnk` shortcuts (`WScript.Shell`) and `.cmd` CLI shims; installers hand off to `Downloads` and open in Explorer. |

All direct managed installs stage files in a temporary sibling directory, swap the previous directory aside to `.tx-backup-*`, commit updated launchers/icons/SQLite records, and roll back cleanly on failure before deleting obsolete files. Unsupported or manual installers are saved to `Downloads` without overwriting existing files and show platform-appropriate reveal actions (`Finder` via `open -R` on macOS, `Explorer` via `explorer.exe /select,` on Windows).

## Binary Validation & Security Invariants

- **Pure-Rust executable inspection:** `src/platform/mod.rs` and `src/installer.rs` inspect native headers directly without spawning disassemblers — ELF magic/class/endianness/`e_machine` against `/proc/self/exe` on Linux, 64-bit Mach-O and Universal 2 fat slices (capped at 32 slices to reject Java `.class` files sharing `0xCAFEBABE`) on macOS, and PE32/PE32+ COFF/Optional headers with `IMAGE_FILE_EXECUTABLE_IMAGE`, non-DLL, architecture, and GUI/Console subsystem checks on Windows.
- **Helper filtering:** Crash handlers, updaters, uninstallers, and nested framework/helper binaries (`is_macos_helper_binary`, `is_windows_helper_binary`) are excluded from primary launcher selection.
- **Archive and symlink containment:** `validate_contained_symlink` rejects empty targets, absolute/prefixed paths, empty resolved paths, and any `..` traversal escaping the extraction root (Zip-Slip protection).
- **Safe shim replacement:** Windows `.cmd` shims include the `:: gitshelf-shim` ownership marker in their first three lines; `ensure_safe_windows_shim_slot` refuses to overwrite any non-file or foreign file lacking that marker.
- **Sanitized OS boundaries:** `validate_external_url` allows only `http` and `https` schemes before invoking OS openers. `parse_info_plist_executable` unescapes XML entities and rejects empty values, `.`, `..`, `/`, `\`, and NUL bytes. PowerShell helper calls pass dynamic values through environment variables with `-NoProfile -NonInteractive` and `CREATE_NO_WINDOW` rather than string interpolation. Temporary macOS `Terminal.app` launch scripts use owner-only creation (`0600`) and execution (`0700`) modes and self-delete on exit.

## Desktop Integration & Logging

- **UI and localization:** `src/platform/mod.rs` selects native UI and monospace font families per OS (`Adwaita Sans` / `JetBrainsMono Nerd Font` on Linux, `Helvetica Neue` / `Menlo` on macOS, `Segoe UI` / `Consolas` on Windows). `src/i18n.rs` adapts OS-specific install, empty-state, and credential-storage copy across `en`, `ru`, `ua`, and `zh` using `GITSHELF_LANG`, POSIX locale vars on Linux, `defaults read -g AppleLanguages` on macOS, and `(Get-UICulture).Name` on Windows. Flathub and AUR controls are hidden outside Linux.
- **Clipboard hygiene:** Single-line pasted values pass through `sanitize_single_line_paste` on every platform before entering UI fields.
- **Windows rendering fallback:** Windows release binaries suppress the console window via `windows_subsystem = "windows"`, and `Cargo.toml` adds `slint/renderer-software` under `[target.'cfg(target_os = "windows")'.dependencies]` alongside `renderer-femtovg` so rendering can fall back gracefully when GPU initialization is unavailable.
- **Structured logging:** `src/main.rs` configures `tracing_subscriber` from `GITSHELF_LOG_LEVEL` (falling back to `RUST_LOG`, then `gitshelf=info`), applying `gitshelf=<level>` for bare level strings. Logs stay secret-free (no tokens, credentials, pointer coordinates, or device identifiers).
