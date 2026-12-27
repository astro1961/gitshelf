# Cross-Platform macOS & Windows Port Design (GitShelf v0.3.0)

**Date:** 2026-12-28  
**Status:** Approved design — pending final spec review  
**Scope:** Milestone 1 of 3 (`1. macOS & Windows Ports` → `2. README Refresh` → `3. Marketing & Launch`)

---

## 1. Goals & Constraints

### Goals
1. Run **GitShelf** natively on **Linux**, **macOS** (Apple Silicon `arm64` & Intel `x86_64`), and **Windows** (`x86_64`) from a single Rust + Slint codebase.
2. Deliver a real native storefront experience on macOS and Windows — not just a file downloader:
   - Host-aware catalog defaults, release asset ranking, and OS badges.
   - Transactional managed install, launch, update tracking, and clean uninstall for native portable apps, CLI binaries, and macOS `.app` bundles (from `.dmg`/`.zip`/`.tar.*`).
   - Safe download + Finder/Explorer reveal + copied command hint for OS-managed installers (`.pkg` on macOS, `.msi`/`.msix`/`.appx`/setup `.exe` on Windows, matching `.deb`/`.rpm`/`.pkg.tar.zst` on Linux).
3. Hide Linux-only sources (**Flathub**, **AUR**) on macOS and Windows while preserving 100% of existing Linux behavior and tests.
4. Build and smoke-test all three platforms in GitHub Actions CI (`ci.yml`) and publish unsigned Linux, macOS Universal 2, and Windows x64 release artifacts atomically in `release.yml`.

### Hard Constraints
- **Zero new Cargo dependencies:** `Cargo.toml` dependencies and `Cargo.lock` must not add any new crates. All OS integrations use `std` and built-in OS utilities (`xdg-open`, `open`, `hdiutil`, `ditto`, `pbcopy`/`pbpaste`, `defaults`, `powershell.exe`, `explorer.exe`, `cmd.exe`, `wt.exe`).
- **Exception for existing lockfile feature:** on Windows only, enable Slint's `renderer-software` feature (`slint/renderer-software` is already present in `Cargo.lock` via the `screenshots` feature) so Slint gracefully falls back if a Windows host/VM/RDP session lacks OpenGL 3.2+.
- **Zero Linux regressions:** every existing Linux path, AppImage/FUSE2 behavior, `.desktop` generation, `~/.local/bin` symlink protection, Flatpak, AUR, Wayland touchpad scrolling, and Omarchy live theme watcher must remain unchanged.

### Non-Goals (Deferred)
- **Homebrew / Winget / Scoop** sidebar providers (planned for `v0.4.0`).
- **Apple Developer ID notarization & Windows Authenticode signing** (shipping unsigned artifacts; ad-hoc `codesign -` on macOS for Apple Silicon execution; Gatekeeper/SmartScreen notes will be documented in Milestone 2 README).
- **Windows MSI/NSIS installer wrapper for GitShelf itself** (Milestone 1 ships portable `gitshelf-windows-x86_64.zip`).
- **README overhaul & marketing campaign** (Milestones 2 and 3, executed right after Milestone 1).

---

## 2. Architecture & Module Layout

Introduce a focused platform abstraction module `src/platform/` so OS-specific code is isolated behind clean, small interfaces instead of scattering `#[cfg(target_os = ...)]` blocks across `src/installer.rs` and `src/app/mod.rs`.

```text
src/platform/
├── mod.rs       # Cross-platform types (HostOs, BinaryKind, PeSubsystem, PlatformPaths),
│                # pure-Rust binary header parsers (ELF / Mach-O / PE) compiled & tested on all OSes,
│                # and OS dispatch wrappers.
├── linux.rs     # Linux distro detection, xdg-open, wl-copy/xclip, POSIX terminals, FUSE2, .desktop
├── macos.rs     # macOS open, open -R, pbcopy/pbpaste, AppleLanguages, Terminal.app/modern terms,
│                # hdiutil + ditto .dmg/.app extraction
└── windows.rs   # Windows CREATE_NO_WINDOW helpers, safe env-based PowerShell URL/clipboard/locale/.lnk,
                 # explorer /select, .cmd CLI shims, wt.exe/pwsh/powershell/cmd launcher
```

