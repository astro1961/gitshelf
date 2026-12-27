# Cross-Platform macOS & Windows Port Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Port GitShelf to run natively on macOS (Apple Silicon + Intel Universal 2) and Windows (x86_64) with full host-aware asset ranking, transactional native installers/launchers/uninstallers, adapted UI/i18n, and 3-OS CI/Release workflows while keeping Linux behavior 100% intact.

**Architecture:** Introduce a clean `src/platform/` boundary (`mod.rs`, `linux.rs`, `macos.rs`, `windows.rs`) separating pure cross-platform parsers/classifiers (compiled and unit-tested on every OS) from thin OS-specific system utility bridges. Generalize `HostEnv`/`AssetKind`/`asset_ranker` to `HostOs::{Linux(LinuxDistro), MacOs, Windows}`, extend `src/installer.rs`'s 4-phase transactional pipeline for macOS `.dmg`/`.app`/Mach-O and Windows portable `.zip`/`.exe`/`.lnk`/`.cmd`, adapt Slint UI + 4-language i18n, and roll out 3-OS GitHub Actions CI and atomic release publishing.

**Tech Stack:** Rust 2024 edition (`RUSTUP_TOOLCHAIN=1.97.1` locally when default `stable` manifest is absent; stable Rust on CI), Slint 1.19.1 (`winit` + `femtovg`, plus `renderer-software` fallback on Windows), Tokio, SQLite (`rusqlite`), GitHub Actions (`ubuntu-latest`/`ubuntu-22.04`, `macos-latest`/`macos-14`, `windows-latest`).

## Global Constraints

- **Zero new crates:** Do NOT add any new third-party dependencies to `Cargo.toml` or `Cargo.lock`. All OS integrations use `std` and built-in OS utilities (`xdg-open`, `open`, `hdiutil`, `ditto`, `pbcopy`/`pbpaste`, `defaults`, `powershell.exe`, `explorer.exe`, `cmd.exe`, `wt.exe`).
- **Existing lockfile feature on Windows:** Enable `[target.'cfg(target_os = "windows")'.dependencies] slint = { version = "1.19.1", default-features = false, features = ["renderer-software"] }` (`i-slint-renderer-software` is already in `Cargo.lock`). Verify `cargo check --locked` stays clean.
- **Zero Linux regressions:** All existing Linux paths, AppImage/FUSE2 handling, `.desktop` files, `~/.local/bin` symlinks, Flatpak, AUR, Wayland touchpad scrolling, Omarchy live theme watcher, and existing unit tests must continue passing unchanged.
- **Reveal system installers, never auto-run blindly:** On macOS `.pkg` (or `.pkg`-only `.dmg`) and Windows `.msi`/`.msix`/`.appx`/setup `.exe`, download to `Downloads`, copy the safe command hint, and reveal the file in Finder (`open -R`) / Explorer (`explorer.exe /select,<path>`).
- **Hide Linux-only sources off Linux:** Flathub and AUR must be hidden in Sidebar and top source bar on macOS and Windows, and programmatic navigation to `"aur"` or `"flathub"` on non-Linux hosts must redirect to `"discover"`.
- **Toolchain note (local Linux dev env):** If `cargo` reports `missing manifest in toolchain 'stable-x86_64-unknown-linux-gnu'`, prefix commands with `RUSTUP_TOOLCHAIN=1.97.1` (or `cargo +1.97.1`). Always verify `--locked`.
- **Commit discipline:** One clean local commit per task once its tests and clippy checks pass.

---

## File Structure Overview

- **Create:**
  - `src/platform/mod.rs` — Pure cross-platform types (`HostOs`, `PeSubsystem`, `MachOArch`), ELF/Mach-O/PE header inspectors, `.cmd` shim helpers, archive relative-symlink containment validator, macOS `AppleLanguages` parser, font/config-path selectors, and OS-dispatched bridges.
  - `src/platform/linux.rs` — Linux URL open, clipboard, FUSE2 check, desktop DB refresh, terminal helpers.
  - `src/platform/macos.rs` — macOS URL open, Finder reveal (`open -R`), `pbcopy`/`pbpaste`, `AppleLanguages`, `hdiutil` RAII mount + `ditto` `.app` copy, `.app` bundle inspection, `open -a` launch, `Terminal.app` `.command` launcher.
  - `src/platform/windows.rs` — Windows `CREATE_NO_WINDOW` helper, env-var PowerShell URL open / clipboard / culture / `.lnk` Start Menu shortcut creation, `explorer.exe /select`, `.cmd` CLI shim read/write/ownership check, `wt.exe`/`pwsh`/`powershell`/`cmd` terminal launcher.
- **Modify:**
  - `Cargo.toml` — Version `0.3.0`, cross-platform description & keywords, Windows `slint/renderer-software` target feature.
  - `src/lib.rs` — Export `pub mod platform;`.
  - `src/config.rs` — Replace Unix-only `OpenOptionsExt` with `crate::platform::set_owner_only_mode`; gate unix-mode test under `#[cfg(unix)]`.
  - `src/terminal.rs` — Cross-platform `executable()`, macOS & Windows terminal discovery/command building.
  - `src/image_cache.rs` — Replace `/tmp` fallback with `std::env::temp_dir()`.
  - `src/theme.rs` — Restrict Omarchy live watcher to Linux (`#[cfg(target_os = "linux")]`).
  - `src/models.rs` — Add `AssetKind::{MacDmg, MacPkg, WinInstaller}`; rename `RankedAsset::compatible_linux` → `compatible_host`.
  - `src/asset_ranker.rs` — Generalize `HostEnv` to `HostOs`, add Windows installer-vs-portable `.exe` classifier, macOS Rosetta/Universal & Windows arch/extension ranking, host-first `detect_supported_platforms_for_host`.
  - `src/catalog.rs` — Default `CatalogFilter::platform` to current host OS (`HostEnv::detect().platform_id()`).
  - `src/installer.rs` — Guard Unix imports, per-OS `InstallPaths`, safe contained relative symlinks in archive extraction, macOS & Windows transactional install/launch/uninstall branches, `DownloadedWithHint` for `MacPkg`/`WinInstaller`.
  - `src/i18n.rs` — New `AssetKind` labels, OS locale fallback via `platform::detect_os_locale()`, OS-aware Settings/install/banner/no-host-build strings across EN/RU/UA/ZH.
  - `src/app/mod.rs`, `src/app/state.rs`, `src/main.rs` — Delegate desktop bridges to `platform`, set platform fonts & version, wire `is_linux_host`/`host_os_id`/`host_os_chip`, hide/guard AUR & Flathub off Linux, reveal downloaded `.pkg`/`.msi`/setup `.exe`, add Windows `windows_subsystem = "windows"` & `GITSHELF_LOG_LEVEL`.
  - `ui/waybar_strip.slint`, `ui/sidebar.slint`, `ui/detail_view.slint`, `ui/settings_view.slint`, `ui/app.slint` — Cross-platform host properties, conditional Flathub/AUR & Linux-only settings visibility, dynamic OS icons and version.
  - `.github/workflows/ci.yml`, `.github/workflows/release.yml` — 3-OS CI matrix + atomic 3-OS release pipeline (Linux AppImage/tar.gz, macOS Universal 2 `.dmg`/`.tar.gz`, Windows x64 `.zip`).
  - `ARCHITECTURE.md`, `DESIGN.md` — Update architecture diagram and design documentation to match the cross-platform implementation.

---

### Task 1: Platform Abstraction Layer (`src/platform/`) & Cross-Platform System Helpers

**Files:**
- Create: `src/platform/mod.rs`
- Create: `src/platform/linux.rs`
- Create: `src/platform/macos.rs`
- Create: `src/platform/windows.rs`
- Modify: `src/lib.rs:1-25`
- Modify: `src/config.rs:1-10`, `src/config.rs:240-260`, `src/config.rs:425-450`
- Modify: `src/terminal.rs:1-121`
- Modify: `src/image_cache.rs:42-52`
- Modify: `src/theme.rs:230-275`
- Modify: `src/app/mod.rs:60-85`, `src/app/mod.rs:395-450`

