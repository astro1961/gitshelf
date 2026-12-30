<div align="center">
  <img src="docs/assets/cover.jpg" alt="GitShelf" width="840" />

  <h3>Native App Store for GitHub, GitLab, Codeberg, Flathub &amp; AUR</h3>

  <p>
    <a href="https://github.com/astro1961/gitshelf/releases"><img src="https://img.shields.io/github/v/release/astro1961/gitshelf?style=flat&logo=github&label=Release" alt="Release" /></a>
    <a href="https://github.com/astro1961/gitshelf/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/astro1961/gitshelf/ci.yml?branch=main&style=flat&logo=githubactions&logoColor=white&label=CI" alt="CI" /></a>
    <a href="https://slint.dev"><img src="https://img.shields.io/badge/Rust%20%2B%20Slint-Native%20GUI-f97316?style=flat&logo=rust&logoColor=white" alt="Built with Rust + Slint" /></a>
    <a href="#overview"><img src="https://img.shields.io/badge/Linux-Tested%20on%20Omarchy-3b82f6?style=flat&logo=linux&logoColor=white" alt="Linux — Tested on Omarchy" /></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-22c55e?style=flat&logo=opensourceinitiative&logoColor=white" alt="License: MIT" /></a>
    <a href="#support"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-Support-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" /></a>
  </p>

  <p>
    <strong>
      <a href="#overview">Overview</a> ·
      <a href="#features">Features</a> ·
      <a href="#screenshots">Screenshots</a> ·
      <a href="#installation">Installation</a> ·
      <a href="#sources">Sources</a> ·
      <a href="#localization">Localization</a> ·
      <a href="#development">Development</a> ·
      <a href="#roadmap">Roadmap</a> ·
      <a href="#support">Support</a>
    </strong>
  </p>

  <p>
    <strong>English</strong> ·
    <a href="docs/i18n/README.ru.md">Русский</a> ·
    <a href="docs/i18n/README.uk.md">Українська</a> ·
    <a href="docs/i18n/README.zh.md">中文</a>
  </p>
</div>

<a id="overview"></a>
## Overview

<img src="docs/assets/logo.png" alt="GitShelf logo" width="108" align="right" />

**GitShelf** is a native GitHub app store written in **Rust** (powered by **Slint** — zero Electron, zero WebView, single binary). It also supports **GitLab**, **Codeberg**, **Flathub**, and **AUR**.

