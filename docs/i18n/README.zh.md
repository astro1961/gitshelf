<div align="center">
  <img src="../assets/cover.jpg" alt="GitShelf" width="840" />

  <h3>面向 GitHub、GitLab、Codeberg、Flathub 与 AUR 的原生应用商店</h3>

  <p>
    <a href="https://github.com/astro1961/gitshelf/releases"><img src="https://img.shields.io/github/v/release/astro1961/gitshelf?style=flat&logo=github&label=Release" alt="Release" /></a>
    <a href="https://github.com/astro1961/gitshelf/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/astro1961/gitshelf/ci.yml?branch=main&style=flat&logo=githubactions&logoColor=white&label=CI" alt="CI" /></a>
    <a href="https://slint.dev"><img src="https://img.shields.io/badge/Rust%20%2B%20Slint-Native%20GUI-f97316?style=flat&logo=rust&logoColor=white" alt="基于 Rust + Slint 构建" /></a>
    <a href="#overview"><img src="https://img.shields.io/badge/Linux-Tested%20on%20Omarchy-3b82f6?style=flat&logo=linux&logoColor=white" alt="Linux — 已在 Omarchy 上测试" /></a>
    <a href="../../LICENSE"><img src="https://img.shields.io/badge/License-MIT-22c55e?style=flat&logo=opensourceinitiative&logoColor=white" alt="许可证: MIT" /></a>
    <a href="#support"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-Support-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" /></a>
  </p>

  <p>
    <strong>
      <a href="#overview">概述</a> ·
      <a href="#features">核心特性</a> ·
      <a href="#screenshots">界面截图</a> ·
      <a href="#installation">安装方式</a> ·
      <a href="#sources">支持来源</a> ·
      <a href="#localization">界面语言</a> ·
      <a href="#development">开发与测试</a> ·
      <a href="#roadmap">路线图</a> ·
      <a href="#support">赞助支持</a>
    </strong>
  </p>

  <p>
    <a href="../../README.md">English</a> ·
    <a href="README.ru.md">Русский</a> ·
    <a href="README.uk.md">Українська</a> ·
    <strong>中文</strong>
  </p>
</div>

<a id="overview"></a>
## 概述

<img src="../assets/logo.png" alt="GitShelf 图标" width="108" align="right" />

**GitShelf** 是一款使用 **Rust**（搭配 **Slint** 原生界面，无 Electron、无 WebView、单一可执行文件）编写的原生 GitHub 应用商店，同时支持 **GitLab**、**Codeberg**、**Flathub** 与 **AUR**。