**Interfaces:**
- Consumes: `crate::asset_ranker::{HostOs, LinuxDistro, SystemArch}` (note: define `HostOs` & `LinuxDistro` or keep `HostOs` in `asset_ranker`? Define `PeSubsystem`, `BinaryArch`, and pure parsers in `src/platform/mod.rs` using `&str` / `SystemArch` from `asset_ranker` so there is no circular dependency — in Task 1 `platform::mod` uses `crate::asset_ranker::SystemArch`, and Task 2 adds `HostOs` to `asset_ranker` and wires `ui_fonts_for_os` / `config_display_path_for_os`).
- Produces:
  - `pub enum PeSubsystem { Gui, Console, Other }`
  - `pub fn inspect_pe_bytes(bytes: &[u8], host_arch: SystemArch) -> Option<PeSubsystem>`
  - `pub fn inspect_pe_executable(path: &Path, host_arch: SystemArch) -> Option<PeSubsystem>`
  - `pub fn is_macho_bytes_compatible(bytes: &[u8], host_arch: SystemArch) -> bool`
  - `pub fn is_macho_executable(path: &Path, host_arch: SystemArch) -> bool`
  - `pub fn is_windows_helper_binary(path: &Path) -> bool`
  - `pub fn is_macos_helper_binary(path: &Path) -> bool`
  - `pub fn format_windows_cmd_shim(exec_path: &Path) -> String`
  - `pub fn is_gitshelf_cmd_shim(content: &str) -> bool`
  - `pub fn validate_contained_symlink(dest_dir: &Path, link_rel: &Path, target: &Path) -> Result<()>`
  - `pub fn parse_macos_apple_languages(raw: &str) -> Option<String>`
  - `pub fn ui_fonts() -> (&'static str, &'static str)`
  - `pub fn open_external_url(url: &str)`
  - `pub fn reveal_in_file_manager(path: &Path)`
  - `pub fn copy_to_clipboard(text: &str)`
  - `pub fn read_from_clipboard() -> String`
  - `pub fn detect_os_locale() -> Option<String>`
  - `pub fn set_owner_only_mode(opts: &mut std::fs::OpenOptions)`
  - `pub fn set_executable_mode(path: &Path, mode: u32) -> std::io::Result<()>`
  - `pub fn create_symlink_file(target: &Path, link: &Path) -> std::io::Result<()>`
  - `pub fn sanitize_single_line_paste(raw: &str) -> String`

- [ ] **Step 1: Create `src/platform/{mod,linux,macos,windows}.rs` with failing unit tests first (TDD)**

Create `src/platform/mod.rs` containing stub signatures and comprehensive unit tests for:
1. `is_macho_bytes_compatible`: 64-bit LE arm64 MH_EXECUTE, 64-bit LE x86_64 MH_EXECUTE (compatible on arm64 via Rosetta and on x86_64), Universal Fat Mach-O (`0xCAFEBABE`) containing arm64 + x86_64 slices, rejecting `MH_DYLIB` (`filetype = 6`), rejecting truncated/non-Mach-O headers.
2. `inspect_pe_bytes`: PE32+ (`x86_64`, `0x8664`) GUI (`Subsystem = 2`) → `Some(PeSubsystem::Gui)`, PE32+ Console (`Subsystem = 3`) → `Some(PeSubsystem::Console)`, PE32 (`x86`, `0x014C`) on `x86_64` → `Some(PeSubsystem::Console)`, DLL (`IMAGE_FILE_DLL = 0x2000`) → `None`, wrong arch (`arm64` on `x86_64`) → `None`, non-MZ / corrupt `e_lfanew` → `None`.
3. `format_windows_cmd_shim` & `is_gitshelf_cmd_shim`: generated shim starts with `@echo off` + `:: gitshelf-shim`, detects foreign `.cmd` scripts as `false`.
4. `validate_contained_symlink`: accepts `Contents/Frameworks/Foo.framework/Versions/Current` → `A`, rejects `/etc/passwd`, rejects `../../../../etc/passwd`.
5. `parse_macos_apple_languages`: parses `"(\n    \"ru-RU\",\n    \"en-US\"\n)"` → `Some("ru-RU")`.

Write `src/platform/linux.rs`, `src/platform/macos.rs`, `src/platform/windows.rs`, and wire `pub mod platform;` in `src/lib.rs`.

- [ ] **Step 2: Run the new platform tests to verify TDD red state (or compile failure if stubs return defaults)**

Run: `RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --lib platform::tests -- --nocapture`
Expected: FAIL on stub assertions.

- [ ] **Step 3: Implement full pure parsers and OS bridges in `src/platform/{mod,linux,macos,windows}.rs`**

