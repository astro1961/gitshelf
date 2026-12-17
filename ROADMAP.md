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
  - [x] Shared REST API client for public projects on Codeberg or a configured HTTPS Forgejo/Gitea server.
  - [x] Search, direct lookup, releases, assets, updates, per-project stars and README.
  - [x] Switch sources above the catalog and configure a custom server in Settings.
  - [ ] Add a starred-project feed.
- **GitLab (`gitlab.com` + Self-Hosted)**
  - [x] Public GitLab REST API v4 search, nested project URLs, releases, updates, raw README.md and configurable HTTPS host.
  - [x] Release `assets.links` and explicit Generic Package Registry URLs in release notes.
  - [ ] Browse packages independently of releases.
- **AUR (`aur.archlinux.org/rpc/v5`)**
  - [x] RPC search, package metadata and local version comparison for Arch / Omarchy users.
  - [x] Interactive terminal handoff to `paru` or `yay` for installs and updates.
  - [ ] Verify a complete interactive package transaction on a test system.
- **F-Droid & IzzyOnDroid**
  - Local SQLite-cached `index-v2.json` for fast, offline-capable verified Android APK browsing and downloads.
- **Curated AppImage Catalogs (Optional)**
  - AppImageHub / AM-style curated indexes to surface verified Linux AppImages with fewer non-app repositories.

### 2. Architecture Decomposition
Split the monolithic `src/main.rs` into focused, independently testable modules:
- `app/{state, navigation, events}`
- `catalog/{pagination, filters, search}`
- `sources/{github, flathub, forgejo, gitlab}`
- `installer/{appimage, archive, flatpak, transaction}`
- `ui/{catalog, details, settings}`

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

## v0.3.0 — Cross-Platform Desktop & Distribution Packaging

- **Windows & macOS Native Builds**: abstract Unix-only helpers (`PermissionsExt`, symlinks, `.desktop` files, `xdg-open`, `wl-copy`/`xclip`) behind platform traits so the Rust + Slint client runs natively on Windows and macOS too.
- **Linux Packaging**:
  - AUR packages (`gitshelf` and `gitshelf-bin` `PKGBUILD`).
  - Official `.AppImage` artifact in GitHub Releases alongside `.tar.gz`.
  - Flatpak manifest for Flathub distribution.

---

## Performance improvements (implemented)

- [x] Disabled unused comrak default features.
- [x] Moved software rendering behind the `screenshots` Cargo feature.
- [x] Shared the HTTP connection pool across GitHub, images and translation.
