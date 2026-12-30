<div align="center">
  <img src="../assets/cover.jpg" alt="GitShelf" width="840" />

  <h3>Нативний магазин застосунків для GitHub, GitLab, Codeberg, Flathub та AUR</h3>

  <p>
    <a href="https://github.com/astro1961/gitshelf/releases"><img src="https://img.shields.io/github/v/release/astro1961/gitshelf?style=flat&logo=github&label=Release" alt="Release" /></a>
    <a href="https://github.com/astro1961/gitshelf/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/astro1961/gitshelf/ci.yml?branch=main&style=flat&logo=githubactions&logoColor=white&label=CI" alt="CI" /></a>
    <a href="https://slint.dev"><img src="https://img.shields.io/badge/Rust%20%2B%20Slint-Native%20GUI-f97316?style=flat&logo=rust&logoColor=white" alt="Створено на Rust + Slint" /></a>
    <a href="#overview"><img src="https://img.shields.io/badge/Linux-Tested%20on%20Omarchy-3b82f6?style=flat&logo=linux&logoColor=white" alt="Linux — протестовано на Omarchy" /></a>
    <a href="../../LICENSE"><img src="https://img.shields.io/badge/License-MIT-22c55e?style=flat&logo=opensourceinitiative&logoColor=white" alt="Ліцензія: MIT" /></a>
    <a href="#support"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-Support-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" /></a>
  </p>

  <p>
    <strong>
      <a href="#overview">Огляд</a> ·
      <a href="#features">Можливості</a> ·
      <a href="#screenshots">Скріншоти</a> ·
      <a href="#installation">Встановлення</a> ·
      <a href="#sources">Джерела</a> ·
      <a href="#localization">Локалізація</a> ·
      <a href="#development">Розробка</a> ·
      <a href="#roadmap">Дорожня карта</a> ·
      <a href="#support">Підтримка</a>
    </strong>
  </p>

  <p>
    <a href="../../README.md">English</a> ·
    <a href="README.ru.md">Русский</a> ·
    <strong>Українська</strong> ·
    <a href="README.zh.md">中文</a>
  </p>
</div>

<a id="overview"></a>
## Огляд

<img src="../assets/logo.png" alt="Логотип GitShelf" width="108" align="right" />

**GitShelf** — нативний магазин застосунків із GitHub на **Rust** (з інтерфейсом на **Slint** — без Electron, без WebView, один бінарний файл). Підтримує **GitLab**, **Codeberg**, **Flathub** та **AUR**.