Key implementation details:
- `src/platform/mod.rs`:
  - `is_macho_bytes_compatible(bytes: &[u8], host_arch: SystemArch) -> bool`:
    - Constants: `MH_MAGIC_64 = 0xFEED_FACF`, `MH_CIGAM_64 = 0xCFFA_EDFE`, `FAT_MAGIC = 0xCAFE_BABE`, `FAT_CIGAM = 0xBEBA_FECA`, `FAT_MAGIC_64 = 0xCAFE_BABF`, `FAT_CIGAM_64 = 0xBFBA_FECA`, `CPU_TYPE_X86_64 = 0x0100_0007u32`, `CPU_TYPE_ARM64 = 0x0100_000Cu32`, `MH_EXECUTE = 2u32`.
    - For single 64-bit Mach-O (`len >= 16`): decode `cputype` (bytes 4..8) and `filetype` (bytes 12..16) according to endianness, require `filetype == MH_EXECUTE`, check `macho_cpu_compatible(cputype, host_arch)`:
      - `SystemArch::Aarch64` accepts `CPU_TYPE_ARM64` or `CPU_TYPE_X86_64` (Rosetta 2).
      - `SystemArch::X86_64` accepts `CPU_TYPE_X86_64`.
      - `SystemArch::Unknown` accepts either.
    - For Fat/Universal Mach-O (`FAT_MAGIC`/`FAT_CIGAM` → 20-byte `fat_arch` structs; `FAT_MAGIC_64`/`FAT_CIGAM_64` → 32-byte `fat_arch_64` structs): big-endian `nfat_arch` (capped at `<= 32`), check any slice has `macho_cpu_compatible(cputype, host_arch)` (and when slice offset falls within `bytes`, optionally verify slice is Mach-O executable or valid header).
  - `inspect_pe_bytes(bytes: &[u8], host_arch: SystemArch) -> Option<PeSubsystem>`:
    - Require `bytes.len() >= 64 && &bytes[0..2] == b"MZ"`.
    - `pe_off = u32::from_le_bytes(bytes[60..64]) as usize`.
    - Require `pe_off.checked_add(24 + 70)? <= bytes.len()` and `&bytes[pe_off..pe_off + 4] == b"PE\0\0"`.
    - COFF header at `pe_off + 4`: `machine = u16::from_le_bytes(coff[0..2])`, `opt_size = u16::from_le_bytes(coff[16..18]) as usize`, `chars = u16::from_le_bytes(coff[18..20])`.
    - Require `(chars & 0x0002) != 0` (`IMAGE_FILE_EXECUTABLE_IMAGE`) and `(chars & 0x2000) == 0` (not DLL).
    - Check `pe_machine_compatible(machine, host_arch)`:
      - `X86_64`: `0x8664` or `0x014C` (WoW64).
      - `X86`: `0x014C`.
      - `Aarch64`: `0xAA64`, `0x8664`, or `0x014C`.
      - `Unknown`: any of the three.
    - Optional header at `opt_off = pe_off + 24`: require `opt_size >= 70 && opt_off + 70 <= bytes.len()`. Verify magic is `0x010B` (PE32) or `0x020B` (PE32+). Read `subsystem = u16::from_le_bytes(bytes[opt_off + 68..opt_off + 70])`:
      - `2` → `PeSubsystem::Gui`
      - `3` → `PeSubsystem::Console`
      - `_` → `PeSubsystem::Other`
  - `validate_contained_symlink(dest_dir: &Path, link_rel: &Path, target: &Path) -> Result<()>`:
    - Reject empty target or any `Component::RootDir` / `Component::Prefix(_)` in `target`.
    - Normalize `link_rel.parent().unwrap_or(Path::new("")).join(target)` lexically using a `Vec<OsString>` stack: push on `Normal`, pop on `ParentDir` — if popping an empty stack, return `Err(anyhow!("Обнаружен небезопасный симлинк в архиве (Zip-Slip)..."))`.
    - Verify resulting relative path is non-empty and stays beneath `dest_dir`.
  - `format_windows_cmd_shim(exec_path: &Path) -> String`:
    ```rust
    pub const WINDOWS_SHIM_MARKER: &str = ":: gitshelf-shim";

    pub fn format_windows_cmd_shim(exec_path: &Path) -> String {
        let escaped = exec_path.to_string_lossy().replace('"', "");
        format!("@echo off\r\n{WINDOWS_SHIM_MARKER}\r\n\"{escaped}\" %*\r\n")
    }

    pub fn is_gitshelf_cmd_shim(content: &str) -> bool {
        content
            .lines()
            .take(3)
            .any(|line| line.trim() == WINDOWS_SHIM_MARKER)
    }
    ```
  - `src/platform/linux.rs`: `open_external_url` (`xdg-open`), `reveal_in_file_manager` (no-op on Linux; toast + clipboard command already handles it), `copy_to_clipboard` (`wl-copy` → `xclip`), `read_from_clipboard` (`wl-paste` → `xclip` → `xsel`), `detect_os_locale` (`None` — POSIX env vars handled in `i18n.rs`).
  - `src/platform/macos.rs`:
    - `open_external_url`: `Command::new("open").arg(url).spawn()`.
    - `reveal_in_file_manager`: `Command::new("open").arg("-R").arg(path).spawn()`.
    - `copy_to_clipboard`: `pbcopy` with `.env("LANG", "en_US.UTF-8")`.
    - `read_from_clipboard`: `pbpaste` with `.env("LANG", "en_US.UTF-8")`.
    - `detect_os_locale`: `defaults read -g AppleLanguages` parsed via `parse_macos_apple_languages`.
    - `launch_app_bundle(app_path: &Path)`: `Command::new("open").arg("-a").arg(app_path).spawn()`.
    - `mount_dmg_readonly(dmg_path: &Path, mount_point: &Path)` + `DmgMountGuard` calling `hdiutil detach -force` on drop.
    - `copy_app_bundle_ditto(src_app: &Path, dst_app: &Path)`: `/usr/bin/ditto`.
    - `launch_in_macos_terminal_app(exec_path: &Path, hold: bool)`: writes `0700` `.command` script into `std::env::temp_dir()` using single-quoted path + optional `"read -n 1 -s -r -p ..."` when `hold`, spawns `open -a Terminal <script>`.
  - `src/platform/windows.rs`:
    - `CREATE_NO_WINDOW: u32 = 0x0800_0000` via `std::os::windows::process::CommandExt::creation_flags`.
    - `open_external_url`: verify `url::Url::parse(url)` scheme is `http` or `https`, then run `powershell.exe -NoProfile -NonInteractive -Command "Start-Process -FilePath $env:GITSHELF_OPEN_TARGET"` with `.env("GITSHELF_OPEN_TARGET", url)` and `CREATE_NO_WINDOW`.
    - `reveal_in_file_manager`: `Command::new("explorer.exe").arg(format!("/select,{}", path.display())).spawn()`.
    - `copy_to_clipboard` / `read_from_clipboard`: `powershell.exe -NoProfile -NonInteractive -STA` with `CREATE_NO_WINDOW` and UTF-8 `InputEncoding`/`OutputEncoding`.
    - `detect_os_locale`: `powershell.exe -NoProfile -NonInteractive -Command "(Get-UICulture).Name"` with `CREATE_NO_WINDOW`.
    - `create_start_menu_shortcut(lnk_path: &Path, target_exe: &Path, description: &str)`: `powershell.exe -NoProfile -NonInteractive` with `CREATE_NO_WINDOW` using `New-Object -ComObject WScript.Shell` and passing all strings via `GITSHELF_LNK_*` env vars.

- [ ] **Step 4: Update `src/config.rs`, `src/terminal.rs`, `src/image_cache.rs`, `src/theme.rs`, and `src/app/mod.rs`**

1. `src/config.rs`:
   - Remove `use std::os::unix::fs::OpenOptionsExt;`.
   - Replace `.mode(0o600)` in `save_to` with:
     ```rust
     let mut opts = OpenOptions::new();
     opts.write(true).create_new(true);
     crate::platform::set_owner_only_mode(&mut opts);
     let mut f = opts.open(&tmp)?;
     ```
   - Gate `mode` assertion in `save_to_uses_0600_mode_and_leaves_no_temp_files` with `#[cfg(unix)]`.
2. `src/terminal.rs`:
   - Replace `use std::os::unix::fs::PermissionsExt;` with `#[cfg(unix)] use std::os::unix::fs::PermissionsExt;`.
   - Implement `executable(name: &str) -> Option<PathBuf>` cleanly for both Unix (`mode & 0o111 != 0`) and Windows (searching `PATHEXT` extensions `.exe`, `.cmd`, `.bat`, `.com` when `name` has no extension).
   - Implement `find()` and `command(terminal, hold)` per OS:
     - Linux: unchanged (keep existing `builds_command_args_for_modern_linux_terminals` test green!).
     - macOS: `$TERMINAL`, `ghostty`, `kitty`, `alacritty`, `wezterm`; fallback path `"Terminal.app"` handled by `launch_in_terminal(exec_path, hold)` helper.
     - Windows: `wt.exe` (`wt -d <dir> cmd /K <exe>` or `/C <exe>`), `pwsh.exe`, `powershell.exe`, `cmd.exe` (`/C start "" cmd /K ...` or `cmd /K`).
   - Add a high-level `pub(crate) fn spawn_in_terminal(exec_path: &std::path::Path, hold: bool) -> Result<std::process::Child>` that works across Linux, macOS, and Windows (while keeping `find()` & `command()` intact for `src/aur.rs` on Linux!).
3. `src/image_cache.rs`:
   - Change `dirs::cache_dir().unwrap_or_else(|| PathBuf::from("/tmp"))` to `dirs::cache_dir().unwrap_or_else(std::env::temp_dir)`.
4. `src/theme.rs`:
   - Keep `OmarchyTheme::load_live()` and `parse_colors_toml()` cross-platform (tests run everywhere), and wrap `spawn_theme_watcher` body so on `#[cfg(not(target_os = "linux"))]` it returns `None` immediately (never watching `$HOME` on macOS/Windows).
5. `src/app/mod.rs`:
   - In `apply_theme_to_window`, set `p.set_font_family(ui_font.into())` and `p.set_font_mono(mono_font.into())` from `gitshelf::platform::ui_fonts()`.
   - Delegate `open_external_url`, `copy_to_clipboard`, `read_from_clipboard`, and `sanitize_single_line_paste` to `gitshelf::platform`.

- [ ] **Step 5: Run tests & clippy to verify Task 1**

Run:
```bash
RUSTUP_TOOLCHAIN=1.97.1 cargo fmt --all -- --check && \
RUSTUP_TOOLCHAIN=1.97.1 cargo clippy --locked --all-targets --all-features -- -D warnings && \
RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --all-features
```
Expected: All existing + new platform tests PASS, 0 clippy warnings.

- [ ] **Step 6: Commit Task 1**

```bash
git add src/platform/ src/lib.rs src/config.rs src/terminal.rs src/image_cache.rs src/theme.rs src/app/mod.rs
git commit -m "feat(platform): add cross-platform abstraction layer for macOS and Windows"
```

---

### Task 2: Cross-Platform `HostOs`, `AssetKind`, `asset_ranker.rs` & `catalog.rs`

