# GitShelf Roadmap

This document tracks planned features, architectural improvements, and technical notes for upcoming versions of **GitShelf**. Priorities may shift based on user bug reports and community feedback after `v0.1.0`.

---

## v0.2.0 — Multi-Source App Store & Modular Core

### 1. Pluggable App Sources (`SourceProvider` Trait)
- [x] Route GitHub and Flathub through `SourceProvider`. Search returns a page and cursor support. Details combine metadata, releases, README and star state.
- [x] Add a dedicated Flathub sidebar entry, paginated search, AppStream screenshots and developer verification.
- [x] Add user installation from stable Flathub references and update commands. Live search and metadata tests pass.
- [ ] Verify install, update, launch and uninstall on a Flatpak host. Detect packaging-only updates.
- [ ] Add a shared Sources filter for combined catalogs.

- **Codeberg / Forgejo / Gitea**
  - [x] Shared REST API client for Codeberg or a configured HTTPS Forgejo/Gitea server with per-host token auth across all requests.
  - [x] Search, direct lookup, releases, assets, updates, per-project stars, starred feed and README.
  - [x] Switch sources above the catalog and configure server + access token in Settings.
- **GitLab (`gitlab.com` + Self-Hosted)**
  - [x] GitLab REST API v4 search, nested project URLs, releases, updates, README, Generic Package Registry, caching and configurable HTTPS host.
  - [x] Personal Access Token & `glab` CLI import, profile verification, stars and Sidebar navigation.
- **AUR (`aur.archlinux.org/rpc/v5`)**
  - [x] RPC search, package metadata and local version comparison for Arch / Omarchy users.
  - [x] Interactive terminal handoff to `paru` or `yay` for installs and updates.
  - [ ] Verify a complete interactive package transaction on a test system.
- **Curated AppImage Catalogs (Optional)**
  - AppImageHub / AM-style curated indexes to surface verified Linux AppImages with fewer non-app repositories.

### 2. Architecture Decomposition
Split the monolithic `src/main.rs` into focused, independently testable modules:
- [x] `src/http.rs` (service-specific pooled HTTP clients & stable hashing)
- [x] `src/app/{mod, icons, state, sync, screenshot}.rs`
- [x] `src/installer.rs` (async non-blocking install/uninstall, ELF/FUSE2 guards, README install guide fallback)
- [x] `ui/settings_view.slint` (4-tab Settings with multi-service accounts)

### 3. Expanded Automated Test Coverage
- [x] Download cancellation and partial-file cleanup tests.
- [x] Flatpak command failure and missing executable tests. Arch packages remain manual downloads.
- Multi-source pagination & deduplication tests.
- UI controller state transition tests (rapid tab/card switching during background operations).

---

## v0.2.x — Installer & Asset Polish

- [x] Label 32-bit files on compatible 64-bit hosts without changing ranking.
- [x] Inspect single-file Flatpak bundles through libflatpak and track the confirmed app ref. Live installation verification pending.
- [x] Split dense star groups by creation date down to one-second intervals. Queries with an explicit `created:` qualifier retain the previous pagination behavior.

## v0.2.x — UI & UX Fixes

- [x] **Interface language selector**: add/expose a clear setting to choose the UI language.
- [x] **Smooth Wayland scrolling** — Smooth touchpad input on redraw and limit momentum after a swipe. Preserve discrete mouse wheel steps.
- [x] **Notifications section redesign**: rework the notifications panel layout (currently appears misaligned/broken) and ensure actual notifications are properly displayed.
- [ ] **Preserve scroll position on pagination**: append newly loaded catalog pages below the current viewport without resetting or shifting the user's current scroll position.

## v0.3.0 — Cross-Platform Desktop & Distribution Packaging

- **Windows & macOS Native Builds**: abstract Unix-only helpers (`PermissionsExt`, symlinks, `.desktop` files, `xdg-open`, `wl-copy`/`xclip`) behind platform traits so the Rust + Slint client runs natively on Windows and macOS too.
- **Linux Packaging**:
  - AUR packages (`gitshelf` and `gitshelf-bin` `PKGBUILD`).
  - Official `.AppImage` artifact in GitHub Releases alongside `.tar.gz`.
  - Flatpak manifest for Flathub distribution.

---

## Launch & Marketing

### 1. Pre-Launch Packaging & Storefront
- [x] Complete UI/UX design polish pass before public announcement.
- [ ] Publish `v0.2.0` GitHub Release via GitHub Actions with `.AppImage` and `.tar.gz` artifacts.
- [ ] Publish `gitshelf-bin` (and `gitshelf`) to AUR for 1-command installation (`paru -S gitshelf-bin` / `yay -S gitshelf-bin`).
- [ ] Record a 20–30s demo video/GIF showcasing multi-source browsing (GitHub, GitLab, Codeberg, Flathub, AUR), 1-click install, README translation and live Omarchy theme switching.
- [ ] Refresh `README.md` with clear positioning ("Native Rust + Slint app store for Linux, no Electron"), hero media, 1-command install and comparison table.
- [ ] (Optional) Launch a lightweight GitHub Pages landing page and submit Flatpak manifest to Flathub for organic discovery.

### 2. Wave 1 — Soft Launch (Core Community)
- [ ] Share in Omarchy community (Discord / GitHub Discussions / `omarchy-pkgs`).
- [ ] Submit to Slint Showcase / Slint Discord.
- [ ] Post to `r/archlinux`, `r/hyprland` and `r/unixporn` (post-design polish) to gather early bug reports and polish rough edges.

### 3. Wave 2 — Broad Developer & Linux Launch (EN)
- [ ] Post `Show HN` on Hacker News highlighting native Rust + Slint (no Electron), multi-forge support (self-hosted GitLab & Forgejo/Gitea), ETag caching and FUSE2 fallback.
- [ ] Post Show & Tell with demo video to `r/linux`, `r/rust`, `r/selfhosted` and Lemmy (`!linux`, `!selfhosted`).
- [ ] Submit a PR to **This Week in Rust** (*Updates from Rust Community*).
- [ ] Send concise release tips (link + 3 screenshots + demo clip) to Linux media & YouTube news roundups (Linuxiac, OMG! Linux, It's FOSS, 9to5Linux, GamingOnLinux, The Linux Experiment, Brodie Robertson).

### 4. Wave 3 — RU Tech Community & Ongoing Cadence
- [ ] Publish a deep-dive technical & product article on **Habr** (architecture, Rust + Slint vs Electron, README AST parser, installer safety, multi-forge auth).
- [ ] Submit release announcement to **OpenNET** and relevant Linux / Arch / Rust Telegram communities.
- [ ] Maintain regular release highlights every 2–3 weeks with short visual clips of new features.

---

## Performance improvements (implemented)

- [x] Disabled unused comrak default features.
- [x] Moved software rendering behind the `screenshots` Cargo feature.
- [x] Shared the HTTP connection pool across GitHub, images and translation.