### Key Design Rule for Testability
All **pure logic** — `HostOs`/`HostEnv` formatting, `select_release_assets` for Linux/macOS/Windows, Mach-O/PE/ELF header inspection, Windows setup-vs-portable `.exe` classification, `.app` bundle detection, `.cmd` shim formatting/ownership checks, and relative-symlink containment checks — lives outside `#[cfg(target_os = ...)]` gates so `cargo test` compiles and verifies macOS and Windows logic locally on Linux as well as on native CI runners.

---

## 3. Host Detection, Data Model & Asset Ranking

### 3.1 `HostOs` & `HostEnv` (`src/asset_ranker.rs`)
Replace the Linux-only `HostEnv { distro: LinuxDistro, arch: String }` with:

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostOs {
    Linux(LinuxDistro),
    MacOs,
    Windows,
}

#[derive(Debug, Clone)]
pub struct HostEnv {
    pub os: HostOs,
    pub arch: String,
}
```

Helper methods on `HostEnv`:
- `detect() -> Self`: reads `/etc/os-release` on Linux (`HostOs::Linux(distro)`), returns `HostOs::MacOs` on `target_os = "macos"`, `HostOs::Windows` on `target_os = "windows"`.
- `platform_id(&self) -> &'static str`: `"linux"` | `"macos"` | `"windows"`.
- `os_chip_label(&self) -> &'static str`: `"LINUX"` | `"MACOS"` | `"WINDOWS"`.
- `is_linux(&self) -> bool`, `linux_distro(&self) -> Option<&LinuxDistro>`.
- `label(&self) -> String`:
  - Linux: `"ARCH · x86_64"` / `"DEBIAN · aarch64"` / `"FEDORA · x86_64"` / `"LINUX · x86_64"` (unchanged)
  - macOS: `"MACOS · arm64"` (when arch is `aarch64`) / `"MACOS · x86_64"`
  - Windows: `"WINDOWS · x86_64"` / `"WINDOWS · arm64"`

### 3.2 `AssetKind` & `RankedAsset` (`src/models.rs`)
Add cross-platform asset kinds to `AssetKind`:
- `MacDmg` — `.dmg` disk image (managed `.app` install on macOS)
- `MacPkg` — `.pkg` macOS installer package (downloaded + revealed in Finder)
- `WinInstaller` — `.msi`, `.msix`, `.appx`, or Windows installer `.exe` (downloaded + revealed in Explorer)

Rename `RankedAsset::compatible_linux` → `RankedAsset::compatible_host` (`RankedAsset` is transient in-memory data and not persisted to SQLite).

### 3.3 Asset Classification & Ranking (`src/asset_ranker.rs`)
- **Windows installer `.exe` vs portable `.exe` heuristic (`is_windows_installer_exe`):**
  - An `.exe` asset is classified as `AssetKind::WinInstaller` when its normalized filename contains installer tokens: `setup`, `installer`, `install`, `nsis`, `inno`, `squirrel`, `bootstrapper`, `webinstaller`, `web-installer`, `updater`, `uninstaller`, or starts with `install-`/`setup-`.
  - Otherwise, a Windows `.exe` asset is classified as `AssetKind::Binary` (managed portable install on Windows).
  - Classification is strictly deterministic by filename tokens; users can always override by selecting another asset in the release picker.
- **macOS `.app` archives & `.dmg`:**
  - `.dmg` on macOS → `AssetKind::MacDmg` (`compatible_host = true`).
  - `.pkg` on macOS → `AssetKind::MacPkg` (`compatible_host = true`, `is_direct_managed_install = false`).
  - `.zip`, `.tar.gz`, `.tgz`, `.tar.xz`, `.txz`, `.tar.zst` on matching host OS → `AssetKind::Archive` (`compatible_host = true`).
  - Standalone binary without extension or `.bin`/`.run` on macOS when `os == "macos"` → `AssetKind::Binary`.