**Files:**
- Modify: `src/models.rs:95-140`
- Modify: `src/asset_ranker.rs:1-600`, `src/asset_ranker.rs:780-989`
- Modify: `src/catalog.rs:15-30`
- Modify: `src/i18n.rs:130-165` (match arms for new `AssetKind` variants so workspace compiles cleanly)
- Modify: `src/installer.rs:125-145`, `src/installer.rs:790-910` (minimal compile update for `compatible_host` & new `AssetKind` variants; full macOS/Windows install logic is in Task 3)
- Modify: `src/main.rs:1930-1945`, `src/main.rs:3695-3720` (update `compatible_linux` → `compatible_host` & `HostEnv` test constructor)

**Interfaces:**
- Consumes: `crate::asset_ranker::SystemArch`
- Produces:
  - `pub enum HostOs { Linux(LinuxDistro), MacOs, Windows }`
  - `pub struct HostEnv { pub os: HostOs, pub arch: String }`
  - `HostEnv::linux(distro: LinuxDistro, arch: impl Into<String>) -> Self`
  - `HostEnv::macos(arch: impl Into<String>) -> Self`
  - `HostEnv::windows(arch: impl Into<String>) -> Self`
  - `HostEnv::detect() -> Self`
  - `HostEnv::platform_id(&self) -> &'static str` (`"linux"` | `"macos"` | `"windows"`)
  - `HostEnv::os_chip_label(&self) -> &'static str` (`"LINUX"` | `"MACOS"` | `"WINDOWS"`)
  - `HostEnv::is_linux(&self) -> bool`
  - `HostEnv::linux_distro(&self) -> Option<&LinuxDistro>`
  - `HostEnv::label(&self) -> String`
  - `AssetKind::{MacDmg, MacPkg, WinInstaller}`
  - `RankedAsset::compatible_host: bool`
  - `pub fn is_windows_installer_exe(lower_name: &str) -> bool`
  - `pub fn detect_supported_platforms_for_host(releases: &[ReleaseInfo], host: &HostEnv) -> Vec<String>`
  - `pub fn detect_supported_platforms(releases: &[ReleaseInfo]) -> Vec<String>` (delegates using `HostEnv::detect()`)

- [ ] **Step 1: Write failing cross-platform ranking tests in `src/asset_ranker.rs`**

Add unit tests covering:
1. `macos_arm64_prefers_native_dmg_over_pkg_universal_and_rosetta`: given `app-macos-x86_64.dmg`, `app-macos-universal.dmg`, `app-macos-arm64.dmg`, `app-macos-arm64.pkg`, `app-linux-x86_64.AppImage`:
   - `select_release_assets(&assets, &HostEnv::macos("aarch64"), true, false)` excludes the Linux AppImage and returns the 4 macOS assets ordered deterministically by `(os_rank, arch_rank, extension_rank)`: `arm64.dmg` (rank 3, `.dmg`) → `arm64.pkg` (rank 3, `.pkg`, `AssetKind::MacPkg`) → `universal.dmg` (rank 2, `.dmg`) → `x86_64.dmg` (rank 1, badge contains `ROSETTA`).
   - Also verify `app-universal.dmg` ranks ahead of `app-universal.pkg` when both share `Universal` arch rank.
2. `windows_x64_prefers_portable_zip_and_exe_over_setup_exe_and_msi`:
   - Given `tool-win-x64.zip`, `tool-win-x64.exe`, `tool-win-x64-setup.exe`, `tool-win-x64.msi`, `tool-linux-x86_64.tar.gz`:
   - `select_release_assets(&assets, &HostEnv::windows("x86_64"), true, false)` excludes Linux tar.gz, classifies `tool-win-x64.exe` as `AssetKind::Binary`, `tool-win-x64-setup.exe` & `tool-win-x64.msi` as `AssetKind::WinInstaller`, and orders `zip` → portable `.exe` → `.msi` → `setup.exe`, all with `compatible_host = true`.
3. `windows_x64_marks_32bit_as_32bit_and_download_only`:
   - Given `tool-win-x86.zip` and `tool-win-x64.zip` on `HostEnv::windows("x86_64")`, x64 is first (`compatible_host = true`), x86 is second (`badge.contains("32-BIT")`, `compatible_host = false`).
4. `detect_supported_platforms_for_host_orders_current_os_first`:
   - On `HostEnv::macos("aarch64")`, returns `["MACOS", "LINUX", "WINDOWS"]` (or `"MACOS"` first).
   - On `HostEnv::windows("x86_64")`, returns `"WINDOWS"` first.
   - On `HostEnv::linux(LinuxDistro::Arch, "x86_64")`, returns `"LINUX"` first (preserving existing test).
5. `windows_installer_exe_classifier`:
   - `is_windows_installer_exe("app-1.0-setup.exe") == true`
   - `is_windows_installer_exe("app-installer-x64.exe") == true`
   - `is_windows_installer_exe("app-nsis-x64.exe") == true`
   - `is_windows_installer_exe("rg-14.1.0-x86_64-pc-windows-msvc.exe") == false`
   - `is_windows_installer_exe("fd.exe") == false`

- [ ] **Step 2: Run tests to verify failure before implementation**

Run: `RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --lib asset_ranker::tests`
Expected: Compile error (new types/methods do not exist yet).

- [ ] **Step 3: Implement `HostOs`, `AssetKind`, `asset_ranker.rs`, `catalog.rs`, and update callers**

1. `src/models.rs`:
   - Add `MacDmg`, `MacPkg`, `WinInstaller` to `AssetKind` and labels (`"DMG"`, `"PKG"`, `"Installer"` / `"Установщик"`).
   - Rename `RankedAsset::compatible_linux` to `RankedAsset::compatible_host`.
2. `src/asset_ranker.rs`:
   - Add `HostOs` enum and update `HostEnv` struct with `detect()`, `linux()`, `macos()`, `windows()`, `platform_id()`, `os_chip_label()`, `is_linux()`, `linux_distro()`, `label()`.
   - Add `is_windows_installer_exe(lower: &str) -> bool`:
     ```rust
     pub fn is_windows_installer_exe(lower: &str) -> bool {
         if !lower.ends_with(".exe") {
             return false;
         }
         let norm = lower.replace('_', "-");
         has_any_token(
             &norm,
             &[
                 "setup",
                 "installer",
                 "install",
                 "nsis",
                 "inno",
                 "squirrel",
                 "bootstrapper",
                 "webinstaller",
                 "web-installer",
                 "updater",
                 "uninstaller",
             ],
         )
     }
     ```
   - Update `classify_asset(asset, host, host_arch)`:
     - Branch cleanly on `&host.os`:
       - `HostOs::Linux(distro)`: exact existing classification rules (100% preserved).
       - `HostOs::MacOs`:
         - `.dmg` → `(AssetKind::MacDmg, "DMG", true)`
         - `.pkg` → `(AssetKind::MacPkg, "PKG", true)`
         - Supported archive (`.zip`, `.tar.gz`, `.tgz`, `.tar.xz`, `.txz`, `.tar.zst`) with `os == "macos" || os == "any"` → `(AssetKind::Archive, archive_label, true)`
         - Standalone binary with `os == "macos"` → `(AssetKind::Binary, "BIN", true)`
         - Linux/Windows/Android formats → `(AssetKind::OtherOs, label, false)`
       - `HostOs::Windows`:
         - `.msi` / `.msix` / `.appx` → `(AssetKind::WinInstaller, "MSI" / "MSIX", true)`
         - `.exe` → if `is_windows_installer_exe(&lower)` then `(AssetKind::WinInstaller, "SETUP", true)` else `(AssetKind::Binary, "EXE", true)`
         - Supported archive (`.zip`, `.tar.gz`, `.tgz`, `.tar.xz`, `.txz`, `.tar.zst`) with `os == "windows" || os == "any"` → `(AssetKind::Archive, archive_label, true)`
         - Linux/macOS/Android formats → `(AssetKind::OtherOs, label, false)`
     - Badges:
       - Keep `32-BIT` badge on 64-bit Linux/Windows for 32-bit assets.
       - Add `ROSETTA` badge on `HostOs::MacOs` + `SystemArch::Aarch64` when asset arch is `SystemArch::X86_64`.
     - `compatible_host`:
       - On `HostOs::MacOs`: `(os == "macos" || os == "any") && native_host_fmt && arch_rank_for_os(&asset.name, &host.os, host_arch) >= 1`.
       - On `HostOs::Linux(_)` / `HostOs::Windows`: `(os == host.platform_id() || os == "any") && native_host_fmt && arch_rank_for_os(&asset.name, &host.os, host_arch) >= 2`.
   - Update `select_release_assets`:
     - Filter by `os == host_plat || os == "any"` and `is_arch_compatible_for_os(&r.asset.name, &host.os, host_arch)` and `!matches!(r.kind, AssetKind::OtherOs | AssetKind::Auxiliary)`.
     - Apply `hide_foreign_linux_pkgs` only when `host.is_linux()`.
     - Build `os_order` dynamically with `[host.platform_id(), "any", ...remaining]`.
     - For `extension_rank_for_asset(ranked, priority)`: when `ranked.kind == AssetKind::WinInstaller && lower.ends_with(".exe")`, match against virtual `".installer.exe"` entry in Windows priority list `[".zip", ".exe", ".tar.zst", ".tar.xz", ".tar.gz", ".msi", ".installer.exe", ".msix", ".appx"]`.
   - Update `detect_supported_platforms_for_host(releases, host)` and keep `detect_supported_platforms(releases)` calling `detect_supported_platforms_for_host(releases, &HostEnv::detect())`.
