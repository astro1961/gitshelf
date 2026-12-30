# Contributing to GitShelf

Thank you for your interest in contributing to **GitShelf**! Bug reports, platform feedback (especially on Linux distros beyond Arch/Omarchy, as well as Windows and macOS builds), translations, and pull requests are all welcome.

## Reporting Bugs

Before opening a new issue, please check existing issues to avoid duplicates. When filing a bug report, include:

- **OS & environment**: Linux distro / desktop environment (Wayland or X11), or Windows / macOS version.
- **GitShelf version**: output of `gitshelf --version` (or commit hash if built from source).
- **Source involved**: GitHub, GitLab, Codeberg/Forgejo, Flathub, or AUR (and an example repo/package if applicable).
- **Steps to reproduce** and **expected vs. actual behavior**.
- **Logs / screenshots**: run with `RUST_LOG=debug gitshelf` if helpful — please strip any personal access tokens or private URLs before posting.

## Suggesting Features

Open an issue describing:

- The problem you want to solve or workflow you want to improve.
- Why it fits GitShelf's goal of keeping open-source app discovery fast, native, and accessible.

For larger changes, please open an issue to discuss the approach before investing time in a big PR.

## Development Setup

Requires **Rust 1.96+** (`edition = 2024`). On Linux, standard GUI build libraries are needed (`pkg-config`, `wayland`, `libxkbcommon`, `mesa`/`opengl`, `fontconfig`).

```bash
git clone https://github.com/astro1961/gitshelf.git
cd gitshelf
cargo run
```

To install a symlinked dev launcher (`~/.local/bin/gitshelf` → `target/release/gitshelf`):

```bash
./scripts/install-local.sh --link
```

## Pull Request Checklist

Before submitting a PR, please run the same checks as CI:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo check --locked --all-targets --all-features
cargo test --locked --all-features
```

Guidelines:

- Keep PRs focused — one logical change per PR / commit where possible.
- Add or update unit tests for new behavior or bug fixes.
- Update relevant documentation (`README.md`, `DESIGN.md`, `ARCHITECTURE.md`) when changing user-facing behavior or module structure.
- Never commit secrets, tokens, or personal config files.

## Translations & Documentation

UI strings live in `src/i18n.rs` and `ui/i18n.slint`. Localized README files live in `docs/i18n/` (`README.ru.md`, `README.uk.md`, `README.zh.md`). Improvements and new locales are very welcome!

## License

By contributing to GitShelf, you agree that your contributions will be licensed under the [MIT License](LICENSE).
