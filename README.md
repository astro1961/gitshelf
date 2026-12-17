# GitShelf

A fast, native **GitHub, Codeberg, GitLab, Flathub and AUR app store** for **Linux**, built with **Rust + Slint**.

Browse GitHub releases with infinite scroll, inspect rich native-rendered READMEs with inline images and Lightbox preview, pick the right release asset for your system (or download binaries for Windows, macOS, and Android), translate READMEs on the fly, and install/update/uninstall Linux apps cleanly in one click — with built-in Catppuccin Mocha styling and optional live Omarchy theme sync.

![GitShelf Discovery Grid](docs/screenshots/grid.png)

## Arch User Repository

Select **AUR** with Linux or all platforms enabled. An empty search shows a small selection of packages. Enter a name or description and press Enter to search the AUR. Exact names come first. GitShelf caches the last result for five minutes and pages through it locally.

The package view shows versions, votes, licenses, dependencies and maintainer information. GitShelf checks the installed version with `pacman -Q` and compares it with `vercmp`. Use **Проверить версию** to refresh the package after a transaction.

Installation and updates open `paru` or `yay` in a terminal with `-S --aur --needed`. GitShelf prefers `paru` and looks for `xdg-terminal-exec`, Alacritty or Kitty. Review the community-maintained PKGBUILD and any install scripts before confirming. The system package manager owns these packages. They are excluded from GitShelf’s managed installation list.

Run `cargo test --lib live_aur -- --ignored --nocapture` to check the public API and local version lookup without installing packages.

For repository catalogs, **TOP** ranks loaded projects by stars + 10 × forks + one point per thousand downloads. **STARS** sorts by stars and **UPDATED** by last update, newest first. Offline Codeberg picks use a snapshot from 2026-12-17.

## GitLab

Select **GitLab** above the catalog and press Enter to search public projects. Enter a namespace such as `gitlab-org/cli`, a nested project path or a full HTTPS project URL to open a specific project. GitShelf reads README.md, release links and explicit same-server Generic Package Registry links in release notes. GitLab-generated source archives are excluded. Projects without packaged binaries can still be browsed.

For self-hosted GitLab, set the top-level `gitlab_host = "gitlab.example.org"` in `~/.config/gitshelf/config.toml` and restart. Use a dedicated HTTPS hostname serving API v4 at the root. Remove this setting to return to gitlab.com. Private projects and starring are unsupported.

## Codeberg, Forgejo and Gitea

Use the **Источник** buttons above the catalog to switch between GitHub, Codeberg, GitLab, Flathub and AUR even with the sidebar collapsed. Choose **+ Свой сервер** to enter a Forgejo or Gitea hostname and click **Открыть**. Clear the field to return to Codeberg.

Open **Codeberg / Gitea** and press Enter to search public repositories. Enter an exact project such as `forgejo/forgejo` or its full HTTPS URL to bypass repository search when Codeberg limits requests. Open the result to view README content and release attachments.

When search returns HTTP 429, GitShelf respects Retry-After or pauses search for five minutes if the header is missing. Results are cached for 15 minutes. During a pause, GitShelf can show saved results up to seven days old or a small built-in Codeberg selection. Direct project lookups remain available.

Codeberg is the default server. To configure your own Forgejo or Gitea instance manually, set the top-level key below in `~/.config/gitshelf/config.toml` before any table headers and restart GitShelf. Use a lowercase HTTPS hostname with an optional port. The API must be served at `/api/v1`. Remove the key to return to Codeberg.

```toml
forge_host = "git.example.org"
```

To toggle stars, add a token for the selected hostname to the optional `[forge_tokens]` table. Use a separate token with user star permissions and keep the config file private. Public catalog and download requests do not use the token. The sidebar's starred list remains GitHub-only.

```toml
[forge_tokens]
"git.example.org" = "YOUR_TOKEN"
```

## Flathub

Select **Flathub** in the sidebar with Linux or all platforms selected. Search results use Flathub ordering. Download counts show installations over the last month. A checkmark indicates developer verification by Flathub. Open an app to view AppStream details and screenshots.

Install the Flatpak CLI to install, update, launch or remove apps for the current user. GitShelf downloads the stable `.flatpakref` directly from Flathub. Update checks compare AppStream release versions, so packaging-only revisions may be missed.

Run `cargo test live_flathub -- --ignored` to check search, metadata and the GIMP installation reference without installing anything.

## Trackpad scrolling

Use **Настройки → Прокрутка трекпада** to adjust scrolling between 40% and 300%. Changes take effect immediately and persist in the UI settings. The default is 160% on Linux systems reporting an Apple `bcm5974` trackpad and 100% elsewhere. At 100% GitShelf passes events through unchanged. Scaling applies to continuous pixel deltas, including devices that report this type of scrolling. Discrete wheel steps retain their normal speed.

## New releases

Opening **Новые релизы** clears the unread badge. GitShelf remembers viewed projects in SQLite across restarts and cache cleanup. The first successful check establishes a baseline for the first page of the Linux GitHub feed. Startup and manual update checks then count newly encountered projects once per repository. A new push to a known project does not count again.

## Features

