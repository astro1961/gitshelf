<div align="center">
  <img src="../assets/cover.jpg" alt="GitShelf" width="840" />

  <h3>Нативный магазин приложений для GitHub, GitLab, Codeberg, Flathub и AUR</h3>

  <p>
    <a href="https://github.com/astro1961/gitshelf/releases"><img src="https://img.shields.io/github/v/release/astro1961/gitshelf?style=flat&logo=github&label=Release" alt="Release" /></a>
    <a href="https://github.com/astro1961/gitshelf/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/astro1961/gitshelf/ci.yml?branch=main&style=flat&logo=githubactions&logoColor=white&label=CI" alt="CI" /></a>
    <a href="https://slint.dev"><img src="https://img.shields.io/badge/Rust%20%2B%20Slint-Native%20GUI-f97316?style=flat&logo=rust&logoColor=white" alt="Собрано на Rust + Slint" /></a>
    <a href="#overview"><img src="https://img.shields.io/badge/Linux-Tested%20on%20Omarchy-3b82f6?style=flat&logo=linux&logoColor=white" alt="Linux — протестировано на Omarchy" /></a>
    <a href="../../LICENSE"><img src="https://img.shields.io/badge/License-MIT-22c55e?style=flat&logo=opensourceinitiative&logoColor=white" alt="Лицензия: MIT" /></a>
    <a href="#support"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-Support-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" /></a>
  </p>

  <p>
    <strong>
      <a href="#overview">Обзор</a> ·
      <a href="#features">Возможности</a> ·
      <a href="#screenshots">Скриншоты</a> ·
      <a href="#installation">Установка</a> ·
      <a href="#sources">Источники</a> ·
      <a href="#localization">Локализация</a> ·
      <a href="#development">Разработка</a> ·
      <a href="#roadmap">Дорожная карта</a> ·
      <a href="#support">Поддержка</a>
    </strong>
  </p>

  <p>
    <a href="../../README.md">English</a> ·
    <strong>Русский</strong> ·
    <a href="README.uk.md">Українська</a> ·
    <a href="README.zh.md">中文</a>
  </p>
</div>

<a id="overview"></a>
## Обзор

<img src="../assets/logo.png" alt="Логотип GitShelf" width="108" align="right" />

**GitShelf** — нативный магазин приложений из GitHub на **Rust** (с интерфейсом на **Slint** — без Electron, без WebView, один бинарный файл). Поддерживает **GitLab**, **Codeberg**, **Flathub** и **AUR**.