3. `src/catalog.rs`:
   - `CatalogFilter::default()` sets `platform: crate::asset_ranker::HostEnv::detect().platform_id().into()`.
   - Update catalog tests that construct `CatalogFilter::default()` expecting `"linux"` (or explicitly set `platform: "linux".into()` in tests asserting `topic:linux` so tests pass on macOS & Windows CI too!).
4. Update `src/i18n.rs`, `src/installer.rs`, `src/main.rs`, `src/app/state.rs` for `compatible_host`, `HostEnv::linux(...)`, and new `AssetKind` match arms.

- [ ] **Step 4: Run tests & clippy to verify Task 2**

Run:
```bash
RUSTUP_TOOLCHAIN=1.97.1 cargo fmt --all -- --check && \
RUSTUP_TOOLCHAIN=1.97.1 cargo clippy --locked --all-targets --all-features -- -D warnings && \
RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --all-features
```
Expected: All existing Linux tests + new macOS & Windows asset ranking tests PASS.

- [ ] **Step 5: Commit Task 2**

```bash
git add src/models.rs src/asset_ranker.rs src/catalog.rs src/i18n.rs src/installer.rs src/main.rs src/app/state.rs
git commit -m "feat(ranker): generalize HostEnv and asset ranking for macOS and Windows"
```

---

### Task 3: Cross-Platform Safe Archive Extraction & Transactional Installer (`src/installer.rs` + `src/platform/`)

**Files:**
- Modify: `src/installer.rs:1-460`, `src/installer.rs:750-1650`, `src/installer.rs:1900-2220`, `src/installer.rs` tests
- Modify: `src/platform/macos.rs` (add `.app` bundle finder + `Info.plist` `CFBundleExecutable` reader + Mach-O finder)
- Modify: `src/platform/windows.rs` (add PE finder + `.cmd` shim slot checker + locked-file error classifier)
- Modify: `src/main.rs:2085-2115` (call `reveal_in_file_manager` on `DownloadedWithHint` for macOS/Windows)

**Interfaces:**
- Consumes: `crate::platform::{inspect_pe_executable, is_macho_executable, is_windows_helper_binary, is_macos_helper_binary, format_windows_cmd_shim, is_gitshelf_cmd_shim, validate_contained_symlink, set_executable_mode, create_symlink_file, reveal_in_file_manager}`, `crate::terminal::spawn_in_terminal`
- Produces:
  - Cross-platform `InstallPaths::default_user()` (Linux/macOS/Windows)
  - Cross-platform `is_direct_managed_install(ranked: &RankedAsset) -> bool`
  - `extract_archive_safe_with_limits` preserving contained relative symlinks on Unix, rejecting escaping/absolute symlinks, skipping symlinks on Windows
  - Pure testable helpers:
    - `pub fn find_app_bundle(dir: &Path, repo_name: &str) -> Option<PathBuf>`
    - `pub fn parse_info_plist_executable(xml: &str) -> Option<String>`
    - `pub fn ensure_safe_windows_shim_slot(shim_path: &Path, old_files: &[String]) -> Result<Option<String>>`
    - `pub fn hint_command_for_manual_package(kind: AssetKind, path: &Path) -> String`
  - Full macOS & Windows transactional install / launch / uninstall in `AppInstaller`.

- [ ] **Step 1: Write failing unit tests in `src/installer.rs`**

Add cross-platform unit tests (all compiled & run on Linux, macOS, and Windows!):
1. `direct_managed_install_matrix_for_linux_macos_and_windows`:
   - `MacDmg` (`compatible_host=true`) → `true`
   - `MacPkg` (`compatible_host=true`) → `false`
   - `WinInstaller` (`compatible_host=true`) → `false`
   - `Archive` / `Binary` (`compatible_host=true`) → `true`, (`compatible_host=false`) → `false`
2. `hint_command_for_manual_package_formats_macos_and_windows_safely`:
   - `MacPkg` → `open '/tmp/My App.pkg'`
   - `WinInstaller` (`.msi`) → `msiexec /i "C:\Users\me\Downloads\app.msi"`
   - `WinInstaller` (`.exe`) → `"C:\Users\me\Downloads\app-setup.exe"`
3. `extract_archive_preserves_contained_relative_symlink_and_rejects_escape`:
   - Build a `.tar.gz` containing `Demo.app/Contents/Frameworks/Foo.framework/Versions/A/Foo` + relative symlink `Versions/Current -> A`: extracts cleanly on Unix and symlink resolves to `A`.
   - Build a `.tar.gz` containing escaping symlink `evil -> ../../../etc/passwd` and absolute symlink `abs -> /etc/passwd`: `extract_archive_safe` returns `Err` (Zip-Slip!).
4. `find_app_bundle_and_parse_info_plist_executable`:
   - Creates temp tree with `Foo.app/Contents/Info.plist` (`<key>CFBundleExecutable</key><string>FooBin</string>`) and `Foo.app/Contents/MacOS/FooBin`; verifies `find_app_bundle` finds `Foo.app` and `parse_info_plist_executable` extracts `"FooBin"`.
5. `windows_shim_slot_protects_foreign_cmd_and_allows_owned_shim`:
   - Non-existent shim → `Ok(None)`.
   - Existing shim with `:: gitshelf-shim` → `Ok(Some(prev_content))`.
   - Existing foreign `.cmd` without marker → `Err` conflict!
6. `remove_owned_path_safe_handles_macos_app_and_windows_lnk_and_cmd_shim`:
   - Removes `.app` dir inside `applications_dir` (refuses `.app` outside `applications_dir` and `apps_root`).
   - Removes `.lnk` file inside `applications_dir` (refuses random `.txt` outside managed dirs).
   - Removes `.cmd` file with `:: gitshelf-shim` marker inside `bin_dir`, and refuses to delete a foreign `.cmd` file without the marker.

- [ ] **Step 2: Run new installer tests to verify failure before implementation**

Run: `RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --lib installer::tests::direct_managed_install_matrix`
Expected: Compile error / FAIL.

- [ ] **Step 3: Implement cross-platform installer, extraction, launch, and uninstall**

1. Gate `#[cfg(unix)] use std::os::unix::fs::{PermissionsExt, symlink};` in `src/installer.rs`.
2. Update `InstallPaths::default_user()`:
   - `#[cfg(target_os = "macos")]`: `apps_root = data.join("gitshelf").join("apps")`, `bin_dir = home.join(".local/bin")`, `applications_dir = home.join("Applications").join("GitShelf")`, `icons_dir = data.join("gitshelf").join("icons")`.
   - `#[cfg(target_os = "windows")]`: `apps_root = data.join("gitshelf").join("apps")`, `bin_dir = data.join("gitshelf").join("bin")`, `applications_dir = dirs::config_dir().unwrap_or_else(|| data.clone()).join("Microsoft").join("Windows").join("Start Menu").join("Programs").join("GitShelf")`, `icons_dir = data.join("gitshelf").join("icons")`.
   - `#[cfg(not(any(target_os = "macos", target_os = "windows")))]`: existing Linux paths unchanged.