- **Native Rust + Slint UI**: crisp 2px pixel-bordered desktop aesthetic, Catppuccin Mocha default theme with optional live Omarchy `colors.toml` hot-reload, Grid / Compact List / Split Master-Detail views, keyboard navigation (`Esc`, floating `←` button).
- **Infinite Scroll Catalog & Live Search**: virtualized `ListView`, `100` repos per page, background prefetch at 75% scroll depth, automatic star and creation date pagination past GitHub Search API's 1,000-result cap, platform & category filters, and direct `owner/repo` lookup.
- **Smart Release Picker**: displays all supported OS chips (`LINUX`, `WINDOWS`, `MACOS`, `ANDROID`) in the app header; defaults to compatible assets for your current Linux architecture with a `[ ] ВСЕ ПЛАТФОРМЫ` toggle to download assets for any OS straight into `~/Downloads`.
- **Transactional Safe Installer**:
  - Supports `AppImage`, `.tar.gz`/`.tar.xz`/`.tar.zst`/`.zip` ELF archives, standalone Linux binaries, and `.flatpakref` (`flatpak --user`).
  - Stages and validates updates before swapping with automatic rollback on failure.
  - Protects `~/.local/bin` from overwriting non-GitShelf user scripts or foreign symlinks.
  - Tracks single-file `.flatpak` applications when the Flatpak CLI and Python 3 with PyGObject and the Flatpak 1.0 typelib are installed. Runtime bundles are rejected.
  - Labels x86 builds on x86_64 and ARM32 builds on aarch64 with `32-BIT`. These may require additional libraries.
  - Downloads `.pkg.tar.zst` and, when bundle tools are missing, `.flatpak` files into `~/Downloads` with a POSIX-escaped install command copied to clipboard.
  - Zip-Slip path traversal protection and cancellable streaming downloads.
- **Native Storefront README Renderer**: parses GFM + HTML5 (`comrak` + `scraper`) into native Slint blocks — headings, alerts (`[!NOTE]`, `[!TIP]`, `[!WARNING]`), copyable code blocks, checklists, tables, `<details>` accordions, progressive rendering for huge READMEs, and **inline images** (dark/light `<picture>` aware) with fullscreen Lightbox.
- **Built-in README Translation**: DeepL, Google Translate, LibreTranslate, OpenAI-compatible LLMs, Yandex, Microsoft — protects fenced code blocks and caches translations in SQLite.
- **GitHub Integration & Caching**: HTTP/2 + `gzip`, ETag (`304 Not Modified`), 15-minute SQLite WAL search cache, bounded RAM & auto-pruned disk image caches, GitHub OAuth Device Flow / PAT / `gh` CLI token import, starring, and one-click update checks.

![GitShelf App Detail & Inline README](docs/screenshots/detail.png)

![GitShelf Settings](docs/screenshots/settings.png)

## Installation

### From Source (Linux)

Make sure you have Rust (`edition = 2024`, Rust 1.85+) and standard Linux GUI libraries (`wayland`, `libxkbcommon`, `mesa`/`opengl`, `fontconfig`).

```bash
git clone https://github.com/astro1961/gitshelf.git
cd gitshelf
./scripts/install-local.sh
```

This builds the release binary and installs:
- `~/.local/bin/gitshelf`
- `~/.local/share/applications/gitshelf.desktop`
- `~/.local/share/icons/hicolor/scalable/apps/gitshelf.svg`

For development, run `./scripts/install-local.sh --link` once. The launcher then uses the binary in this checkout after each successful `cargo build --release`. Close any running instance and reopen GitShelf from the menu. The installer backs up an existing regular binary before linking. Run the installer without `--link` to return to an independent copy before moving or cleaning the checkout.

### From GitHub Releases

Download `gitshelf-linux-x86_64.tar.gz` from the [Releases](https://github.com/astro1961/gitshelf/releases) page, extract it, and copy `gitshelf` to `~/.local/bin/`.

## Configuration & Data Paths

- Config (permissions `0600`): `~/.config/gitshelf/config.toml`
- SQLite cache & installed apps DB: `~/.local/share/gitshelf/gitshelf.db`
- Installed apps: `~/.local/share/gitshelf/apps/`
- CLI symlinks: `~/.local/bin/`
- Desktop entries: `~/.local/share/applications/gitshelf-*.desktop`
- Image cache (auto-pruned at 150 MB): `~/.cache/gitshelf/images/`

## Development & Tests

```bash
cargo test
```

Render headless UI screenshots without launching a window:

```bash
cargo run --features screenshots -- --screenshot out.png --view detail   # grid | list | detail | aur | settings
```

## Roadmap

See the full technical roadmap in [ROADMAP.md](ROADMAP.md). Key upcoming milestones:

- [ ] **Multi-Source App Providers (`v0.2`)**: pluggable `SourceProvider` architecture for **F-Droid / IzzyOnDroid**.
- [ ] **Modular Architecture & Expanded Tests (`v0.2`)**: split `main.rs` into dedicated `app/`, `catalog/`, `sources/`, `installer/`, and `ui/` modules.
- [ ] **Cross-Platform Desktop & Packaging (`v0.3`)**: native Windows & macOS builds, AUR `PKGBUILD`, and `.AppImage` releases.
- [x] Removed unused `comrak` features, made screenshots optional and shared HTTP connections across GitHub, images and translation.

## Inspiration & Credits

GitShelf was inspired by **[GitHub Store](https://github.com/rainxchzed/Github-Store)** and **[Komi-Store](https://github.com/komi-store/komi-store)** as the conceptual foundation for turning GitHub Releases into a clean, discoverable app storefront with smart platform-aware asset selection. GitShelf builds on those ideas as a lightweight, native **Rust + Slint** desktop client for Linux.

## License

[MIT](LICENSE)