应用原生运行于 **Linux**，已在基于 Arch 的 **[Omarchy](https://omarchy.org)** 上完成测试；已提供 **Windows** 和 **macOS** 构建，但尚未在生产环境中进行测试。内置原生 `README.md` 渲染器，并集成多款翻译平台以实时翻译应用介绍。

本项目以 **[komi-store](https://github.com/komi-store/komi-store)** 和 **[github-store](https://github.com/rainxchzed/Github-Store)** 为灵感与参考，旨在改善用户从 GitHub 发现和安装应用的体验，让独立开发者的开源项目更易于被大众用户获取和使用。

<br clear="right" />

![GitShelf 发现网格](../screenshots/grid.png)

<a id="features"></a>
## 为什么选择 GitShelf？

- **真正的原生桌面性能** — 编译型 Rust + Slint 界面（约 15 MB 二进制文件、低内存占用、瞬时启动），采用利落的 2px 像素边框风格，默认 Catppuccin Mocha 主题，并支持 [Omarchy](https://omarchy.org) `colors.toml` 主题实时热重载。
- **五大生态，一站聚合** — 在顶部栏即可无缝切换 **GitHub**、**Codeberg / Forgejo / Gitea**（支持自托管）、**GitLab**（支持自托管）、**Flathub** 与 **AUR**。
- **事务级 Linux 安装器** — 支持安装 `AppImage`、`.tar.gz`/`.tar.xz`/`.tar.zst`/`.zip` ELF 压缩包、独立二进制文件及 `.flatpakref`/`.flatpak`（`flatpak --user`），具备大小与 SHA-256 校验（在提供摘要时）、按源域隔离的下载认证、ZIP/TAR 炸弹与 Zip-Slip 防护、带完整回滚的暂存安装（包含图标、符号链接与 `.desktop` 项）、`~/.local/bin` 冲突保护以及干净卸载。
- **原生应用商店 README 渲染器** — 将 GFM + HTML5（`comrak` + `scraper`）解析为原生 Slint 组件：标题、GitHub 提示框（`[!NOTE]`、`[!TIP]`、`[!WARNING]`）、可一键复制的代码块、表格、`<details>` 折叠块、超长 README 分块渐进渲染，以及适配明暗主题 `<picture>` 的内联图片与全屏 Lightbox 预览。
- **内置 README 翻译** — 支持通过 DeepL、Google Translate、LibreTranslate、OpenAI 兼容 LLM、Yandex 或 Microsoft 翻译应用说明与 README，自动保护代码块并将翻译结果缓存在 SQLite 中。
- **多语言界面** — 默认美式英语（`EN`），同时支持俄语（`RU`）、乌克兰语（`UA`）和中文（`ZH`），支持 `AUTO` 自动识别系统语言并在设置中即时切换。

<a id="screenshots"></a>
## 界面截图

### 应用详情、版本选择与原生 README
![应用详情与内联 README](../screenshots/detail.png)

### 多平台账号、认证与设置
![GitShelf 设置](../screenshots/settings.png)

<a id="installation"></a>
## 安装方式

### 预编译 Linux 二进制包（x86_64）

从 [GitHub Releases](https://github.com/astro1961/gitshelf/releases/latest) 下载 `gitshelf-linux-x86_64.AppImage` 或 `gitshelf-linux-x86_64.tar.gz`：

```bash
# 方式 A：AppImage（便携运行，无需解压）
chmod +x gitshelf-linux-x86_64.AppImage
./gitshelf-linux-x86_64.AppImage

# 方式 B：Tarball 压缩包
tar -xzf gitshelf-linux-x86_64.tar.gz
install -Dm755 gitshelf/gitshelf ~/.local/bin/gitshelf
```

> [!NOTE]
> Linux（基于 Arch 的 **Omarchy**）是主要测试平台。Windows 和 macOS 的 CI / 发布构建已提供，但尚未在生产环境中测试。

### 从源码构建（Linux）

需要 Rust 1.96+（`Cargo.lock` / `edition = 2024`）以及标准 Linux GUI 依赖库（`wayland`、`libxkbcommon`、`mesa`/`opengl`、`fontconfig`）。

```bash
git clone https://github.com/astro1961/gitshelf.git
cd gitshelf
./scripts/install-local.sh
```

脚本会编译发布版本并安装以下文件：
- `~/.local/bin/gitshelf`
- `~/.local/share/applications/gitshelf.desktop`
- `~/.local/share/icons/hicolor/scalable/apps/gitshelf.svg`

本地开发时可运行一次 `./scripts/install-local.sh --link`，使启动器直接软链接到 `target/release/gitshelf`，之后每次执行 `cargo build --release` 即可生效。

<a id="sources"></a>
## 支持来源

| 来源 | 发现与搜索 | 认证与星标 | 安装方式 |
|---|---|---|---|
| **GitHub** | 突破 1,000 条限制的无限滚动、分类、平台筛选、直接输入 `owner/repo` 跳转 | `gh` CLI 一键导入、PAT 或 OAuth Device Flow；支持加星与**我的星标** | 托管式 Linux 二进制、AppImage、压缩包、Flatpak，或下载任意系统包至 `~/Downloads` |
| **GitLab** | 公开搜索、嵌套命名空间、完整 HTTPS URL、自托管 `gitlab_host` | `glab` CLI 一键导入或 PAT（`read_api`/`api`）；支持加星与**我的星标** | Release 链接 + 同服务器 Generic Package Registry 资源 |
| **Codeberg / Forgejo / Gitea** | 公开搜索（支持 `Retry-After` / HTTP 429 缓存回退）、直接查找、自定义 `forge_host` | Access Token（`Settings → Applications`）；支持加星与**我的星标** | Release 附件（自动过滤源码压缩包） |
| **Flathub** | 原生 Flathub 搜索、月安装量、开发者认证徽章、AppStream 截图 | 公开 API | 通过 `flatpak --user` 直接安装 `.flatpakref` |
| **AUR** | 精确匹配优先的 AUR RPC v5 搜索、票数、依赖、维护者及过时标记 | 公开 RPC | 通过 `pacman -Q` + `vercmp` 检测本地版本；交由终端中的 `paru` / `yay` 构建安装 |

### 使用说明

- **智能版本选择器**：在应用标题栏显示支持的系统标签（`LINUX`、`WINDOWS`、`MACOS`、`ANDROID`），并自动匹配当前架构的最佳构建包。勾选 `[ ] ALL PLATFORMS` 可将其他平台的构建包直接下载到 `~/Downloads`（原子写入，不覆盖同名文件）。
- **仅提供源码的项目**：若仓库没有预编译二进制文件，GitShelf 会自动从 README 中提取安装章节与主要单行安装命令。
- **后台同步与新版本动态**：可在 **设置 → 安装与同步** 中分别配置更新检查与新版本轮询间隔（支持 `OFF`）。打开**新版本**页面会清除未读角标，并在 SQLite 中记录已阅仓库。
- **Wayland / Hyprland 输入体验** — 触控板逐帧平滑滚动并带轻度惯性；滚轮使用 Slint 标准步进滚动。剪贴板使用 `wl-paste`/`wl-copy`，并回退到 `xclip`/`xsel`。快捷键同时兼容拉丁和西里尔键盘布局。

<a id="localization"></a>
## 界面语言

在 **设置 → 界面与缓存** 中即可即时切换语言（`AUTO`、`EN`、`RU`、`UA`、`ZH`），无需重启。

- `AUTO` 会依次检测 `GITSHELF_LANG`、`LC_ALL`、`LC_MESSAGES` 和 `LANG`，默认回退至美式英语（`EN`）。
- 也可通过环境变量单次指定语言：

```bash
GITSHELF_LANG=zh gitshelf
```

## 配置与数据路径

| 用途 | 路径 |
|---|---|
| 配置文件与令牌（`chmod 0600`） | `~/.config/gitshelf/config.toml` |
| SQLite 缓存与已安装应用数据库 | `~/.local/share/gitshelf/gitshelf.db` |
| 托管安装的应用目录 | `~/.local/share/gitshelf/apps/` |
| CLI 符号链接 | `~/.local/bin/` |
| 桌面启动项 | `~/.local/share/applications/gitshelf-*.desktop` |
| 图片缓存（达到 150 MB 自动清理） | `~/.cache/gitshelf/images/` |

<a id="development"></a>
## 开发与测试

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo check --locked --all-targets --all-features
cargo test --locked --all-features
```

无窗口离线渲染 UI 截图（需要 `--features screenshots`）：

```bash
cargo run --features screenshots -- --screenshot out.png --view grid --lang zh
# 视图: grid | list | detail | aur | settings | settings-system
# 语言: en | ru | ua | zh
```

在线 API 冒烟测试（可选，需联网）：

```bash
cargo test --lib live_aur -- --ignored --nocapture
cargo test --lib live_flathub -- --ignored --nocapture
```

<a id="roadmap"></a>
## 路线图

详细计划请查看 [ROADMAP.md](../../ROADMAP.md)。近期目标：

- [ ] **打包与分发**：AUR `PKGBUILD`、`.AppImage` 发布包、Flatpak 清单与 Linux `aarch64` 构建。
- [ ] **跨平台桌面测试**：Windows 与 macOS 原生构建的生产环境验证与打磨。
- [ ] **更多来源**：支持 F-Droid / IzzyOnDroid。

## 灵感与致谢

GitShelf 受到 **[GitHub Store](https://github.com/rainxchzed/Github-Store)** 和 **[Komi-Store](https://github.com/komi-store/komi-store)** 的启发，借鉴了将 Git Release 转化为清晰、跨平台感知应用商店的理念，并以轻量的 **Rust + Slint** 原生桌面应用重新打造。

<a id="support"></a>
## 赞助支持

如果 GitShelf 对你有所帮助，欢迎请作者喝杯咖啡，支持独立开源项目持续开发：

<p>
  <img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-USDT%20(TRC--20)%20%2F%20TRX-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" height="22" />
</p>

```text
TAexfhEYR5xDgCrf9R923BnUX5XRR3PN32
```

## 许可证

[MIT](../../LICENSE)