- **Architecture compatibility (`is_arch_compatible_for_os` & `arch_rank_for_os`):**
  - **Linux:** unchanged (`x86_64` accepts `x86_64` + `x86`; `aarch64` accepts `aarch64` + `arm`).
  - **macOS:**
    - `aarch64`: `aarch64` (rank 3) > `Universal` (rank 2) > `x86_64` via Rosetta 2 (rank 1, badge includes `ROSETTA`).
    - `x86_64`: `x86_64` (rank 3) > `Universal` (rank 2).
  - **Windows:**
    - `x86_64`: `x86_64` (rank 3) > `Universal` (rank 2) > `x86` (rank 1, badge includes `32-BIT`).
    - `aarch64`: `aarch64` (rank 3) > `Universal` (rank 2) > `x86_64` / `x86` (rank 1).
- **Extension priority:**
  - **Linux:** unchanged (preserves existing distro-specific ordering bit-for-bit).
  - **macOS:** `[".dmg", ".app.tar.gz", ".zip", ".tar.gz", ".tgz", ".tar.xz", ".tar.zst", ".pkg"]`.
  - **Windows:** `[".zip", ".exe" (portable `Binary`), ".tar.zst", ".tar.xz", ".tar.gz", ".msi", ".exe" (`WinInstaller`), ".msix", ".appx"]` — implemented by scoring `AssetKind::WinInstaller` `.exe` entries under a distinct virtual key `".installer.exe"` inside `extension_rank` so portable `.zip`/`.exe` always outrank setup `.exe`/`.msi` without altering Linux comparator semantics.
- **`detect_supported_platforms(releases, host)`:** orders `host.platform_id()` first, followed by remaining OSes in stable order.
- **`CatalogFilter::default()`:** initializes `platform` to `HostEnv::detect().platform_id().to_string()`.

---

## 4. Native Installers, Launchers & Uninstallers

### 4.1 Direct Managed Install Matrix (`is_direct_managed_install`)
Returns `true` only when `ranked.compatible_host` is true AND:
- **Linux:** `AppImage`, `Archive`, `Binary`, `Flatpak` (`.flatpakref` or `.flatpak` with `libflatpak`). System packages (`ArchPackage`, `DebPackage`, `RpmPackage`) return `false` → `DownloadedWithHint`.
- **macOS:** `MacDmg`, `Archive`, `Binary`. `MacPkg` returns `false` → `DownloadedWithHint` (`open <path>` + reveal in Finder via `open -R <path>`).
- **Windows:** `Archive`, `Binary`. `WinInstaller` returns `false` → `DownloadedWithHint` (`msiexec /i "<path>"` for `.msi` or `"<path>"` for `.exe`/`.msix` + reveal in Explorer via `explorer.exe /select,<path>`).

