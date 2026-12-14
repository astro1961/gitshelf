# GitShelf Roadmap

This document tracks planned features, architectural improvements, and technical notes for upcoming versions of **GitShelf**. Priorities may shift based on user bug reports and community feedback after `v0.1.0`.

---

## v0.2.0 — Multi-Source App Store & Modular Core

### 1. Pluggable App Sources (`SourceProvider` Trait)
Decouple catalog discovery and app details from GitHub behind a unified `SourceProvider` interface (`search`, `fetch_details`, `fetch_releases`, `fetch_readme`) and add a **Sources** filter section to the sidebar alongside Platforms and Categories.

- **Flathub (`flathub.org/api/v2`)**
  - Fast JSON search & AppStream metadata (icons, screenshots, categories, verified developer badges — no strict GitHub rate limits).
  - Direct user-space installation, updates, launch (`flatpak run`), and removal (`flatpak uninstall --user -y`).
- **Codeberg / Forgejo / Gitea**
  - Single Gitea/Forgejo REST API (`/api/v1`) client supporting **Codeberg** and **user-configured self-hosted Forgejo/Gitea servers**.
  - Full parity with GitHub flow (releases, assets, stars, README).
- **GitLab (`gitlab.com` + Self-Hosted)**
  - GitLab REST API v4 (`/api/v4/projects`, releases, Package Registry, raw README).
  - Flexible asset extraction from both release `assets.links` and release notes / Generic Package Registry.
- **AUR (`aur.archlinux.org/rpc/v5`)**
  - Fast RPC search & package metadata for Arch / Omarchy users.
  - Safe handoff to installed AUR helpers (`paru` / `yay`) or `makepkg` workflow without risking broken system state.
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
- Download cancellation & partial-file cleanup tests.
- Package manager failure & missing-binary tests (`flatpak` / `pacman`).
- Multi-source pagination & deduplication tests.
- UI controller state transition tests (rapid tab/card switching during background operations).

---

## v0.2.x — Installer & Asset Polish

- **32-bit Compatibility Badge (`32-BIT`)**: keep Komi-Store's ranking order while clearly flagging `x86` assets on `x86_64` (and `arm` on `aarch64`) with a compatibility warning (e.g., `multilib` requirement on Arch).
- **Opaque `.flatpak` Single-File Bundles**: inspect bundle metadata (`ostree` / `libflatpak`) to support tracked one-click install instead of falling back to `~/Downloads`.
- **Deep Star-Cluster Continuation**: fall back to `created:` date-range sharding when a query hits >1,000 repositories with identical star counts.

---

## v0.3.0 — Cross-Platform Desktop & Distribution Packaging

- **Windows & macOS Native Builds**: abstract Unix-only helpers (`PermissionsExt`, symlinks, `.desktop` files, `xdg-open`, `wl-copy`/`xclip`) behind platform traits so the Rust + Slint client runs natively on Windows and macOS too.
- **Linux Packaging**:
  - AUR packages (`gitshelf` and `gitshelf-bin` `PKGBUILD`).
  - Official `.AppImage` artifact in GitHub Releases alongside `.tar.gz`.
  - Flatpak manifest for Flathub distribution.

---

## Performance & Binary Footprint Backlog

- **Trim `comrak` default features (`default-features = false`)**: removes bundled `syntect` / `onig_sys` HTML syntax-highlighting grammars (unused by GitShelf's AST renderer) — expected **~10–12 MB binary reduction** and noticeably faster builds.
- **Optional `renderer-software` feature gate**: keep `--screenshot` headless rendering opt-in via a Cargo feature to shrink the standard GUI binary further.
- **Unified HTTP Connection Pool**: share a single `reqwest::Client` (HTTP/2 + `gzip`) across `GitHubClient`, `ImageCache`, and `TranslateEngine`.