Працює нативно на **Linux**, протестовано на дистрибутиві **[Omarchy](https://omarchy.org)** на базі Arch Linux; збірки для **Windows** та **macOS** доступні, але ще не тестувалися на продакшені. Реалізовано нативне відображення описів із `README.md` та вбудовано платформи для перекладу описів на льоту.

За основу взято **[komi-store](https://github.com/komi-store/komi-store)** та **[github-store](https://github.com/rainxchzed/Github-Store)**. Метою проєкту є покращення користувацького досвіду роботи із застосунками з GitHub і прагнення зробити open-source проєкти незалежних розробників доступнішими для широкої аудиторії.

<br clear="right" />

![Каталог GitShelf](../screenshots/grid.png)

<a id="features"></a>
## Чому GitShelf?

- **Справжня нативна продуктивність** — скомпільований інтерфейс Rust + Slint (~15 МБ, низьке споживання ОЗП, миттєвий запуск), чіткі 2px піксельні рамки, тема Catppuccin Mocha за замовчуванням і гаряче перезавантаження теми [Omarchy](https://omarchy.org) із `colors.toml`.
- **П'ять екосистем в одному вікні** — миттєве перемикання між **GitHub**, **Codeberg / Forgejo / Gitea** (включно з self-hosted), **GitLab** (включно з self-hosted), **Flathub** та **AUR** в одній верхній панелі.
- **Транзакційний встановлювач для Linux** — встановлює `AppImage`, архіви `.tar.gz`/`.tar.xz`/`.tar.zst`/`.zip` із ELF-бінарниками, окремі виконувані файли та `.flatpakref`/`.flatpak` (`flatpak --user`) із перевіркою розміру та SHA-256 (за наявності дайджесту), захистом від ZIP/TAR-бомб і Zip-Slip, безпечним staging із повним відкатом (включно з іконками, симлінками та `.desktop`-файлами), захистом від колізій у `~/.local/bin` і чистим видаленням.
- **Нативний рендерер README** — парсить GFM + HTML5 (`comrak` + `scraper`) у нативні віджети Slint: заголовки, блоки сповіщень GitHub (`[!NOTE]`, `[!TIP]`, `[!WARNING]`), блоки коду з копіюванням, таблиці, згортані `<details>`, порційний рендеринг для великих README та вбудовані зображення з підтримкою темної/світлої теми `<picture>` і повноекранного Lightbox.
- **Вбудований переклад README** — перекладайте описи та README через DeepL, Google Translate, LibreTranslate, OpenAI-сумісні LLM, Яндекс або Microsoft із захистом блоків коду та кешуванням перекладів у SQLite.
- **Багатомовний інтерфейс** — англійська (`EN`) за замовчуванням, а також російська (`RU`), українська (`UA`) та китайська (`ZH`), з автовизначенням системної локалі (`AUTO`) і миттєвим перемиканням у налаштуваннях.

<a id="screenshots"></a>
## Скріншоти

### Картка застосунку, вибір релізу та нативний README
![Картка застосунку та вбудований README](../screenshots/detail.png)

### Акаунти кількох сервісів, авторизація та налаштування
![Налаштування GitShelf](../screenshots/settings.png)

<a id="installation"></a>
## Встановлення

### Готовий бінарник для Linux (x86_64)

Завантажте `gitshelf-linux-x86_64.AppImage` або `gitshelf-linux-x86_64.tar.gz` зі сторінки [GitHub Releases](https://github.com/astro1961/gitshelf/releases/latest):

```bash
# Варіант A: AppImage (портативний, не потребує розпакування)
chmod +x gitshelf-linux-x86_64.AppImage
./gitshelf-linux-x86_64.AppImage

# Варіант B: Tarball
tar -xzf gitshelf-linux-x86_64.tar.gz
install -Dm755 gitshelf/gitshelf ~/.local/bin/gitshelf
```

> [!NOTE]
> Основна протестована платформа — Linux (**Omarchy** на базі Arch). Збірки для Windows та macOS формуються у CI/релізах, але ще не тестувалися на продакшені.

### Збірка з вихідного коду (Linux)

Потрібен Rust 1.96+ (`Cargo.lock` / `edition = 2024`) і стандартні GUI-бібліотеки Linux (`wayland`, `libxkbcommon`, `mesa`/`opengl`, `fontconfig`).

```bash
git clone https://github.com/astro1961/gitshelf.git
cd gitshelf
./scripts/install-local.sh
```

Скрипт збирає release-бінарник і встановлює:
- `~/.local/bin/gitshelf`
- `~/.local/share/applications/gitshelf.desktop`
- `~/.local/share/icons/hicolor/scalable/apps/gitshelf.svg`

Для локальної розробки виконайте один раз `./scripts/install-local.sh --link`, щоб ярлик посилався напряму на `target/release/gitshelf` після кожної збірки `cargo build --release`.

<a id="sources"></a>
## Підтримувані джерела

| Джерело | Пошук і каталог | Авторизація та зірки | Встановлення |
|---|---|---|---|
| **GitHub** | Нескінченне прокручування понад ліміт 1 000 результатів, категорії, платформи, прямий перехід `owner/repo` | Імпорт із `gh` CLI в 1 клік, PAT або OAuth Device Flow; зірки та **Мої зірки** | Керовані Linux-бінарники, AppImage, архіви, Flatpak або завантаження для будь-якої ОС у `~/Downloads` |
| **GitLab** | Публічний пошук, вкладені простори імен, повні HTTPS URL, self-hosted `gitlab_host` | Імпорт із `glab` CLI в 1 клік або PAT (`read_api`/`api`); зірки та **Мої зірки** | Посилання релізів + пакети з Generic Package Registry на тому самому сервері |
| **Codeberg / Forgejo / Gitea** | Публічний пошук з обробкою `Retry-After` / HTTP 429 кеш-фолбеком, прямий перехід, власний `forge_host` | Access Token (`Settings → Applications`); зірки та **Мої зірки** | Вкладення релізів (вихідні архіви відфільтровуються) |
| **Flathub** | Нативний пошук по Flathub, статистика встановлень, бейджі верифікованих розробників, скріншоти AppStream | Публічний API | Пряме встановлення `.flatpakref` через `flatpak --user` |
| **AUR** | Пошук AUR RPC v5 з пріоритетом точного збігу, голоси, залежності, мейнтейнер і прапорець застарілості | Публічний RPC | Перевірка локальної версії через `pacman -Q` + `vercmp`; запуск збірки у `paru` / `yay` у вашому терміналі |

### Особливості роботи з джерелами

- **Розумний вибір релізу**: показує чипи підтримуваних ОС (`LINUX`, `WINDOWS`, `MACOS`, `ANDROID`) у шапці картки й автоматично обирає найкращий файл для вашої архітектури. Перемкніть `[ ] ALL PLATFORMS`, щоб завантажити збірки для інших ОС у `~/Downloads` (з атомарним збереженням без перезапису).
- **Проєкти лише з вихідним кодом**: якщо репозиторій не має готових бінарників, GitShelf автоматично витягує розділ встановлення та основну однорядкову команду з README.
- **Фонова синхронізація та нові релізи**: незалежні інтервали перевірки оновлень і нових релізів (включно з `OFF`) у **Налаштування → Встановлення та синхронізація**. Відкриття розділу **Нові релізи** очищає лічильник непрочитаного та зберігає переглянуті репозиторії в SQLite.
- **Ввід у Wayland / Hyprland** — плавне покадрове прокручування тачпада з короткою інерцією, дискретне колесо миші використовує стандартне прокручування Slint. Буфер обміну працює через `wl-paste`/`wl-copy` з фолбеком на `xclip`/`xsel`. Гарячі клавіші працюють у латинській та кириличній розкладках.

<a id="localization"></a>
## Локалізація інтерфейсу

Перемикайте мову миттєво без перезапуску в **Налаштування → Інтерфейс і кеш** (`AUTO`, `EN`, `RU`, `UA`, `ZH`).

- Режим `AUTO` перевіряє `GITSHELF_LANG`, `LC_ALL`, `LC_MESSAGES` та `LANG`, за замовчуванням використовуючи англійську (`EN`).
- Одноразове перевизначення через змінну середовища:

```bash
GITSHELF_LANG=ua gitshelf
```

## Конфігурація та шляхи збереження

| Призначення | Шлях |
|---|---|
| Конфіг і токени (`chmod 0600`) | `~/.config/gitshelf/config.toml` |
| Кеш SQLite і база встановлених застосунків | `~/.local/share/gitshelf/gitshelf.db` |
| Керовані встановлені застосунки | `~/.local/share/gitshelf/apps/` |
| CLI-симлінки | `~/.local/bin/` |
| Ярлики робочого столу | `~/.local/share/applications/gitshelf-*.desktop` |
| Кеш зображень (автоочищення при 150 МБ) | `~/.cache/gitshelf/images/` |

<a id="development"></a>
## Розробка та тести

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo check --locked --all-targets --all-features
cargo test --locked --all-features
```

Рендеринг headless-скріншотів UI без відкриття вікна (потрібен `--features screenshots`):

```bash
cargo run --features screenshots -- --screenshot out.png --view grid --lang ua
# Види: grid | list | detail | aur | settings | settings-system
# Мови: en | ru | ua | zh
```

Smoke-тести реальних API (opt-in, потребують доступу до мережі):

```bash
cargo test --lib live_aur -- --ignored --nocapture
cargo test --lib live_flathub -- --ignored --nocapture
```

<a id="roadmap"></a>
## Дорожня карта

Детальний план дивіться у [ROADMAP.md](../../ROADMAP.md). Найближчі цілі:

- [ ] **Пакування та розповсюдження**: AUR `PKGBUILD`, релізи `.AppImage`, маніфест Flatpak і збірки Linux `aarch64`.
- [ ] **Тестування кросплатформних збірок**: перевірка на продакшені та доопрацювання нативних збірок для Windows і macOS.
- [ ] **Додаткові джерела**: підтримка F-Droid / IzzyOnDroid.

## Натхнення та подяки

GitShelf натхненний проєктами **[GitHub Store](https://github.com/rainxchzed/Github-Store)** і **[Komi-Store](https://github.com/komi-store/komi-store)** — ідеєю перетворити Git-релізи на зручний магазин застосунків із урахуванням платформи, переосмисленою як легкий нативний десктопний застосунок на **Rust + Slint**.

<a id="support"></a>
## Підтримка проєкту

Якщо GitShelf виявився корисним і ви хочете підтримати незалежну open-source розробку, ви можете пригостити автора кавою:

<p>
  <img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-USDT%20(TRC--20)%20%2F%20TRX-FFDD00?style=flat&logo=buymeacoffee&logoColor=black" alt="Buy Me a Coffee" height="22" />
</p>

```text
TAexfhEYR5xDgCrf9R923BnUX5XRR3PN32
```

## Ліцензія

[MIT](../../LICENSE)