### 4.2 Per-OS `InstallPaths::default_user()`
| Field | Linux (unchanged) | macOS | Windows |
|---|---|---|---|
| `apps_root` | `~/.local/share/gitshelf/apps` | `~/Library/Application Support/gitshelf/apps` | `%LOCALAPPDATA%\gitshelf\apps` |
| `bin_dir` | `~/.local/bin` | `~/.local/bin` | `%LOCALAPPDATA%\gitshelf\bin` |
| `applications_dir` | `~/.local/share/applications` | `~/Applications/GitShelf` | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\GitShelf` |
| `icons_dir` | `~/.local/share/gitshelf/icons` | `~/Library/Application Support/gitshelf/icons` | `%LOCALAPPDATA%\gitshelf\icons` |

### 4.3 Binary Header Validation (Pure Rust, Tested on All OSes)
- **Linux (ELF):** unchanged `is_elf_executable` on Linux + pure byte-slice validator for unit tests.
- **macOS (Mach-O):**
  - Parses 64-bit Mach-O (`0xFEEDFACF` / `0xCFFAEDFE`) checking `filetype == MH_EXECUTE (2)` and `cputype` (`CPU_TYPE_ARM64 = 0x0100_000C` or `CPU_TYPE_X86_64 = 0x0100_0007`), AND Fat/Universal Mach-O (`0xCAFEBABE` / `0xBEBAFECA`, plus 64-bit Fat `0xCAFEBABF` / `0xBFBAFECA`) iterating `nfat_arch` entries (capped safely at 32) to verify at least one compatible architecture slice exists.
  - Rejects `.dylib`, `.a`, `.o`, `.node`, `.so`, `.exe`, `.dll`.
- **Windows (PE):**
  - Reads DOS header (`"MZ"`), validates `e_lfanew` within file bounds, verifies `"PE\0\0"` signature, reads COFF `Machine` (`0x8664` x86_64, `0x014C` x86, `0xAA64` arm64) and `Characteristics` (requires `IMAGE_FILE_EXECUTABLE_IMAGE = 0x0002`, rejects `IMAGE_FILE_DLL = 0x2000`).
  - Reads PE Optional Header (`PE32` magic `0x10B` or `PE32+` magic `0x20B`) to extract `Subsystem`:
    - `2` (`IMAGE_SUBSYSTEM_WINDOWS_GUI`) → `PeSubsystem::Gui`
    - `3` (`IMAGE_SUBSYSTEM_WINDOWS_CUI`) → `PeSubsystem::Console`
    - Other → `PeSubsystem::Other`
  - Filters out Windows helper executables (`unins000.exe`, `uninstall.exe`, `crashpad_handler.exe`, `chrome_crashpad_handler.exe`, `elevation_service.exe`, `notification_helper.exe`, `update.exe`, `vc_redist*.exe`, `squirrel.exe`).

### 4.4 Safe Archive Extraction with Internal Relative Symlinks
- Keep all `ArchiveLimits` (10,000 entries, 1 GiB/file, 2 GiB total) and Zip-Slip checks (`Component::ParentDir | RootDir | Prefix`).
- On Unix (needed for macOS `.app/Contents/Frameworks/*.framework/Versions/Current` symlinks inside `.zip` and `.tar.*`):
  - Permit symlink entries **only** when the symlink target is relative (no leading `/`) and resolving the link relative to its parent stays strictly inside `dest_dir` (lexically normalized without escaping root). Reject absolute or escaping symlinks with a Zip-Slip error.
  - For `.zip` files, detect Unix symlinks via `(unix_mode & 0o170000) == 0o120000`, read the target path from the entry content (bounded to 4096 bytes), validate containment, and create the symlink.
  - On Windows, skip symlink entries cleanly without failing (standard Windows `.zip` releases do not rely on symlinks).
- Set Unix executable permissions (`PermissionsExt::from_mode`) only under `#[cfg(unix)]`.

### 4.5 macOS Install, Launch & Uninstall
- **`.dmg` (`AssetKind::MacDmg`):**
  1. Create temporary mount directory inside `stage_root` (e.g., `stage_root/.dmg-mount`) and mount read-only with `hdiutil attach -nobrowse -readonly -noverify -noautoopen -mountpoint <mount> <dmg>` (piping `"Y\n"` to stdin to handle standard EULA DMGs without hanging; guarded by RAII `DmgDetachGuard` calling `hdiutil detach -force <mount>`).
  2. Scan top-level entries of `<mount>` for `.app` bundles (selecting best match by `repo_name` when multiple exist).
  3. If no `.app` is found but a `.pkg` exists inside the `.dmg`: detach cleanly, copy the `.dmg` to `~/Downloads` (atomic non-overwriting), reveal in Finder (`open -R`), and return `InstallOutcome::DownloadedWithHint`.
  4. Copy `<src.app>` to `stage_root/<AppName>.app` via `/usr/bin/ditto` (preserves internal Framework symlinks, permissions, and bundle metadata).
  5. Validate `<AppName>.app/Contents/MacOS/` contains a valid compatible Mach-O executable (reading `CFBundleExecutable` from `Contents/Info.plist` when XML, or scanning `Contents/MacOS/`).
  6. Destination path:
     - When `cfg.create_desktop_entry` is true: `~/Applications/GitShelf/<BundleName>.app` (if another tracked GitShelf app already owns that exact bundle name, disambiguate with slug suffix; never touch apps outside `~/Applications/GitShelf` or `apps_root`).
     - When `cfg.create_desktop_entry` is false: `apps_root/<slug>/<BundleName>.app`.
  7. Commit atomically (backup existing `.app` → rename staged `.app` → upsert SQLite with `install_kind = "macOS App"`, `exec_path = <final .app path>`, `desktop_path = <final .app path if in applications_dir>` → remove backup; rollback on error).
- **`.zip` / `.tar.*` (`AssetKind::Archive`):**
  - Extract into `stage_root/unpacked-<ver>`.
  - If a `.app` bundle is found inside extracted tree → follow the exact same `.app` commit flow above.
  - Otherwise find Mach-O executables, select primary binary, `chmod 0755`, commit to `apps_root/<slug>/...`, and optionally symlink to `~/.local/bin/<name>` using existing `ensure_safe_symlink_slot` & `replace_symlink_atomic`.
- **Standalone Mach-O (`AssetKind::Binary`):**
  - Validate Mach-O header, stage, `chmod 0755`, commit to `apps_root/<slug>/`, optional `~/.local/bin` symlink.
- **Launch (`launch_installed`):**
  - If `exec_path` ends with `.app` (directory): run `open -a <exec_path>`.
  - Otherwise CLI binary: launch in macOS terminal (`$TERMINAL`, `ghostty`/`kitty`/`alacritty`/`wezterm`, or fallback to `Terminal.app` by writing a `0700` temporary `.command` launcher script inside `std::env::temp_dir()` and running `open -a Terminal <script.command>`, avoiding macOS Automation permission prompts).
- **Uninstall (`uninstall`):**
  - Extend `remove_owned_path_safe` to safely remove `.app` directories inside `self.paths.applications_dir` (on macOS `~/Applications/GitShelf`), in addition to `apps_root`, owned symlinks, and `icons_dir`.

### 4.6 Windows Install, Launch & Uninstall
- **Portable `.zip` / `.tar.*` (`AssetKind::Archive`) & standalone `.exe` (`AssetKind::Binary`):**
  1. Extract (or move single `.exe`) into `stage_root`.
  2. Find valid PE executables for compatible Windows arch; pick primary `.exe` (matching repo name / known aliases / single candidate, excluding helper `.exe`s) and inspect its `PeSubsystem`.
  3. Pre-flight CLI shim check (if Console PE and `cfg.symlink_cli_binaries`):
     - Target shim path: `%LOCALAPPDATA%\gitshelf\bin\<stem>.cmd`.
     - If file exists, verify it contains the ownership marker `:: gitshelf-shim` (or belongs to `old_files`); otherwise abort with conflict error without modifying disk.
  4. Commit atomically:
     - Move existing `app_dir` to backup dir (if Windows returns `PermissionDenied` / sharing violation, abort cleanly before touching anything and return clear localized error: application is currently running — close it first).
     - Rename `stage_root` → `app_dir`.
     - If GUI PE and `cfg.create_desktop_entry`: create `%APPDATA%\Microsoft\Windows\Start Menu\Programs\GitShelf\<SafeName>.lnk` via `powershell.exe -NoProfile -NonInteractive` with `CREATE_NO_WINDOW`, passing `GITSHELF_LNK_PATH`, `GITSHELF_LNK_TARGET`, `GITSHELF_LNK_WORKDIR`, `GITSHELF_LNK_DESC` via environment variables (zero quoting/injection risks).
     - If Console PE and `cfg.symlink_cli_binaries`: write atomic `.cmd` shim:
       ```bat
       @echo off
       :: gitshelf-shim
       "<final_exec_path>" %*
       ```
     - Upsert SQLite (`install_kind` = `"Archive"` / `"Binary"` / existing labels, `exec_path` = full `.exe` path, `desktop_path` = `.lnk` path if created, `files` = tracked paths).
     - On any error, restore backup dir, previous `.cmd` shim, previous `.lnk`, and previous icon.
- **Launch (`launch_installed`):**
  - Inspect `PeSubsystem` of `exec_path`:
    - `Gui` (or unknown with `.lnk`): `Command::new(&app.exec_path).current_dir(parent_dir).spawn()`.
    - `Console`: launch in terminal (`wt.exe` if in `PATH`, else `cmd.exe`), using `/K` (hold open) for one-shot CLIs and `/C` for interactive TUIs (`nvim`, `fzf`, `helix`, `yazi`, `lazygit`, `btop`).
- **Uninstall (`uninstall`):**
  - Extend `remove_owned_path_safe` on Windows to allow deleting `.lnk` files inside `self.paths.applications_dir` (`Start Menu\Programs\GitShelf`) and `.cmd` files inside `bin_dir` that start with `@echo off` + `:: gitshelf-shim`.
  - If an `.exe` is locked by a running process, preserve DB record and return clear message asking user to close the running app.

---

## 5. Desktop Bridges, Config & Runtime Details

| Capability | Linux | macOS | Windows |
|---|---|---|---|
| **Open URL** | `xdg-open <url>` | `open <url>` | Validate `http://`/`https://`, `powershell.exe` (`CREATE_NO_WINDOW`) `Start-Process -FilePath $env:GITSHELF_OPEN_TARGET` |
| **Reveal file** | n/a (toast + copy cmd) | `open -R <path>` | `explorer.exe /select,<path>` |
| **Clipboard R/W** | `wl-copy`/`wl-paste` → `xclip`/`xsel` | `pbcopy`/`pbpaste` (`LANG=en_US.UTF-8`) | `powershell.exe` (`CREATE_NO_WINDOW`, UTF-8 stdin/stdout, `-STA`, `Set-Clipboard`/`Get-Clipboard`) |
| **System locale** | `GITSHELF_LANG`, `LC_ALL`, `LC_MESSAGES`, `LANG` | POSIX env → `defaults read -g AppleLanguages` (cached `OnceLock`) | POSIX env → `powershell.exe` `(Get-UICulture).Name` (cached `OnceLock`) |
| **Config perms** | `OpenOptionsExt::mode(0o600)` (`#[cfg(unix)]`) | `OpenOptionsExt::mode(0o600)` (`#[cfg(unix)]`) | Standard user-profile `%APPDATA%` permissions |
| **Temp dir** | `std::env::temp_dir()` | `std::env::temp_dir()` | `std::env::temp_dir()` |
| **UI / Mono fonts** | `Adwaita Sans` / `JetBrainsMono Nerd Font` | `Helvetica Neue` / `Menlo` | `Segoe UI` / `Consolas` |
| **Theme watcher** | Omarchy `colors.toml` watcher | Disabled (Catppuccin Mocha default) | Disabled (Catppuccin Mocha default) |
| **Touchpad scroll** | Custom Wayland handler (`#[cfg(target_os = "linux")]`) | Native Slint/winit smooth scrolling | Native Slint/winit scrolling |
| **Executable lookup** | `PATH` + `mode & 0o111` (`#[cfg(unix)]`) | `PATH` + `mode & 0o111` (`#[cfg(unix)]`) | `PATH` + `PATHEXT` (`.exe`, `.cmd`, `.bat`, `.com`) |
| **GUI subsystem** | Normal binary | `.app` bundle / binary | `#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]` |
| **Slint renderer** | `renderer-femtovg` | `renderer-femtovg` | `renderer-femtovg` + `renderer-software` fallback (no new crates) |
| **Log level env** | `GITSHELF_LOG_LEVEL` → `RUST_LOG` → `gitshelf=info` | Same | Same |

---

## 6. UI/UX & Localization Adaptation

1. **Slint properties (`ui/app.slint`, `ui/sidebar.slint`, `ui/detail_view.slint`, `ui/settings_view.slint`, `ui/waybar_strip.slint`):**
   - `MainWindow` gets:
     - `in property <bool> is-linux-host: true;`
     - `in property <string> host-os-id: "linux";` (`"linux"` | `"macos"` | `"windows"`)
     - `in property <string> host-os-chip: "LINUX";` (`"LINUX"` | `"MACOS"` | `"WINDOWS"`)
     - `in property <string> app-version: "0.3.0";` (set from `env!("CARGO_PKG_VERSION")` at startup)
   - `Sidebar` & top source bar hide **Flathub** and **AUR** whenever `!is-linux-host`.
   - `Sidebar` collapsed platform icon switches between `linux.svg`, `macos.svg`, and `windows.svg` based on `host-os-id`.
   - `DetailView` highlights platform chip when `plat == root.host-os-chip`.
   - `SettingsView`:
     - Header icon switches by `host-os-id`.
     - Hides the Linux-only `hide_foreign_linux_pkgs` toggle when `!is-linux-host`.
2. **Dynamic OS-aware i18n (`src/i18n.rs`, all 4 languages: EN, RU, UA, ZH):**
   - `settings_tokens_hint` formatted with actual config path (`~/.config/gitshelf/config.toml` on Linux, `~/Library/Application Support/gitshelf/config.toml` on macOS, `%APPDATA%\gitshelf\config.toml` on Windows).
   - `settings_inst_desc`, `settings_inst_desktop_title/desc`, `settings_inst_symlink_title/desc` tailored to `HostOs`:
     - Linux: existing strings verbatim.
     - macOS: `.app` in `~/Applications/GitShelf`, CLI symlinks → `~/.local/bin`.
     - Windows: Start Menu shortcuts (`GitShelf`), CLI shims → `%LOCALAPPDATA%\gitshelf\bin`.
   - `action_no_host_build(lang, host)` replaces hardcoded `action_no_linux` (`NO LINUX BUILD` / `NO MACOS BUILD` / `NO WINDOWS BUILD`, localized in EN/RU/UA/ZH).
   - Detail install target preview shows the real target for the current OS (`~/Applications/GitShelf/<App>.app`, `Start Menu (GitShelf)`, `%LOCALAPPDATA%\gitshelf\bin\<name>.cmd`, `~/Downloads/<file>` + Finder/Explorer note).
3. **Navigation guard:** on non-Linux hosts, attempting to navigate to `"aur"` or `"flathub"` redirects cleanly to `"discover"`.

---

## 7. Verification, CI & Release Pipeline

### 7.1 Automated Tests (Run on Every OS)
- **Pure cross-platform unit tests (run locally on Linux + CI on macOS & Windows):**
  - `asset_ranker`: macOS (`arm64` + `x86_64` + Rosetta + Universal + `.dmg` vs `.pkg` vs `.zip`) and Windows (`x86_64` + `x86` 32-bit + portable `.exe` vs `setup.exe`/`.msi` vs `.zip`) ranking & `detect_supported_platforms` ordering.
  - `platform`: Mach-O 64-bit LE, Universal Fat Mach-O, non-executable Mach-O rejection; PE32/PE32+ GUI vs Console subsystem parsing, DLL rejection, wrong-arch rejection; Windows `.cmd` shim generation & ownership verification; archive relative symlink containment (valid `.app` Framework symlink passes, `../../escape` symlink rejected).
  - `i18n`: locale parsing for macOS `AppleLanguages` output and Windows culture codes (`ru-RU`, `uk-UA`, `zh-CN`, `en-US`); OS-specific settings strings across EN/RU/UA/ZH.
  - `installer`: `DownloadedWithHint` for `.pkg`, `.msi`, setup `.exe`; Windows/macOS `is_direct_managed_install` matrix; `remove_owned_path_safe` for macOS `.app` inside `applications_dir` and Windows `.lnk` / `.cmd` shims.
- **Native OS integration tests (executed on GitHub Actions `macos-latest` and `windows-latest`):**
  - Full `cargo test --locked --all-features` pass on all 3 OSes.
  - Headless screenshot smoke test (`cargo run --locked --features screenshots -- --screenshot grid.png --view grid --lang en`) verifying non-empty PNG output in a clean profile on Linux, macOS, and Windows.

### 7.2 `.github/workflows/ci.yml`
Replace single-OS job with a 3-OS matrix:
- `ubuntu-latest`: `rustfmt --check`, `clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --locked --all-features`, screenshot smoke test.
- `macos-latest`: `clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --locked --all-features`, screenshot smoke test.
- `windows-latest`: `clippy --locked --all-targets --all-features -- -D warnings`, `cargo test --locked --all-features`, screenshot smoke test.

### 7.3 `.github/workflows/release.yml`
Split into 3 parallel build jobs + 1 final atomic `publish-release` job:
1. **`release-linux-x86_64` (`ubuntu-22.04`):** existing build, `AppImage`, `.tar.gz`, `.sha256`, Xvfb smoke tests → upload job artifact.
2. **`release-macos-universal` (`macos-14`):**
   - Verify tag matches `Cargo.toml`.
   - `rustup target add aarch64-apple-darwin x86_64-apple-darwin`.
   - Run `cargo test --locked --all-features` and screenshot smoke test.
   - Build `--release --locked --target aarch64-apple-darwin` and `--target x86_64-apple-darwin`.
   - Combine with `lipo -create` into Universal 2 binary (`arm64` + `x86_64`); verify with `lipo -info`.
   - Generate `gitshelf.icns` from `assets/icons/gitshelf.svg` (via `brew install librsvg` → `rsvg-convert` across macOS iconset sizes → `iconutil -c icns`).
   - Assemble `GitShelf.app` (`Contents/MacOS/gitshelf`, `Contents/Resources/gitshelf.icns`, `Contents/Info.plist`), sign ad-hoc (`codesign --force --deep --sign - GitShelf.app`).
   - Package `gitshelf-macos-universal.dmg` (with `/Applications` symlink via `hdiutil create -volname GitShelf -srcfolder ... -ov -format UDZO`) and `gitshelf-macos-universal.tar.gz`, plus `.sha256` files.
   - Smoke test: attach `.dmg`, verify `GitShelf.app/Contents/MacOS/gitshelf --version` in clean `HOME`, detach cleanly → upload job artifact.
3. **`release-windows-x86_64` (`windows-latest`):**
   - Verify tag matches `Cargo.toml`.
   - Run `cargo test --locked --all-features` and screenshot smoke test.
   - Build `--release --locked` (`x86_64-pc-windows-msvc`).
   - Package `gitshelf-windows-x86_64.zip` (`gitshelf.exe`, `LICENSE`, `README.md`) + `gitshelf-windows-x86_64.zip.sha256` (using lowercase hex format matching `sha256sum`).
   - Smoke test: extract `.zip` to temp dir, verify `gitshelf.exe --version` output matches tag → upload job artifact.
4. **`publish-release` (`needs: [release-linux-x86_64, release-macos-universal, release-windows-x86_64]`):**
   - Downloads all artifacts and publishes a single GitHub Release via `softprops/action-gh-release@v2`.

### 7.4 Documentation & Metadata Updates (Milestone 1)
- Update `ARCHITECTURE.md` (new Mermaid diagram reflecting `src/platform/` and cross-platform installer/UI flow).
- Update `DESIGN.md` (add cross-platform installer, binary verification, desktop integration, and fallback rules alongside Wayland scrolling).
- Update `Cargo.toml` metadata (`version = "0.3.0"`, cross-platform description & keywords `"macos"`, `"windows"`).