3. Update `is_direct_managed_install(ranked)`:
   ```rust
   pub fn is_direct_managed_install(ranked: &RankedAsset) -> bool {
       if !ranked.compatible_host {
           return false;
       }
       match ranked.kind {
           AssetKind::AppImage | AssetKind::Archive | AssetKind::Binary | AssetKind::MacDmg => true,
           AssetKind::Flatpak => {
               ranked.asset.name.to_lowercase().ends_with(".flatpakref")
                   || crate::flatpak::bundles_available()
           }
           AssetKind::ArchPackage
           | AssetKind::DebPackage
           | AssetKind::RpmPackage
           | AssetKind::MacPkg
           | AssetKind::WinInstaller => false,
           _ => false,
       }
   }
   ```
4. Update `install_asset_with_auth`:
   - Route `ArchPackage | DebPackage | RpmPackage | MacPkg | WinInstaller` to `download_asset_with_auth` → `InstallOutcome::DownloadedWithHint { path, hint_cmd: hint_command_for_manual_package(ranked.kind, &path) }`.
   - For macOS `.dmg` containing only `.pkg` (no `.app`), copy downloaded `.dmg` cleanly to Downloads using `commit_part_file_without_overwrite` and return `InstallOutcome::DownloadedWithHint`.
5. Update `extract_archive_safe_with_limits` (both `zip` and `tar`):
   - Validate contained relative symlinks via `crate::platform::validate_contained_symlink(dest_dir, &rel, &target)` and create them on `#[cfg(unix)]`; skip symlinks cleanly on `#[cfg(not(unix))]`.
   - Replace direct `fs::Permissions::from_mode` with `crate::platform::set_executable_mode(&out_path, mode)`.
6. Implement OS branches cleanly in `install_downloaded_file_with_icon_and_cancel`:
   - Keep Linux branch (`#[cfg(target_os = "linux")]`) 100% identical to current code.
   - Add `#[cfg(target_os = "macos")]` branch handling `MacDmg` (mount with `DmgMountGuard`, find `.app`, `ditto` to stage, validate Mach-O inside `Contents/MacOS`, commit atomically to `applications_dir` or `app_dir`), `Archive` (`.app` bundle OR Mach-O CLI binary + `~/.local/bin` symlink), and `Binary` (Mach-O validation + `~/.local/bin` symlink).
   - Add `#[cfg(target_os = "windows")]` branch handling `Archive` and `Binary` (PE validation + `PeSubsystem` inspection, GUI → Start Menu `.lnk` shortcut via `platform::windows::create_start_menu_shortcut`, Console → `.cmd` shim via `ensure_safe_windows_shim_slot` + atomic write, full backup & rollback, clear locked-file error message on `ErrorKind::PermissionDenied`).
7. Update `launch_installed`:
   - Keep Flatpak + Linux AppImage/ELF/terminal flow unchanged on Linux.
   - macOS: `.app` dir → `platform::macos::launch_app_bundle`, else `crate::terminal::spawn_in_terminal`.
   - Windows: inspect `PeSubsystem` → `Gui` launches with `.current_dir(parent)`, `Console` launches with `crate::terminal::spawn_in_terminal`.
8. Update `remove_owned_path_safe` (accepting `bin_dir: &Path` as well) so it safely deletes:
   - Symlinks pointing inside `apps_root` (existing)
   - Paths inside `apps_root` (existing)
   - `gitshelf-*.desktop` inside `applications_dir` (existing)
   - `*.app` directories directly inside `applications_dir` (macOS)
   - `*.lnk` files directly inside `applications_dir` (Windows)
   - `*.cmd` files directly inside `bin_dir` whose contents pass `is_gitshelf_cmd_shim` (Windows)
   - `*.png` files inside `icons_dir` (existing)
9. Update `refresh_desktop_db`: run `update-desktop-database` only on `#[cfg(target_os = "linux")]`.
10. Update `src/main.rs` on `Ok(InstallOutcome::DownloadedWithHint { path, hint_cmd })`:
    - Call `gitshelf::platform::reveal_in_file_manager(&path);` (no-op on Linux, Finder `open -R` on macOS, Explorer `/select` on Windows).

- [ ] **Step 4: Run tests & clippy to verify Task 3**

Run:
```bash
RUSTUP_TOOLCHAIN=1.97.1 cargo fmt --all -- --check && \
RUSTUP_TOOLCHAIN=1.97.1 cargo clippy --locked --all-targets --all-features -- -D warnings && \
RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --all-features
```
Expected: All existing Linux installer tests + all new cross-platform installer/symlink/shim/bundle tests PASS.

- [ ] **Step 5: Commit Task 3**

```bash
git add src/installer.rs src/platform/ src/main.rs
git commit -m "feat(installer): add native macOS and Windows transactional install, launch, and uninstall"
```

---

### Task 4: Cross-Platform UI, OS-Aware Localization & Windows Runtime Config

**Files:**
- Modify: `Cargo.toml:1-54`
- Modify: `src/i18n.rs:60-185`, `src/i18n.rs:1280-1357` (add `OsInstallStrings`, `format_no_host_build`, `detect_os_locale` fallback, tests)
- Modify: `ui/waybar_strip.slint:1-60`
- Modify: `ui/sidebar.slint:155-315`, `ui/sidebar.slint:465-524`
- Modify: `ui/detail_view.slint:1-30`, `ui/detail_view.slint:190-210`
- Modify: `ui/settings_view.slint:80-100`, `ui/settings_view.slint:495-565`
- Modify: `ui/app.slint:15-75`, `ui/app.slint:300-495`, `ui/app.slint:570-600`
- Modify: `src/app/mod.rs:85-260`
- Modify: `src/app/screenshot.rs:90-100`
- Modify: `src/app/state.rs:1080-1100`, `src/app/state.rs:1275-1332`
- Modify: `src/main.rs:1-185`, `src/main.rs:1065-1105`, `src/main.rs:1835-1855`

**Interfaces:**
- Consumes: `HostEnv`, `HostOs`, `platform::detect_os_locale`, `platform::ui_fonts`
- Produces:
  - `pub struct OsInstallStrings { pub tokens_hint: &'static str, pub inst_title: &'static str, pub inst_desc: &'static str, pub desktop_title: &'static str, pub desktop_desc: &'static str, pub symlink_title: &'static str, pub symlink_desc: &'static str, pub source_only_banner: &'static str }`
  - `Lang::os_install_strings(self, os: &HostOs) -> OsInstallStrings`
  - `Lang::format_no_host_build(self, host: &HostEnv) -> &'static str`
  - `MainWindow` properties: `is-linux-host`, `host-os-id`, `host-os-chip`, `app-version`

- [ ] **Step 1: Write failing i18n & state tests in `src/i18n.rs` and `src/main.rs`**

Add unit tests:
1. `os_install_strings_differ_by_os_and_are_populated_in_all_languages`:
   - Loop `lang` in `[En, Ru, Ua, Zh]` and `os` in `[HostOs::Linux(LinuxDistro::Arch), HostOs::MacOs, HostOs::Windows]`:
   - Assert every field of `lang.os_install_strings(&os)` is non-empty.
   - Assert macOS strings mention `Applications` / `.app` and do NOT mention `.desktop` or `FUSE2`.
   - Assert Windows strings mention `Start Menu` / `Пуск` / `开始菜单` (or `GitShelf`) and `%APPDATA%` / `%LOCALAPPDATA%`, and do NOT mention `chmod 0600` or `.desktop`.
   - Assert Linux strings match existing strings verbatim.