Работает нативно на **Linux**, протестировано на дистрибутиве **[Omarchy](https://omarchy.org)** на базе Arch Linux; сборки для **Windows** и **macOS** доступны, но не тестировались на продакшене. Реализовано нативное отображение описаний из `README.md` и встроены платформы для перевода описаний на лету.

За основу были взяты **[komi-store](https://github.com/komi-store/komi-store)** и **[github-store](https://github.com/rainxchzed/Github-Store)**. Целью проекта стало улучшение пользовательского опыта при работе с приложениями из GitHub и стремление сделать open-source проекты независимых разработчиков доступнее для массового пользователя.

<br clear="right" />

![Каталог GitShelf](../screenshots/grid.png)

<a id="features"></a>
## Почему GitShelf?

- **По-настоящему нативная производительность** — скомпилированный интерфейс Rust + Slint (~15 МБ, минимальное потребление ОЗУ, мгновенный запуск), чёткие 2px пиксельные рамки, тема Catppuccin Mocha по умолчанию и горячая перезагрузка темы [Omarchy](https://omarchy.org) из `colors.toml`.
- **Пять экосистем в одном окне** — мгновенное переключение между **GitHub**, **Codeberg / Forgejo / Gitea** (включая self-hosted), **GitLab** (включая self-hosted), **Flathub** и **AUR** в одной верхней панели.
- **Транзакционный установщик для Linux** — устанавливает `AppImage`, архивы `.tar.gz`/`.tar.xz`/`.tar.zst`/`.zip` с ELF-бинарниками, отдельные бинарные файлы и `.flatpakref`/`.flatpak` (`flatpak --user`) с проверкой размера и SHA-256 (при наличии дайджеста), защитой от ZIP/TAR-бомб и Zip-Slip, безопасным staging и полным откатом (включая иконки, симлинки и `.desktop`-файлы), защитой от коллизий в `~/.local/bin` и чистым удалением.
- **Нативный рендерер README** — парсит GFM + HTML5 (`comrak` + `scraper`) в нативные виджеты Slint: заголовки, блоки GitHub-уведомлений (`[!NOTE]`, `[!TIP]`, `[!WARNING]`), копируемые блоки кода, таблицы, сворачиваемые `<details>`, порционный рендеринг для огромных README и встроенные картинки с поддержкой тёмной/светлой темы `<picture>` и полноэкранного Lightbox.
- **Встроенный перевод README** — переводите описания и README через DeepL, Google Translate, LibreTranslate, OpenAI-совместимые LLM, Яндекс или Microsoft с защитой блоков кода и кэшированием переводов в SQLite.
- **Мультиязычный интерфейс** — английский (`EN`) по умолчанию, а также русский (`RU`), украинский (`UA`) и китайский (`ZH`), с автоопределением системной локали (`AUTO`) и мгновенным переключением в настройках.

<a id="screenshots"></a>
## Скриншоты

### Карточка приложения, выбор релиза и нативный README
![Карточка приложения и встроенный README](../screenshots/detail.png)

### Аккаунты нескольких сервисов, авторизация и настройки
![Настройки GitShelf](../screenshots/settings.png)

<a id="installation"></a>
## Установка

### Готовый бинарник для Linux (x86_64)

Скачайте `gitshelf-linux-x86_64.AppImage` или `gitshelf-linux-x86_64.tar.gz` со страницы [GitHub Releases](https://github.com/astro1961/gitshelf/releases/latest):

```bash
# Вариант A: AppImage (портативный, не требует распаковки)
chmod +x gitshelf-linux-x86_64.AppImage
./gitshelf-linux-x86_64.AppImage

# Вариант B: Tarball
tar -xzf gitshelf-linux-x86_64.tar.gz
install -Dm755 gitshelf/gitshelf ~/.local/bin/gitshelf
```

> [!NOTE]
> Основная протестированная платформа — Linux (**Omarchy** на базе Arch). Сборки для Windows и macOS собираются в CI/релизах, но не тестировались на продакшене.

### Сборка из исходников (Linux)

Требуется Rust 1.96+ (`Cargo.lock` / `edition = 2024`) и стандартные GUI-библиотеки Linux (`wayland`, `libxkbcommon`, `mesa`/`opengl`, `fontconfig`).

```bash
git clone https://github.com/astro1961/gitshelf.git
cd gitshelf
./scripts/install-local.sh
```

Скрипт собирает release-бинарник и устанавливает:
- `~/.local/bin/gitshelf`
- `~/.local/share/applications/gitshelf.desktop`
- `~/.local/share/icons/hicolor/scalable/apps/gitshelf.svg`

Для локальной разработки выполните один раз `./scripts/install-local.sh --link`, чтобы ярлык ссылался напрямую на `target/release/gitshelf` после каждой сборки `cargo build --release`.

<a id="sources"></a>
## Поддерживаемые источники

| Источник | Поиск и каталог | Авторизация и звёзды | Установка |
|---|---|---|---|
| **GitHub** | Бесконечный скролл сверх лимита 1 000 результатов, категории, платформы, прямой переход `owner/repo` | Импорт из `gh` CLI в 1 клик, PAT или OAuth Device Flow; звёзды и **Мои звёзды** | Управляемые Linux-бинарники, AppImage, архивы, Flatpak или скачивание для любой ОС в `~/Downloads` |
| **GitLab** | Публичный поиск, вложенные пространства имён, полные HTTPS URL, self-hosted `gitlab_host` | Импорт из `glab` CLI в 1 клик или PAT (`read_api`/`api`); звёзды и **Мои звёзды** | Ссылки релизов + пакеты из Generic Package Registry на том же сервере |
| **Codeberg / Forgejo / Gitea** | Публичный поиск с обработкой `Retry-After` / HTTP 429 кэш-фолбэком, прямой переход, свой `forge_host` | Access Token (`Settings → Applications`); звёзды и **Мои звёзды** | Вложения релизов (исходные архивы отфильтровываются) |
| **Flathub** | Нативный поиск по Flathub, статистика установок, бейджи верифицированных разработчиков, скриншоты AppStream | Публичный API | Прямая установка `.flatpakref` через `flatpak --user` |
| **AUR** | Поиск AUR RPC v5 с приоритетом точного совпадения, голоса, зависимости, мейнтейнер и флаг устаревания | Публичный RPC | Проверка локальной версии через `pacman -Q` + `vercmp`; запуск сборки в `paru` / `yay` в вашем терминале |

### Особенности работы с источниками

- **Умный выбор релиза**: отображает чипы поддерживаемых ОС (`LINUX`, `WINDOWS`, `MACOS`, `ANDROID`) в шапке карточки и автоматически выбирает подходящий файл под вашу архитектуру. Переключите `[ ] ALL PLATFORMS`, чтобы скачать сборки для других ОС в `~/Downloads` (с атомарным сохранением без перезаписи).
- **Проекты только с исходным кодом**: если у репозитория нет готовых бинарников, GitShelf автоматически извлекает раздел установки и основную однострочную команду из README.
- **Фоновая синхронизация и новые релизы**: независимые интервалы проверки обновлений и новых релизов (включая `OFF`) в **Настройки → Установка и синхронизация**. Открытие вкладки **Новые релизы** сбрасывает счётчик непрочитанного и сохраняет просмотренные репозитории в SQLite.
- **Ввод в Wayland / Hyprland** — плавный покадровый скролл тачпада с короткой инерцией, дискретное колесо мыши использует стандартный скролл Slint. Буфер обмена работает через `wl-paste`/`wl-copy` с фолбэком на `xclip`/`xsel`. Горячие клавиши работают в латинской и кириллической раскладках.

<a id="localization"></a>
## Локализация интерфейса

Переключайте язык мгновенно без перезапуска в **Настройки → Интерфейс и кэш** (`AUTO`, `EN`, `RU`, `UA`, `ZH`).

- Режим `AUTO` проверяет `GITSHELF_LANG`, `LC_ALL`, `LC_MESSAGES` и `LANG`, по умолчанию используя английский (`EN`).
- Разовое переопределение через переменную окружения:

```bash
GITSHELF_LANG=ru gitshelf
```

## Конфигурация и пути хранения

| Назначение | Путь |
|---|---|
| Конфиг и токены (`chmod 0600`) | `~/.config/gitshelf/config.toml` |
| Кэш SQLite и база установленных приложений | `~/.local/share/gitshelf/gitshelf.db` |
| Управляемые установленные приложения | `~/.local/share/gitshelf/apps/` |
| CLI-симлинки | `~/.local/bin/` |
| Ярлыки рабочего стола | `~/.local/share/applications/gitshelf-*.desktop` |
| Кэш изображений (автоочистка при 150 МБ) | `~/.cache/gitshelf/images/` |

<a id="development"></a>
## Разработка и тесты

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo check --locked --all-targets --all-features
cargo test --locked --all-features
```

Рендеринг headless-скриншотов UI без запуска окна (требует `--features screenshots`):

```bash
cargo run --features screenshots -- --screenshot out.png --view grid --lang ru
# Виды: grid | list | detail | aur | settings | settings-system
# Языки: en | ru | ua | zh
```

Smoke-тесты реальных API (opt-in, требуют доступа в сеть):

```bash
cargo test --lib live_aur -- --ignored --nocapture
cargo test --lib live_flathub -- --ignored --nocapture
```

<a id="roadmap"></a>
## Дорожная карта

Подробный план смотрите в [ROADMAP.md](../../ROADMAP.md). Ближайшие цели:

- [ ] **Пакеты и дистрибуция**: AUR `PKGBUILD`, релизы `.AppImage`, манифест Flatpak и сборки Linux `aarch64`.
- [ ] **Тестирование кроссплатформенных сборок**: проверка на продакшене и полировка нативных сборок для Windows и macOS.
- [ ] **Дополнительные источники**: поддержка F-Droid / IzzyOnDroid.

## Вдохновение и благодарности

GitShelf вдохновлён проектами **[GitHub Store](https://github.com/rainxchzed/Github-Store)** и **[Komi-Store](https://github.com/komi-store/komi-store)** — идеей превратить Git-релизы в удобный магазин приложений с учётом платформы, переосмысленной в виде лёгкого нативного десктопного приложения на **Rust + Slint**.

<a id="support"></a>
## Поддержка проекта

Если GitShelf оказался полезным и вы хотите поддержать независимую open-source разработку, вы можете угостить автора кофе:

<p>
  <img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-USDT%20(TRC--20)%20%2F%20TRX-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" height="22" />
</p>

```text
TAexfhEYR5xDgCrf9R923BnUX5XRR3PN32
```

## Лицензия

[MIT](../../LICENSE)