It runs natively on **Linux** and is tested on Arch-based **[Omarchy](https://omarchy.org)**; **Windows** and **macOS** builds are available, but have not yet been tested in production. GitShelf renders rich descriptions directly from each repository's `README.md` and includes built-in translation providers to translate descriptions on the fly.

Inspired by **[komi-store](https://github.com/komi-store/komi-store)** and **[github-store](https://github.com/rainxchzed/Github-Store)**, the goal of this project is to improve the user experience of discovering and installing apps from GitHub and make open-source projects by independent developers more accessible to everyday users.

<br clear="right" />

![GitShelf Discovery Grid](docs/screenshots/grid.png)

<a id="features"></a>
## Why GitShelf?

- **Truly native desktop performance** — Compiled Rust + Slint UI (~15 MB binary, low RAM footprint, instant startup) with crisp 2px pixel-bordered styling, Catppuccin Mocha default theme, and live [Omarchy](https://omarchy.org) `colors.toml` theme hot-reload.
- **Five ecosystems, one storefront** — Switch seamlessly between **GitHub**, **Codeberg / Forgejo / Gitea** (including self-hosted), **GitLab** (including self-hosted), **Flathub**, and **AUR** from a single top bar.
- **Transactional Linux installer** — Installs `AppImage`, `.tar.gz`/`.tar.xz`/`.tar.zst`/`.zip` ELF archives, standalone binaries, and `.flatpakref` / `.flatpak` (`flatpak --user`) with size & SHA-256 verification (when digest metadata is provided), origin-scoped download auth, ZIP/TAR bomb & Zip-Slip limits, staging with full rollback (including icons, symlinks, and `.desktop` entries), `~/.local/bin` collision protection, and clean uninstalls.
- **Native Storefront README Renderer** — Parses GFM + HTML5 (`comrak` + `scraper`) into native Slint widgets: headings, GitHub callout alerts (`[!NOTE]`, `[!TIP]`, `[!WARNING]`), copyable code blocks, tables, `<details>` accordions, progressive rendering for huge READMEs, and dark/light `<picture>`-aware inline images with fullscreen Lightbox.
- **Built-in README translation** — Translate app descriptions and READMEs with DeepL, Google Translate, LibreTranslate, OpenAI-compatible LLMs, Yandex, or Microsoft while protecting fenced code blocks and caching results in SQLite.
- **Multi-language UI** — American English (`EN`) by default, plus Russian (`RU`), Ukrainian (`UA`), and Chinese (`ZH`), with `AUTO` system locale detection and instant live switching in Settings.

<a id="screenshots"></a>
## Screenshots

### App Detail, Release Picker & Native README
![GitShelf App Detail & Inline README](docs/screenshots/detail.png)

### Multi-Service Accounts, Auth & Settings
![GitShelf Settings](docs/screenshots/settings.png)

<a id="installation"></a>
## Installation

### Prebuilt Linux Binary (x86_64)

Download either `gitshelf-linux-x86_64.AppImage` or `gitshelf-linux-x86_64.tar.gz` from [GitHub Releases](https://github.com/astro1961/gitshelf/releases/latest):

```bash
# Option A: AppImage (portable, no extraction required)
chmod +x gitshelf-linux-x86_64.AppImage
./gitshelf-linux-x86_64.AppImage

# Option B: Tarball
tar -xzf gitshelf-linux-x86_64.tar.gz
install -Dm755 gitshelf/gitshelf ~/.local/bin/gitshelf
```

> [!NOTE]
> Linux (Arch-based **Omarchy**) is the primary tested platform. Windows and macOS CI/release builds are available, but have not yet been tested in production.

### Build from Source (Linux)

Requires Rust 1.96+ (for `Cargo.lock` / `edition = 2024`) and standard Linux GUI libraries (`wayland`, `libxkbcommon`, `mesa`/`opengl`, `fontconfig`).

```bash
git clone https://github.com/astro1961/gitshelf.git
cd gitshelf
./scripts/install-local.sh
```

This builds the release binary and installs:
- `~/.local/bin/gitshelf`
- `~/.local/share/applications/gitshelf.desktop`
- `~/.local/share/icons/hicolor/scalable/apps/gitshelf.svg`

For local development, run `./scripts/install-local.sh --link` once so the launcher symlinks directly to `target/release/gitshelf` after every `cargo build --release`.

<a id="sources"></a>
## Supported Sources

| Source | Discovery & Search | Auth & Starring | Installation |
|---|---|---|---|
| **GitHub** | Infinite scroll past the 1,000-result cap, categories, platforms, direct `owner/repo` lookup | `gh` CLI 1-click import, PAT, or OAuth Device Flow; starring & **My Stars** | Managed Linux binaries, AppImage, archives, Flatpak, or download any OS to `~/Downloads` |
| **GitLab** | Public search, nested namespaces, full HTTPS URLs, self-hosted `gitlab_host` | `glab` CLI 1-click import or PAT (`read_api`/`api`); starring & **My Stars** | Release links + same-server Generic Package Registry assets |
| **Codeberg / Forgejo / Gitea** | Public search with `Retry-After` / HTTP 429 cache fallback, direct lookup, custom `forge_host` | Access Token (`Settings → Applications`); starring & **My Stars** | Release attachments (source archives filtered out) |
| **Flathub** | Native Flathub search, monthly install counts, verified developer badges, AppStream screenshots | Public API | Direct `.flatpakref` via `flatpak --user` |
| **AUR** | Exact-match-first AUR RPC v5 search, votes, dependencies, maintainer & out-of-date flags | Public RPC | Checks local version via `pacman -Q` + `vercmp`; hands off build to `paru` / `yay` in your terminal |

### Source Notes

- **Smart Release Picker**: Shows supported OS chips (`LINUX`, `WINDOWS`, `MACOS`, `ANDROID`) in the app header and automatically selects the best asset for your architecture. Toggle `[ ] ALL PLATFORMS` to download builds for other operating systems straight into `~/Downloads` (using atomic non-overwriting filenames).
- **Source-only projects**: When a repository ships no prebuilt binaries, GitShelf automatically extracts the installation section and primary one-liner command from its README.
- **Background sync & New Releases**: Configure independent update-check and new-releases intervals (including `OFF`) in **Settings → Install & Sync**. Opening **New Releases** clears the unread badge and persists seen repositories in SQLite.
- **Wayland / Hyprland input** — Touchpad scrolling follows each frame and glides briefly after a quick swipe. Discrete wheel steps use Slint's standard scrolling. Clipboard support uses `wl-paste`/`wl-copy` with an `xclip`/`xsel` fallback. Keyboard shortcuts work across Latin and Cyrillic layouts.

<a id="localization"></a>
## Interface Localization

Switch languages immediately in **Settings → Interface & Cache** (`AUTO`, `EN`, `RU`, `UA`, `ZH`) without restarting.

- `AUTO` checks `GITSHELF_LANG`, `LC_ALL`, `LC_MESSAGES`, and `LANG`, falling back to American English (`EN`).
- Override for a single run with an environment variable:

```bash
GITSHELF_LANG=en gitshelf
```

## Configuration & Data Paths

| Purpose | Path |
|---|---|
| Config & tokens (`chmod 0600`) | `~/.config/gitshelf/config.toml` |
| SQLite cache & installed apps DB | `~/.local/share/gitshelf/gitshelf.db` |
| Managed installed apps | `~/.local/share/gitshelf/apps/` |
| CLI symlinks | `~/.local/bin/` |
| Desktop entries | `~/.local/share/applications/gitshelf-*.desktop` |
| Image cache (auto-pruned at 150 MB) | `~/.cache/gitshelf/images/` |

<a id="development"></a>
## Development & Tests

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo check --locked --all-targets --all-features
cargo test --locked --all-features
```

Render headless UI screenshots without launching a window (requires `--features screenshots`):

```bash
cargo run --features screenshots -- --screenshot out.png --view grid --lang en
# Views: grid | list | detail | aur | settings | settings-system
# Langs: en | ru | ua | zh
```

Live API smoke tests (opt-in, require network access):

```bash
cargo test --lib live_aur -- --ignored --nocapture
cargo test --lib live_flathub -- --ignored --nocapture
```

<a id="roadmap"></a>
## Roadmap

See [ROADMAP.md](ROADMAP.md) for the detailed plan. Upcoming milestones:

- [ ] **Packaging & Distribution**: AUR `PKGBUILD`, `.AppImage` releases, Flatpak manifest, and `aarch64` Linux builds.
- [ ] **Cross-Platform Desktop Testing**: Production verification and polish for Windows and macOS native builds.
- [ ] **Additional Sources**: F-Droid / IzzyOnDroid provider support.

## Inspiration & Credits

GitShelf was inspired by **[GitHub Store](https://github.com/rainxchzed/Github-Store)** and **[Komi-Store](https://github.com/komi-store/komi-store)** for the concept of turning Git releases into a clean, platform-aware app storefront, reimagined as a lightweight native **Rust + Slint** desktop application.

<a id="support"></a>
## Support

If you find GitShelf useful and want to support independent open-source development, you can buy me a coffee:

<p>
  <img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-USDT%20(TRC--20)%20%2F%20TRX-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" height="22" />
</p>

```text
TAexfhEYR5xDgCrf9R923BnUX5XRR3PN32
```

## License

[MIT](LICENSE)