2. `format_no_host_build_reflects_os`:
   - `Lang::En.format_no_host_build(&HostEnv::macos("aarch64"))` → `"NO MACOS BUILD"`
   - `Lang::En.format_no_host_build(&HostEnv::windows("x86_64"))` → `"NO WINDOWS BUILD"`
   - `Lang::En.format_no_host_build(&HostEnv::linux(LinuxDistro::Arch, "x86_64"))` → `"NO LINUX BUILD"`
   - Check RU/UA/ZH variants too.

- [ ] **Step 2: Run i18n tests to verify failure before implementation**

Run: `RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --lib i18n::tests`
Expected: Compile error (`os_install_strings` / `format_no_host_build` not defined).

- [ ] **Step 3: Implement OS-aware i18n, Slint UI properties, Rust wiring, and `Cargo.toml` updates**

1. `Cargo.toml`:
   - Set `version = "0.3.0"`.
   - Update `description = "Native cross-platform app store for GitHub, GitLab, Codeberg, Flathub & AUR built with Rust + Slint"`.
   - Update `keywords = ["github", "store", "linux", "macos", "windows"]`.
   - Add target-scoped Slint software fallback for Windows (zero new crates):
     ```toml
     [target.'cfg(target_os = "windows")'.dependencies]
     slint = { version = "1.19.1", default-features = false, features = ["renderer-software"] }
     ```
2. `src/i18n.rs`:
   - In `Lang::detect_system()`, after checking `GITSHELF_LANG`, `LC_ALL`, `LC_MESSAGES`, `LANG`, fall back to `crate::platform::detect_os_locale().map(|l| Self::from_locale_str(&l)).unwrap_or(Self::En)`.
   - Implement `OsInstallStrings`, `Lang::os_install_strings(self, os: &HostOs)`, and `Lang::format_no_host_build(self, host: &HostEnv)` for all 4 languages (EN, RU, UA, ZH).
3. Slint UI files:
   - `ui/waybar_strip.slint`: add `in property <string> app-version: "0.3.0";` and display `"v" + root.app-version` instead of hardcoded `"v0.2.1"`.
   - `ui/sidebar.slint`:
     - Add `in property <bool> is-linux-host: true;` and `in property <string> host-os-id: "linux";`.
     - Gate Flathub and AUR `NavRow` (expanded) and `PxIconButton` (collapsed) behind `if root.is-linux-host : ...`.
     - In collapsed rail, choose platform filter icon based on `root.host-os-id` (`"macos"` → `macos.svg`, `"windows"` → `windows.svg`, default → `linux.svg`).
   - `ui/detail_view.slint`:
     - Add `in property <string> host-os-chip: "LINUX";`.
     - Highlight chip when `plat == root.host-os-chip` instead of `plat == "LINUX"`.
   - `ui/settings_view.slint`:
     - Add `in property <bool> is-linux-host: true;` and `in property <string> host-os-id: "linux";`.
     - Choose Install card header icon based on `root.host-os-id` (`linux.svg` / `macos.svg` / `windows.svg`).
     - Wrap the `inst-hide-foreign` row in `if root.is-linux-host : HorizontalLayout { ... }`.
   - `ui/app.slint`:
     - Add `in-out property <bool> is-linux-host: true;`, `in-out property <string> host-os-id: "linux";`, `in-out property <string> host-os-chip: "LINUX";`, `in-out property <string> app-version: "0.3.0";`.
     - Pass `app-version` to `WaybarStrip`, `is-linux-host` + `host-os-id` to `Sidebar` and `SettingsView`, `host-os-chip` to `DetailView`.
     - Fix `TopBar.platform-chip` expression so it shows `root.host-label` whenever `root.selected-platform == root.host-os-id`, and plain `"LINUX"` / `"MACOS"` / `"WINDOWS"` / `"ANDROID"` otherwise.
     - In the top source switcher bar (`ui/app.slint:420-430`), gate Flathub and AUR buttons cleanly using `if root.is-linux-host || (source.id != "flathub" && source.id != "aur") : PxButton { ... }` (or separate `PxButton`s for Flathub & AUR wrapped in `if root.is-linux-host`).
4. `src/app/mod.rs`, `src/app/state.rs`, `src/main.rs`:
   - Update `apply_locale_to_window(win: &MainWindow, lang: Lang, host: &HostEnv)` to populate `settings_tokens_hint`, `settings_inst_*`, and `detail_source_only_banner` from `lang.os_install_strings(&host.os)`.
   - In `src/main.rs`:
     - Add `#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]` at line 1.
     - Initialize `tracing_subscriber` checking `GITSHELF_LOG_LEVEL` → `RUST_LOG` → `"gitshelf=info"`.
     - Replace `"/tmp/gitshelf.png"` default screenshot output path with `std::env::temp_dir().join("gitshelf.png").to_string_lossy().into_owned()`.
     - At startup UI sync, set `win.set_is_linux_host(host.is_linux())`, `win.set_host_os_id(host.platform_id().into())`, `win.set_host_os_chip(host.os_chip_label().into())`, `win.set_selected_platform(host.platform_id().into())`, `win.set_app_version(env!("CARGO_PKG_VERSION").into())`.
     - In `win.on_select_nav`, if `!is_linux_host && matches!(nav_str.as_str(), "aur" | "flathub")`, normalize `nav_str = "discover".to_string()`.
     - Replace `s.lang().ui().action_no_linux` with `s.lang().format_no_host_build(&s.host)`.
   - In `src/app/state.rs`:
     - Pass `&state.host` into `detect_supported_platforms_for_host(&state.releases, &state.host)`.
     - Update `update_selected_asset_cta` target string for `HostOs::MacOs` (`~/Applications/GitShelf`, `~/.local/bin/<name>`, `~/Downloads/<file> · Finder`), `HostOs::Windows` (`Start Menu (GitShelf)`, `%LOCALAPPDATA%\gitshelf\bin\<name>.cmd`, `Downloads\<file> · Explorer`), and `HostOs::Linux(_)` (unchanged).
     - Use `lang.format_no_host_build(&state.host)` when `has_other_os && !state.show_all_platforms`.

- [ ] **Step 4: Run full checks + headless screenshot smoke test**

Run:
```bash
RUSTUP_TOOLCHAIN=1.97.1 cargo fmt --all -- --check && \
RUSTUP_TOOLCHAIN=1.97.1 cargo clippy --locked --all-targets --all-features -- -D warnings && \
RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --all-features && \
RUSTUP_TOOLCHAIN=1.97.1 cargo run --locked --features screenshots -- --screenshot /tmp/gitshelf-smoke-grid.png --view grid --lang en && \
test -s /tmp/gitshelf-smoke-grid.png && rm -f /tmp/gitshelf-smoke-grid.png
```
Expected: All tests PASS, clippy clean, `--locked` untouched, screenshot renders cleanly.

- [ ] **Step 5: Commit Task 4**

```bash
git add Cargo.toml src/i18n.rs src/app/mod.rs src/app/state.rs src/main.rs ui/
git commit -m "feat(ui,i18n): adapt UI, localization, and runtime config for macOS and Windows"
```

---

### Task 5: 3-OS CI & Release Workflows + Architecture & Design Documentation

**Files:**
- Modify: `.github/workflows/ci.yml`
- Modify: `.github/workflows/release.yml`
- Modify: `ARCHITECTURE.md`
- Modify: `DESIGN.md`

**Interfaces:**
- Consumes: `Cargo.toml` (`version = "0.3.0"`), `--version`, `--features screenshots --screenshot`
- Produces:
  - 3-OS CI matrix (`ubuntu-latest`, `macos-latest`, `windows-latest`)
  - Atomic 3-OS Release pipeline publishing:
    - `gitshelf-linux-x86_64.tar.gz` + `.sha256`
    - `gitshelf-linux-x86_64.AppImage` + `.sha256`
    - `gitshelf-macos-universal.dmg` + `.sha256`
    - `gitshelf-macos-universal.tar.gz` + `.sha256`
    - `gitshelf-windows-x86_64.zip` + `.sha256`
  - Up-to-date `ARCHITECTURE.md` (with updated Mermaid diagram) and `DESIGN.md`

- [ ] **Step 1: Update `.github/workflows/ci.yml` to a 3-OS matrix**

Configure `jobs.test` with:
- `matrix.include`:
  - `{ os: ubuntu-latest, name: "Linux x86_64", check_fmt: true }`
  - `{ os: macos-latest, name: "macOS arm64", check_fmt: false }`
  - `{ os: windows-latest, name: "Windows x86_64", check_fmt: false }`
- Linux apt-get deps only on `runner.os == 'Linux'`.
- `dtolnay/rust-toolchain@stable` with `rustfmt, clippy` + `Swatinem/rust-cache@v2`.
- `cargo fmt --all -- --check` when `matrix.check_fmt`.
- `cargo clippy --locked --all-targets --all-features -- -D warnings`.
- `cargo test --locked --all-features`.
- Headless first-frame smoke test on all 3 OSes (`cargo run --locked --features screenshots -- --screenshot <tmp>/grid.png --view grid --lang en` verifying non-empty PNG).

- [ ] **Step 2: Update `.github/workflows/release.yml` for Linux + macOS Universal 2 + Windows x64 + atomic publish**

Structure with 4 jobs:
1. `release-linux-x86_64` (`ubuntu-22.04`): preserve existing build, AppImage, tarball, Xvfb smoke tests; upload artifacts via `actions/upload-artifact@v4` (name: `release-linux-x86_64`).
2. `release-macos-universal` (`macos-14`):
   - `actions/checkout@v4` + `dtolnay/rust-toolchain@stable` with `targets: aarch64-apple-darwin,x86_64-apple-darwin` + `Swatinem/rust-cache@v2`.
   - Verify tag matches `Cargo.toml` version.
   - `cargo test --locked --all-features` + screenshot smoke test in clean `HOME`.
   - Build both targets (`--release --locked --target aarch64-apple-darwin` & `--target x86_64-apple-darwin`).
   - `lipo -create target/aarch64-apple-darwin/release/gitshelf target/x86_64-apple-darwin/release/gitshelf -output gitshelf` + verify `lipo -info gitshelf` contains both `x86_64` and `arm64`.
   - Install `librsvg` (`brew install librsvg`), render iconset PNGs (`16`, `32`, `128`, `256`, `512` + `@2x`) into `gitshelf.iconset`, run `iconutil -c icns gitshelf.iconset -o gitshelf.icns`.
   - Assemble `GitShelf.app` (`Contents/MacOS/gitshelf`, `Contents/Resources/gitshelf.icns`, `Contents/Info.plist` with `CFBundleName=GitShelf`, `CFBundleIdentifier=io.github.astro1961.gitshelf`, `CFBundleShortVersionString=$TAG_VER`, `CFBundleExecutable=gitshelf`, `CFBundleIconFile=gitshelf`, `NSHighResolutionCapable=true`, `LSMinimumSystemVersion=12.0`).
   - Ad-hoc sign: `codesign --force --deep --sign - GitShelf.app` + `codesign --verify --deep --strict GitShelf.app`.
   - Package `gitshelf-macos-universal.dmg` (stage `GitShelf.app` + `/Applications` symlink, run `hdiutil create -volname GitShelf -srcfolder dmg-root -ov -format UDZO gitshelf-macos-universal.dmg`) and `gitshelf-macos-universal.tar.gz` (`GitShelf.app`, `LICENSE`, `README.md`), plus `shasum -a 256` `.sha256` files.
   - Smoke test `.dmg`: attach read-only to temp mount, run `GitShelf.app/Contents/MacOS/gitshelf --version` in clean `HOME`, verify output equals `gitshelf $TAG_VER`, detach cleanly.
   - Upload artifacts via `actions/upload-artifact@v4` (name: `release-macos-universal`).
3. `release-windows-x86_64` (`windows-latest`, `shell: pwsh`):
   - `actions/checkout@v4` + `dtolnay/rust-toolchain@stable` + `Swatinem/rust-cache@v2`.
   - Verify tag matches `Cargo.toml` version.
   - `cargo test --locked --all-features` + screenshot smoke test in clean temp profile (`LOCALAPPDATA`, `APPDATA`, `USERPROFILE`).
   - `cargo build --release --locked`.
   - Stage `dist/gitshelf/` (`target/release/gitshelf.exe`, `LICENSE`, `README.md`), package `Compress-Archive -Path dist/gitshelf/* -DestinationPath gitshelf-windows-x86_64.zip`, write lowercase `sha256sum`-format `gitshelf-windows-x86_64.zip.sha256`.
   - Smoke test: extract `.zip` to clean temp dir, run `$ver = (& "$unpack\gitshelf.exe" --version | Out-String).Trim()`, verify `$ver -eq "gitshelf $tagVer"`.
   - Upload artifacts via `actions/upload-artifact@v4` (name: `release-windows-x86_64`).
4. `publish-release` (`ubuntu-latest`, `needs: [release-linux-x86_64, release-macos-universal, release-windows-x86_64]`):
   - Download all 3 artifact bundles via `actions/download-artifact@v4` with `merge-multiple: true`.
   - Verify `sha256sum -c *.sha256`.
   - Publish all 10 files (5 archives/bundles + 5 `.sha256` checksums) in one atomic GitHub Release via `softprops/action-gh-release@v2`.

- [ ] **Step 3: Update `ARCHITECTURE.md` and `DESIGN.md`**

- `ARCHITECTURE.md`: update Mermaid flowchart to include `Platform[src/platform/ (Linux · macOS · Windows)]` feeding UI, Providers, and Installer; document per-OS runtime behaviors (Wayland scroll on Linux, `hdiutil`/`ditto` on macOS, PE + `.lnk`/`.cmd` + software renderer fallback on Windows).
- `DESIGN.md`: keep the existing Wayland scrolling section intact and add sections for **Cross-Platform Native Installation**, **Binary Validation & Security Invariants**, and **Desktop Integration & Logging**.

- [ ] **Step 4: Validate YAML syntax and run full local verification suite**

Run:
```bash
python3 -c "import yaml; yaml.safe_load(open('.github/workflows/ci.yml')); yaml.safe_load(open('.github/workflows/release.yml')); print('YAML OK')" && \
RUSTUP_TOOLCHAIN=1.97.1 cargo fmt --all -- --check && \
RUSTUP_TOOLCHAIN=1.97.1 cargo clippy --locked --all-targets --all-features -- -D warnings && \
RUSTUP_TOOLCHAIN=1.97.1 cargo test --locked --all-features
```
Expected: `YAML OK`, formatting/clippy clean, all tests PASS.

- [ ] **Step 5: Commit Task 5**

```bash
git add .github/workflows/ci.yml .github/workflows/release.yml ARCHITECTURE.md DESIGN.md
git commit -m "ci,docs: add 3-OS CI/Release pipelines and update cross-platform docs"
```

---

## Final Verification Checklist (End of Milestone 1)

Before declaring Milestone 1 complete (and transitioning to Milestone 2: README refresh, then Milestone 3: Marketing):
1. `git diff origin/main` / `Cargo.lock` check: confirm **zero new crates** were added to `Cargo.lock`.
2. Full Linux suite green: `fmt --check`, `clippy --locked --all-targets --all-features -- -D warnings`, `test --locked --all-features`, `--features screenshots` headless render for `grid`, `detail`, `settings`.
3. Every spec requirement mapped:
   - `src/platform/` (`mod`, `linux`, `macos`, `windows`) — Task 1
   - Pure ELF/Mach-O/PE parsers + `.cmd` shim + symlink containment — Tasks 1 & 3
   - `HostOs` / `HostEnv` / `AssetKind` / `asset_ranker` / `catalog` — Task 2
   - Native macOS `.dmg`/`.app`/CLI & Windows `.zip`/`.exe`/`.lnk`/`.cmd` + Finder/Explorer reveal — Task 3
   - UI hiding Flathub/AUR off Linux, OS icons/chips, OS-aware 4-lang i18n, Windows subsystem & software renderer fallback — Task 4
   - 3-OS `ci.yml`, Universal macOS + Windows + Linux `release.yml`, `ARCHITECTURE.md`, `DESIGN.md` — Task 5
