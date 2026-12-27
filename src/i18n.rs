use crate::asset_ranker::{HostEnv, HostOs};
use crate::models::AssetKind;

/// OS-specific installation, config-path, and source-only UI copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OsInstallStrings {
    pub tokens_hint: &'static str,
    pub inst_title: &'static str,
    pub inst_desc: &'static str,
    pub desktop_title: &'static str,
    pub desktop_desc: &'static str,
    pub symlink_title: &'static str,
    pub symlink_desc: &'static str,
    pub source_only_banner: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Ru,
    Ua,
    Zh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LangPref {
    Auto,
    Fixed(Lang),
}

impl LangPref {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Self::Auto,
            "en" | "us" | "en_us" | "en-us" => Self::Fixed(Lang::En),
            "ru" | "ru_ru" | "ru-ru" => Self::Fixed(Lang::Ru),
            "ua" | "uk" | "uk_ua" | "uk-ua" => Self::Fixed(Lang::Ua),
            "zh" | "cn" | "zh_cn" | "zh-cn" | "zh_hans" | "zh-hans" => Self::Fixed(Lang::Zh),
            _ => Self::Auto,
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fixed(lang) => lang.code(),
        }
    }

    pub fn resolve(self) -> Lang {
        match self {
            Self::Auto => Lang::detect_system(),
            Self::Fixed(lang) => lang,
        }
    }
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
            Self::Ua => "ua",
            Self::Zh => "zh",
        }
    }

    /// ISO 639-1 target language code for translation APIs (Google/DeepL/etc.).
    pub fn translation_target_code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ru => "ru",
            Self::Ua => "uk",
            Self::Zh => "zh",
        }
    }

    pub fn detect_system() -> Self {
        for var in ["GITSHELF_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var) {
                let trimmed = val.trim();
                if !trimmed.is_empty() {
                    return Self::from_locale_str(trimmed);
                }
            }
        }
        crate::platform::detect_os_locale()
            .map(|l| Self::from_locale_str(&l))
            .unwrap_or(Self::En)
    }

    pub fn from_locale_str(locale: &str) -> Self {
        let lower = locale.trim().to_ascii_lowercase();
        let primary = lower.split(['.', '@', '_', '-']).next().unwrap_or("");
        match primary {
            "ru" => Self::Ru,
            "uk" | "ua" => Self::Ua,
            "zh" => Self::Zh,
            _ => Self::En,
        }
    }

    pub fn ui(self) -> &'static UiStrings {
        match self {
            Self::En => &EN_STRINGS,
            Self::Ru => &RU_STRINGS,
            Self::Ua => &UA_STRINGS,
            Self::Zh => &ZH_STRINGS,
        }
    }

    pub fn os_install_strings(self, os: &HostOs) -> OsInstallStrings {
        match os {
            HostOs::Linux(_) => {
                let s = self.ui();
                OsInstallStrings {
                    tokens_hint: s.settings_tokens_hint,
                    inst_title: s.settings_inst_title,
                    inst_desc: s.settings_inst_desc,
                    desktop_title: s.settings_inst_desktop_title,
                    desktop_desc: s.settings_inst_desktop_desc,
                    symlink_title: s.settings_inst_symlink_title,
                    symlink_desc: s.settings_inst_symlink_desc,
                    source_only_banner: s.detail_source_only_banner,
                }
            }
            HostOs::MacOs => match self {
                Self::En => OsInstallStrings {
                    tokens_hint: "Tokens are stored locally in ~/Library/Application Support/gitshelf/config.toml (chmod 0600)",
                    inst_title: "MACOS BINARY INSTALLATION",
                    inst_desc: "GitShelf installs prebuilt macOS apps and binaries (.dmg, .pkg, archives). Source-only projects display the extracted README install guide.",
                    desktop_title: "Install .app bundles into ~/Applications/GitShelf",
                    desktop_desc: "GUI apps appear in Launchpad and Spotlight automatically",
                    symlink_title: "Symlink CLI binaries → ~/.local/bin",
                    symlink_desc: "Installed CLI tools become immediately available in your terminal",
                    source_only_banner: "NO PREBUILT MACOS BINARIES · FOLLOW README INSTALL GUIDE",
                },
                Self::Ru => OsInstallStrings {
                    tokens_hint: "Токены хранятся локально в ~/Library/Application Support/gitshelf/config.toml (chmod 0600)",
                    inst_title: "УСТАНОВКА ГОТОВЫХ СБОРОК НА MACOS",
                    inst_desc: "GitShelf устанавливает готовые macOS-приложения и бинарники (.dmg, .pkg, архивы). Для проектов без сборок отображается секция «Установка» и команда из README.",
                    desktop_title: "Устанавливать .app в ~/Applications/GitShelf",
                    desktop_desc: "Приложения автоматически появляются в Launchpad и Spotlight",
                    symlink_title: "Симлинки CLI → ~/.local/bin",
                    symlink_desc: "Утилиты сразу доступны из терминала по имени",
                    source_only_banner: "ГОТОВЫХ БИНАРНИКОВ ДЛЯ MACOS НЕТ · УСТАНОВКА ПО README",
                },
                Self::Ua => OsInstallStrings {
                    tokens_hint: "Токени зберігаються локально в ~/Library/Application Support/gitshelf/config.toml (chmod 0600)",
                    inst_title: "ВСТАНОВЛЕННЯ ГОТОВИХ ЗБІРОК НА MACOS",
                    inst_desc: "GitShelf встановлює готові macOS-застосунки й бінарники (.dmg, .pkg, архіви). Для проєктів без збірок показується інструкція з README.",
                    desktop_title: "Встановлювати .app у ~/Applications/GitShelf",
                    desktop_desc: "Застосунки одразу з'являються в Launchpad і Spotlight",
                    symlink_title: "Симлінки CLI → ~/.local/bin",
                    symlink_desc: "Утиліти одразу доступні з термінала за назвою",
                    source_only_banner: "ГОТОВИХ БІНАРНИКІВ ДЛЯ MACOS НЕМАЄ · ВСТАНОВЛЕННЯ ЗА README",
                },
                Self::Zh => OsInstallStrings {
                    tokens_hint: "令牌仅保存在本地 ~/Library/Application Support/gitshelf/config.toml (chmod 0600)",
                    inst_title: "MACOS 预编译包安装",
                    inst_desc: "GitShelf 安装预编译 macOS 应用与二进制文件（.dmg、.pkg、压缩包）。无预编译包的项目会显示 README 安装指南。",
                    desktop_title: "将 .app 安装到 ~/Applications/GitShelf",
                    desktop_desc: "图形应用会自动出现在启动台和聚焦搜索中",
                    symlink_title: "创建 CLI 符号链接 → ~/.local/bin",
                    symlink_desc: "安装后的命令行工具可直接在终端运行",
                    source_only_banner: "无 macOS 预编译包 · 请参考 README 安装指南",
                },
            },
            HostOs::Windows => match self {
                Self::En => OsInstallStrings {
                    tokens_hint: "Tokens are stored locally in %APPDATA%\\gitshelf\\config.toml",
                    inst_title: "WINDOWS BINARY INSTALLATION",
                    inst_desc: "GitShelf installs prebuilt Windows apps and binaries (.exe/.msi installers, archives). Source-only projects display the extracted README install guide.",
                    desktop_title: "Auto-create Start Menu shortcuts",
                    desktop_desc: "Installed apps appear in Start Menu (GitShelf) automatically",
                    symlink_title: "Create CLI shims → %LOCALAPPDATA%\\gitshelf\\bin",
                    symlink_desc: "Installed CLI tools can be launched by name from your terminal",
                    source_only_banner: "NO PREBUILT WINDOWS BINARIES · FOLLOW README INSTALL GUIDE",
                },
                Self::Ru => OsInstallStrings {
                    tokens_hint: "Токены хранятся локально в %APPDATA%\\gitshelf\\config.toml",
                    inst_title: "УСТАНОВКА ГОТОВЫХ СБОРОК НА WINDOWS",
                    inst_desc: "GitShelf устанавливает готовые Windows-приложения и бинарники (установщики .exe/.msi, архивы). Для проектов без сборок отображается секция «Установка» и команда из README.",
                    desktop_title: "Авто-создание ярлыков в меню Пуск",
                    desktop_desc: "Приложения автоматически появляются в меню Пуск (GitShelf)",
                    symlink_title: "Создавать CLI-шимы → %LOCALAPPDATA%\\gitshelf\\bin",
                    symlink_desc: "Утилиты сразу доступны из терминала по имени",
                    source_only_banner: "ГОТОВЫХ БИНАРНИКОВ ДЛЯ WINDOWS НЕТ · УСТАНОВКА ПО README",
                },
                Self::Ua => OsInstallStrings {
                    tokens_hint: "Токени зберігаються локально в %APPDATA%\\gitshelf\\config.toml",
                    inst_title: "ВСТАНОВЛЕННЯ ГОТОВИХ ЗБІРОК НА WINDOWS",
                    inst_desc: "GitShelf встановлює готові Windows-застосунки й бінарники (інсталятори .exe/.msi, архіви). Для проєктів без збірок показується інструкція з README.",
                    desktop_title: "Автостворення ярликів у меню Пуск",
                    desktop_desc: "Застосунки одразу з'являються в меню Пуск (GitShelf)",
                    symlink_title: "Створювати CLI-шими → %LOCALAPPDATA%\\gitshelf\\bin",
                    symlink_desc: "Утиліти одразу доступні з термінала за назвою",
                    source_only_banner: "ГОТОВИХ БІНАРНИКІВ ДЛЯ WINDOWS НЕМАЄ · ВСТАНОВЛЕННЯ ЗА README",
                },
                Self::Zh => OsInstallStrings {
                    tokens_hint: "令牌仅保存在本地 %APPDATA%\\gitshelf\\config.toml",
                    inst_title: "WINDOWS 预编译包安装",
                    inst_desc: "GitShelf 安装预编译 Windows 应用与二进制文件（.exe/.msi 安装程序、压缩包）。无预编译包的项目会显示 README 安装指南。",
                    desktop_title: "自动创建开始菜单快捷方式",
                    desktop_desc: "安装的应用会自动出现在开始菜单（GitShelf）中",
                    symlink_title: "创建 CLI 启动脚本 → %LOCALAPPDATA%\\gitshelf\\bin",
                    symlink_desc: "安装后的命令行工具可直接在终端运行",
                    source_only_banner: "无 Windows 预编译包 · 请参考 README 安装指南",
                },
            },
        }
    }

    pub fn format_no_host_build(self, host: &HostEnv) -> &'static str {
        match (self, &host.os) {
            (Self::En, HostOs::Linux(_)) => EN_STRINGS.action_no_linux,
            (Self::En, HostOs::MacOs) => "NO MACOS BUILD",
            (Self::En, HostOs::Windows) => "NO WINDOWS BUILD",
            (Self::Ru, HostOs::Linux(_)) => RU_STRINGS.action_no_linux,
            (Self::Ru, HostOs::MacOs) => "НЕТ ПОД MACOS",
            (Self::Ru, HostOs::Windows) => "НЕТ ПОД WINDOWS",
            (Self::Ua, HostOs::Linux(_)) => UA_STRINGS.action_no_linux,
            (Self::Ua, HostOs::MacOs) => "НЕМАЄ ПІД MACOS",
            (Self::Ua, HostOs::Windows) => "НЕМАЄ ПІД WINDOWS",
            (Self::Zh, HostOs::Linux(_)) => ZH_STRINGS.action_no_linux,
            (Self::Zh, HostOs::MacOs) => "无 macOS 版本",
            (Self::Zh, HostOs::Windows) => "无 Windows 版本",
        }
    }

    pub fn page_title(self, nav_section: &str, forge_host: &str) -> &'static str {
        let s = self.ui();
        match nav_section {
            "gitlab" => "GITLAB",
            "forge" => {
                if forge_host.is_empty() {
                    "CODEBERG"
                } else {
                    "FORGEJO / GITEA"
                }
            }
            "aur" => "AUR",
            "flathub" => "FLATHUB",
            "new" => s.page_new,
            "popular" => s.page_popular,
            "starred" => s.page_starred,
            "installed" => s.page_installed,
            _ => s.page_discover,
        }
    }

    pub fn category_label(self, id: &str) -> &'static str {
        let s = self.ui();
        match id {
            "all" => s.cat_all,
            "ai" => s.cat_ai,
            "dev" => s.cat_dev,
            "privacy" => s.cat_privacy,
            "network" => s.cat_network,
            "media" => s.cat_media,
            "games" => s.cat_games,
            "reading" => s.cat_reading,
            "social" => s.cat_social,
            "utils" => s.cat_utils,
            _ => s.cat_other,
        }
    }

    pub fn asset_kind_label(self, kind: AssetKind) -> &'static str {
        match (self, kind) {
            (_, AssetKind::AppImage) => "AppImage",
            (_, AssetKind::ArchPackage) => "Arch pkg",
            (_, AssetKind::DebPackage) => "DEB pkg",
            (_, AssetKind::RpmPackage) => "RPM pkg",
            (_, AssetKind::Flatpak) => "Flatpak",
            (_, AssetKind::MacDmg) => "DMG",
            (_, AssetKind::MacPkg) => "PKG",
            (Self::En, AssetKind::WinInstaller) => "Installer",
            (Self::En, AssetKind::Archive) => "Archive",
            (Self::En, AssetKind::Binary) => "Binary",
            (Self::En, AssetKind::ForeignLinuxPkg) => "Other distro",
            (Self::En, AssetKind::OtherOs) => "Other OS",
            (Self::En, AssetKind::Auxiliary) => "Auxiliary",
            (Self::Ru, AssetKind::WinInstaller) => "Установщик",
            (Self::Ru, AssetKind::Archive) => "Архив",
            (Self::Ru, AssetKind::Binary) => "Бинарник",
            (Self::Ru, AssetKind::ForeignLinuxPkg) => "Другой дистр.",
            (Self::Ru, AssetKind::OtherOs) => "Другая ОС",
            (Self::Ru, AssetKind::Auxiliary) => "Служебный",
            (Self::Ua, AssetKind::WinInstaller) => "Встановлювач",
            (Self::Ua, AssetKind::Archive) => "Архів",
            (Self::Ua, AssetKind::Binary) => "Бінарник",
            (Self::Ua, AssetKind::ForeignLinuxPkg) => "Інший дистр.",
            (Self::Ua, AssetKind::OtherOs) => "Інша ОС",
            (Self::Ua, AssetKind::Auxiliary) => "Службовий",
            (Self::Zh, AssetKind::WinInstaller) => "安装程序",
            (Self::Zh, AssetKind::Archive) => "压缩包",
            (Self::Zh, AssetKind::Binary) => "二进制",
            (Self::Zh, AssetKind::ForeignLinuxPkg) => "其他发行版",
            (Self::Zh, AssetKind::OtherOs) => "其他系统",
            (Self::Zh, AssetKind::Auxiliary) => "辅助文件",
        }
    }

    pub fn format_relative_date(self, iso: &str) -> String {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
            let now = chrono::Utc::now();
            let diff = now.signed_duration_since(dt.with_timezone(&chrono::Utc));
            let days = diff.num_days();
            if days <= 0 {
                let hours = diff.num_hours().max(1);
                match self {
                    Self::En => format!("{hours}h ago"),
                    Self::Ru => format!("{hours} ч назад"),
                    Self::Ua => format!("{hours} год тому"),
                    Self::Zh => format!("{hours}小时前"),
                }
            } else if days < 30 {
                match self {
                    Self::En => format!("{days}d ago"),
                    Self::Ru => format!("{days} дн. назад"),
                    Self::Ua => format!("{days} дн. тому"),
                    Self::Zh => format!("{days}天前"),
                }
            } else if days < 365 {
                let months = days / 30;
                match self {
                    Self::En => format!("{months}mo ago"),
                    Self::Ru => format!("{months} мес. назад"),
                    Self::Ua => format!("{months} міс. тому"),
                    Self::Zh => format!("{months}个月前"),
                }
            } else {
                let years = days / 365;
                match self {
                    Self::En => format!("{years}y ago"),
                    Self::Ru => format!("{years} г. назад"),
                    Self::Ua => format!("{years} р. тому"),
                    Self::Zh => format!("{years}年前"),
                }
            }
        } else {
            iso.chars().take(10).collect()
        }
    }

    pub fn format_synced_at(self, hhmm: &str, updates_check: bool) -> String {
        match (self, updates_check) {
            (Self::En, true) => format!("Checked at {hhmm}"),
            (Self::En, false) => format!("Updated at {hhmm}"),
            (Self::Ru, true) => format!("Проверено в {hhmm}"),
            (Self::Ru, false) => format!("Обновлено в {hhmm}"),
            (Self::Ua, true) => format!("Перевірено о {hhmm}"),
            (Self::Ua, false) => format!("Оновлено о {hhmm}"),
            (Self::Zh, true) => format!("已于 {hhmm} 检查"),
            (Self::Zh, false) => format!("已于 {hhmm} 更新"),
        }
    }

    pub fn format_cache_size(self, total: &str, db: &str, images: &str) -> String {
        match self {
            Self::En => format!("{total} (DB {db} + images {images})"),
            Self::Ru => format!("{total} (БД {db} + картинки {images})"),
            Self::Ua => format!("{total} (БД {db} + зображення {images})"),
            Self::Zh => format!("{total}（数据库 {db} + 图片 {images}）"),
        }
    }

    pub fn format_asset_header_for_host(self, host_label: &str) -> String {
        match self {
            Self::En => format!("RELEASE FILE FOR THIS SYSTEM ({host_label})"),
            Self::Ru => format!("ФАЙЛ ДЛЯ ТЕКУЩЕЙ СИСТЕМЫ ({host_label})"),
            Self::Ua => format!("ФАЙЛ ДЛЯ ПОТОЧНОЇ СИСТЕМИ ({host_label})"),
            Self::Zh => format!("当前系统发布文件（{host_label}）"),
        }
    }

    pub fn format_installed_prefix(self, path: &str) -> String {
        match self {
            Self::En => format!("Installed: {path}"),
            Self::Ru => format!("Установлено: {path}"),
            Self::Ua => format!("Встановлено: {path}"),
            Self::Zh => format!("已安装：{path}"),
        }
    }

    pub fn format_updates_toast(
        self,
        updates: usize,
        checked: usize,
        failed: usize,
    ) -> Option<(String, bool, bool)> {
        // Returns Some((message, is_error, is_warn))
        if updates > 0 {
            if failed > 0 {
                let msg = match self {
                    Self::En => format!("Updates available: {updates} ({failed} failed)"),
                    Self::Ru => {
                        format!("Доступно обновлений: {updates} (ошибок проверки: {failed})")
                    }
                    Self::Ua => {
                        format!("Доступно оновлень: {updates} (помилок перевірки: {failed})")
                    }
                    Self::Zh => format!("有 {updates} 个可用更新（{failed} 项检查失败）"),
                };
                return Some((msg, false, true));
            }
            let msg = match self {
                Self::En => format!("Updates available: {updates}"),
                Self::Ru => format!("Доступно обновлений: {updates}"),
                Self::Ua => format!("Доступно оновлень: {updates}"),
                Self::Zh => format!("有 {updates} 个可用更新"),
            };
            return Some((msg, false, false));
        }
        if failed > 0 && checked == 0 {
            let msg = match self {
                Self::En => format!("Failed to check updates ({failed} errors)"),
                Self::Ru => format!("Не удалось проверить обновления (ошибок: {failed})"),
                Self::Ua => format!("Не вдалося перевірити оновлення (помилок: {failed})"),
                Self::Zh => format!("检查更新失败（{failed} 项错误）"),
            };
            return Some((msg, true, false));
        }
        if failed > 0 {
            let msg = match self {
                Self::En => format!("No updates among {checked} checked ({failed} errors)"),
                Self::Ru => {
                    format!("Обновлений нет среди {checked} проверенных (ошибок: {failed})")
                }
                Self::Ua => {
                    format!("Оновлень немає серед {checked} перевірених (помилок: {failed})")
                }
                Self::Zh => format!("已检查 {checked} 项无更新（{failed} 项错误）"),
            };
            return Some((msg, false, true));
        }
        None
    }
}

pub struct UiStrings {
    // Page titles
    pub page_discover: &'static str,
    pub page_new: &'static str,
    pub page_popular: &'static str,
    pub page_starred: &'static str,
    pub page_installed: &'static str,

    // Sidebar navigation & filters
    pub nav_header: &'static str,
    pub nav_discover: &'static str,
    pub nav_new: &'static str,
    pub nav_popular: &'static str,
    pub nav_starred: &'static str,
    pub nav_installed: &'static str,
    pub nav_settings: &'static str,
    pub filters_header: &'static str,
    pub filter_platforms: &'static str,
    pub filter_all_platforms: &'static str,
    pub filter_categories: &'static str,
    pub cat_all: &'static str,
    pub cat_ai: &'static str,
    pub cat_dev: &'static str,
    pub cat_privacy: &'static str,
    pub cat_network: &'static str,
    pub cat_media: &'static str,
    pub cat_games: &'static str,
    pub cat_reading: &'static str,
    pub cat_social: &'static str,
    pub cat_utils: &'static str,
    pub cat_other: &'static str,
    pub tooltip_collapse_sidebar: &'static str,
    pub tooltip_expand_sidebar: &'static str,
    pub profile_guest: &'static str,
    pub profile_accounts: &'static str,
    pub profile_guest_summary: &'static str,

    // Top bar & catalog
    pub source_label: &'static str,
    pub custom_server_btn: &'static str,
    pub all_os_chip: &'static str,
    pub search_placeholder: &'static str,
    pub search_placeholder_aur: &'static str,
    pub search_placeholder_flathub: &'static str,
    pub tooltip_refresh: &'static str,
    pub view_grid: &'static str,
    pub view_list: &'static str,
    pub votes_prefix: &'static str,
    pub col_app: &'static str,
    pub col_description: &'static str,
    pub col_format: &'static str,
    pub col_version: &'static str,
    pub col_rating: &'static str,
    pub col_action: &'static str,
    pub rail_header: &'static str,
    pub feed_loading_compact: &'static str,
    pub feed_loading_more: &'static str,
    pub feed_retry: &'static str,
    pub feed_load_more_compact: &'static str,
    pub feed_load_more_prefix: &'static str,
    pub feed_all_compact_prefix: &'static str,
    pub feed_all_loaded_prefix: &'static str,
    pub feed_empty: &'static str,
    pub feed_loading_apps: &'static str,
    pub feed_load_failed: &'static str,

    // Notifications popover & lightbox
    pub notif_title: &'static str,
    pub notif_updates_prefix: &'static str,
    pub notif_up_to_date: &'static str,
    pub notif_open: &'static str,
    pub notif_new_prefix: &'static str,
    pub notif_no_new: &'static str,
    pub notif_view: &'static str,
    pub notif_check: &'static str,
    pub notif_never_checked: &'static str,
    pub lightbox_close: &'static str,

    // Detail view & README
    pub detail_project_link: &'static str,
    pub detail_updated_prefix: &'static str,
    pub detail_platforms_label: &'static str,
    pub detail_aur_warning: &'static str,
    pub detail_aur_check_version: &'static str,
    pub detail_channel_stable: &'static str,
    pub detail_channel_all: &'static str,
    pub detail_installed_prefix: &'static str,
    pub detail_all_platforms_on: &'static str,
    pub detail_all_platforms_off: &'static str,
    pub detail_asset_header_all: &'static str,
    pub detail_version_label: &'static str,
    pub detail_action_label: &'static str,
    pub detail_install_readme: &'static str,
    pub detail_update_btn: &'static str,
    pub detail_open_btn: &'static str,
    pub detail_uninstall_btn: &'static str,
    pub detail_source_only_banner: &'static str,
    pub detail_open_install_section: &'static str,
    pub detail_copy_btn: &'static str,
    pub detail_stat_stars: &'static str,
    pub detail_stat_forks: &'static str,
    pub detail_stat_target: &'static str,
    pub detail_aur_info: &'static str,
    pub detail_tab_overview: &'static str,
    pub detail_tab_install: &'static str,
    pub detail_tab_changelog: &'static str,
    pub detail_tab_full: &'static str,
    pub detail_translating: &'static str,
    pub detail_original_suffix: &'static str,
    pub detail_translate_prefix: &'static str,
    pub readme_loading: &'static str,
    pub readme_empty: &'static str,
    pub readme_zoom: &'static str,
    pub readme_loading_image: &'static str,
    pub readme_expand_prefix: &'static str,
    pub readme_expand_suffix: &'static str,

    // Settings header & tabs
    pub settings_title: &'static str,
    pub settings_tokens_hint: &'static str,
    pub settings_tab_accounts: &'static str,
    pub settings_tab_install: &'static str,
    pub settings_tab_translate: &'static str,
    pub settings_tab_system: &'static str,
    pub settings_guest: &'static str,
    pub settings_verify: &'static str,
    pub settings_apply: &'static str,
    pub settings_logout: &'static str,
    pub settings_gh_desc: &'static str,
    pub settings_gh_cli_btn: &'static str,
    pub settings_gh_pat_label: &'static str,
    pub settings_gh_pat_ph: &'static str,
    pub settings_gh_cid_label: &'static str,
    pub settings_device_code_label: &'static str,
    pub settings_open_browser: &'static str,
    pub settings_gl_title: &'static str,
    pub settings_gl_desc: &'static str,
    pub settings_gl_host_label: &'static str,
    pub settings_gl_pat_label: &'static str,
    pub settings_gl_cli_btn: &'static str,
    pub settings_forge_desc: &'static str,
    pub settings_forge_host_label: &'static str,
    pub settings_forge_pat_label: &'static str,
    pub settings_forge_pat_ph: &'static str,
    pub settings_inst_title: &'static str,
    pub settings_inst_desc: &'static str,
    pub settings_inst_desktop_title: &'static str,
    pub settings_inst_desktop_desc: &'static str,
    pub settings_inst_symlink_title: &'static str,
    pub settings_inst_symlink_desc: &'static str,
    pub settings_inst_hide_title: &'static str,
    pub settings_inst_hide_desc: &'static str,
    pub settings_sync_title: &'static str,
    pub settings_sync_upd_label: &'static str,
    pub settings_sync_news_label: &'static str,
    pub settings_sync_off: &'static str,
    pub settings_sync_15m: &'static str,
    pub settings_sync_30m: &'static str,
    pub settings_sync_60m: &'static str,
    pub settings_sync_6h: &'static str,
    pub settings_tr_title: &'static str,
    pub settings_tr_desc: &'static str,
    pub settings_tr_deepl_sub: &'static str,
    pub settings_tr_google_sub: &'static str,
    pub settings_tr_libre_sub: &'static str,
    pub settings_tr_openai_title: &'static str,
    pub settings_tr_disabled_title: &'static str,
    pub settings_tr_disabled_sub: &'static str,
    pub settings_tr_apikey_label: &'static str,
    pub settings_tr_apikey_ph: &'static str,
    pub settings_tr_lang_label: &'static str,
    pub settings_tr_save: &'static str,
    pub settings_tr_test: &'static str,
    pub settings_tr_auto_title: &'static str,
    pub settings_tr_auto_desc: &'static str,
    pub settings_tr_code_title: &'static str,
    pub settings_tr_code_desc: &'static str,
    pub settings_ui_title: &'static str,
    pub settings_lang_title: &'static str,
    pub settings_lang_desc: &'static str,
    pub settings_lang_auto: &'static str,
    pub settings_cache_title: &'static str,
    pub settings_cache_used_prefix: &'static str,
    pub settings_cache_desc: &'static str,
    pub settings_cache_clear: &'static str,

    // Dynamic Rust labels & toasts
    pub action_install: &'static str,
    pub action_download: &'static str,
    pub action_loading: &'static str,
    pub action_preparing: &'static str,
    pub action_no_data: &'static str,
    pub action_in_terminal: &'static str,
    pub action_no_linux: &'static str,
    pub badge_other_os_only: &'static str,
    pub target_enable_all_or_readme: &'static str,
    pub target_follow_readme: &'static str,
    pub target_32bit_hint: &'static str,
    pub toast_copied: &'static str,
    pub toast_starred_hint: &'static str,
    pub toast_refreshing_feed: &'static str,
    pub toast_refreshing_card: &'static str,
    pub toast_all_up_to_date: &'static str,
    pub toast_install_busy: &'static str,
    pub toast_aur_done_hint: &'static str,
    pub toast_select_translator: &'static str,
    pub toast_settings_saved: &'static str,
    pub toast_cache_cleared: &'static str,
}

const EN_STRINGS: UiStrings = UiStrings {
    page_discover: "DISCOVER",
    page_new: "NEW RELEASES",
    page_popular: "POPULAR",
    page_starred: "MY STARS",
    page_installed: "INSTALLED",

    nav_header: "// NAVIGATION",
    nav_discover: "Discover",
    nav_new: "New Releases",
    nav_popular: "Popular",
    nav_starred: "My Stars",
    nav_installed: "Installed",
    nav_settings: "Settings",
    filters_header: "// FILTERS",
    filter_platforms: "PLATFORMS",
    filter_all_platforms: "All platforms",
    filter_categories: "CATEGORIES",
    cat_all: "All categories",
    cat_ai: "AI & Agents",
    cat_dev: "Dev & CLI",
    cat_privacy: "Privacy",
    cat_network: "Network & Files",
    cat_media: "Media & Graphics",
    cat_games: "Games",
    cat_reading: "Reading & Notes",
    cat_social: "Social & Chat",
    cat_utils: "Utilities",
    cat_other: "Other",
    tooltip_collapse_sidebar: "Collapse sidebar",
    tooltip_expand_sidebar: "Expand sidebar",
    profile_guest: "Guest",
    profile_accounts: "Service Accounts",
    profile_guest_summary: "○ Guest · Sign in",

    source_label: "SOURCE",
    custom_server_btn: "+ Custom server",
    all_os_chip: "ALL OS",
    search_placeholder: "Search repositories or owner/repo (Enter)…",
    search_placeholder_aur: "Search AUR packages (Enter)…",
    search_placeholder_flathub: "Search Flathub apps…",
    tooltip_refresh: "Refresh catalog",
    view_grid: "GRID",
    view_list: "LIST",
    votes_prefix: "Votes: ",
    col_app: "APPLICATION",
    col_description: "DESCRIPTION",
    col_format: "FORMAT",
    col_version: "VERSION",
    col_rating: "RATING",
    col_action: "ACTION",
    rail_header: "// CATALOG (1 COLUMN)",
    feed_loading_compact: "⟳ LOADING…",
    feed_loading_more: "⟳ LOADING MORE PROJECTS…",
    feed_retry: "[ ↻ RETRY ]",
    feed_load_more_compact: "[ ↓ LOAD MORE ]",
    feed_load_more_prefix: "[ ↓ LOAD MORE PROJECTS · SHOWN ",
    feed_all_compact_prefix: "— ALL PROJECTS (",
    feed_all_loaded_prefix: "— ALL AVAILABLE PROJECTS LOADED (",
    feed_empty: "Nothing found. Press Enter to search.",
    feed_loading_apps: "⟳ Loading apps…",
    feed_load_failed: "Failed to load catalog.",

    notif_title: "NOTIFICATIONS & UPDATES",
    notif_updates_prefix: "Updates available: ",
    notif_up_to_date: "All installed apps are up to date",
    notif_open: "OPEN",
    notif_new_prefix: "New releases: ",
    notif_no_new: "No new releases",
    notif_view: "VIEW",
    notif_check: "↻ CHECK",
    notif_never_checked: "Not checked yet",
    lightbox_close: "✕ CLOSE (ESC)",

    detail_project_link: "↗ PROJECT",
    detail_updated_prefix: " · Updated: ",
    detail_platforms_label: "PLATFORMS:",
    detail_aur_warning: "AUR packages are community-maintained. Review the PKGBUILD and confirm the build in your terminal.",
    detail_aur_check_version: "Check version",
    detail_channel_stable: "STABLE",
    detail_channel_all: "ALL",
    detail_installed_prefix: "● INSTALLED: ",
    detail_all_platforms_on: "[x] ALL PLATFORMS",
    detail_all_platforms_off: "[ ] ALL PLATFORMS",
    detail_asset_header_all: "RELEASE FILE (ALL PLATFORMS)",
    detail_version_label: "VERSION",
    detail_action_label: "ACTION",
    detail_install_readme: "≡ INSTALL (README)",
    detail_update_btn: "↑ UPDATE",
    detail_open_btn: "▶ OPEN",
    detail_uninstall_btn: "UNINSTALL",
    detail_source_only_banner: "NO PREBUILT LINUX BINARIES · FOLLOW README INSTALL GUIDE",
    detail_open_install_section: "OPEN INSTALL SECTION",
    detail_copy_btn: "COPY",
    detail_stat_stars: "STARS",
    detail_stat_forks: "FORKS",
    detail_stat_target: "INSTALL TARGET",
    detail_aur_info: "PACKAGE DETAILS",
    detail_tab_overview: "OVERVIEW",
    detail_tab_install: "INSTALL",
    detail_tab_changelog: "CHANGELOG",
    detail_tab_full: "FULL README",
    detail_translating: "TRANSLATING…",
    detail_original_suffix: " · ORIGINAL",
    detail_translate_prefix: "[TR] TRANSLATE (",
    readme_loading: "Loading and parsing README (GFM + HTML5 AST)…",
    readme_empty: "No description available for this section.",
    readme_zoom: "[ ZOOM ]",
    readme_loading_image: "⟳ Loading image",
    readme_expand_prefix: "↓ SHOW MORE (+80 · LEFT: ",
    readme_expand_suffix: " BLOCKS)",

    settings_title: "[ SETTINGS ]",
    settings_tokens_hint: "Tokens are stored locally in ~/.config/gitshelf/config.toml (chmod 0600)",
    settings_tab_accounts: "ACCOUNTS & SOURCES",
    settings_tab_install: "INSTALL & SYNC",
    settings_tab_translate: "TRANSLATION",
    settings_tab_system: "INTERFACE & CACHE",
    settings_guest: "GUEST",
    settings_verify: "VERIFY",
    settings_apply: "APPLY",
    settings_logout: "SIGN OUT",
    settings_gh_desc: "Raises API limit to 5,000 req/h, unlocks private releases and the My Stars feed.",
    settings_gh_cli_btn: "SIGN IN WITH GH CLI",
    settings_gh_pat_label: "PERSONAL ACCESS TOKEN (OR GITHUB_TOKEN ENV)",
    settings_gh_pat_ph: "ghp_… or github_pat_…",
    settings_gh_cid_label: "OAUTH DEVICE FLOW CLIENT ID (OPTIONAL)",
    settings_device_code_label: "VERIFICATION CODE:",
    settings_open_browser: "OPEN BROWSER",
    settings_gl_title: "GITLAB (GITLAB.COM & SELF-HOSTED)",
    settings_gl_desc: "API access requires a Personal Access Token (Preferences → Access Tokens, scope `read_api` or `api`) or `glab auth login` — SSH keys only work for git.",
    settings_gl_host_label: "GITLAB SERVER (EMPTY = GITLAB.COM)",
    settings_gl_pat_label: "PERSONAL ACCESS TOKEN (OR GITLAB_TOKEN ENV)",
    settings_gl_cli_btn: "SIGN IN WITH GLAB CLI",
    settings_forge_desc: "API access requires an Access Token (Settings → Applications → Generate Token) — SSH keys only work for git. Avoids HTTP 429 and enables starring.",
    settings_forge_host_label: "FORGEJO/GITEA SERVER (EMPTY = CODEBERG.ORG)",
    settings_forge_pat_label: "ACCESS TOKEN (OR CODEBERG_TOKEN / FORGE_TOKEN ENV)",
    settings_forge_pat_ph: "Token from Settings → Applications",
    settings_inst_title: "LINUX BINARY INSTALLATION",
    settings_inst_desc: "GitShelf installs prebuilt Linux binaries (AppImage, Flatpak, archives, AUR). Source-only projects display the extracted README install guide.",
    settings_inst_desktop_title: "Auto-create .desktop shortcuts",
    settings_inst_desktop_desc: "AppImages and GUI apps appear in your app launcher automatically (with FUSE2 fallback)",
    settings_inst_symlink_title: "Symlink CLI binaries → ~/.local/bin",
    settings_inst_symlink_desc: "Installed CLI tools become immediately available in your terminal",
    settings_inst_hide_title: "Hide foreign distro packages (.deb / .rpm on Arch)",
    settings_inst_hide_desc: "Prioritize AppImage, Flatpak, and native Linux archives",
    settings_sync_title: "BACKGROUND SYNC & UPDATES",
    settings_sync_upd_label: "INSTALLED APP UPDATE CHECK INTERVAL",
    settings_sync_news_label: "NEW RELEASES FEED REFRESH INTERVAL",
    settings_sync_off: "OFF",
    settings_sync_15m: "15 MIN",
    settings_sync_30m: "30 MIN",
    settings_sync_60m: "60 MIN",
    settings_sync_6h: "6 HOURS",
    settings_tr_title: "DESCRIPTION & README TRANSLATION",
    settings_tr_desc: "Translates README AST text blocks while preserving code blocks and CLI commands. Cached locally in SQLite.",
    settings_tr_deepl_sub: "Free / Pro key · high-accuracy technical translation",
    settings_tr_google_sub: "Fast batched translation (free endpoint or Cloud API)",
    settings_tr_libre_sub: "Open-source / self-hosted instance",
    settings_tr_openai_title: "OpenAI-compat. LLM",
    settings_tr_disabled_title: "Disabled",
    settings_tr_disabled_sub: "Original only",
    settings_tr_apikey_label: "API KEY (STORED WITH CHMOD 0600)",
    settings_tr_apikey_ph: "API key (leave empty for free Google Translate)",
    settings_tr_lang_label: "LANGUAGE (EN/RU/UK/ZH…)",
    settings_tr_save: "SAVE SETTINGS",
    settings_tr_test: "TEST TRANSLATOR",
    settings_tr_auto_title: "Auto-translate opened app card",
    settings_tr_auto_desc: "When off, click [TRANSLATE] manually inside the app card",
    settings_tr_code_title: "Protect code blocks & CLI commands",
    settings_tr_code_desc: "Never send fenced code blocks to the translation provider",
    settings_ui_title: "INTERFACE",
    settings_lang_title: "Interface language",
    settings_lang_desc: "Applies immediately without restarting (AUTO follows system locale, defaulting to English)",
    settings_lang_auto: "AUTO",
    settings_cache_title: "DATA & IMAGE CACHE",
    settings_cache_used_prefix: "Disk usage: ",
    settings_cache_desc: "Clears search, README, translation, and image caches (installed apps are kept)",
    settings_cache_clear: "CLEAR ALL",

    action_install: "INSTALL",
    action_download: "DOWNLOAD",
    action_loading: "LOADING…",
    action_preparing: "PREPARING…",
    action_no_data: "NO DATA",
    action_in_terminal: "IN TERMINAL",
    action_no_linux: "NO LINUX BUILD",
    badge_other_os_only: "OTHER OS ONLY",
    target_enable_all_or_readme: "Enable 'ALL PLATFORMS' or check README",
    target_follow_readme: "Follow README instructions",
    target_32bit_hint: "May require 32-bit libraries",
    toast_copied: "Copied to clipboard",
    toast_starred_hint: "Sign in to GitHub, GitLab, or Codeberg in Settings to view your stars",
    toast_refreshing_feed: "Refreshing catalog…",
    toast_refreshing_card: "Refreshing app details…",
    toast_all_up_to_date: "All installed apps are up to date",
    toast_install_busy: "An install/download is already in progress — wait or cancel it first",
    toast_aur_done_hint: "Click 'Check version' after the terminal command finishes",
    toast_select_translator: "Select a translation provider in Settings first",
    toast_settings_saved: "Settings saved",
    toast_cache_cleared: "Cache cleared",
};

const RU_STRINGS: UiStrings = UiStrings {
    page_discover: "ОБЗОР",
    page_new: "НОВЫЕ РЕЛИЗЫ",
    page_popular: "ПОПУЛЯРНОЕ",
    page_starred: "МОИ ЗВЁЗДЫ",
    page_installed: "УСТАНОВЛЕННЫЕ",

    nav_header: "// НАВИГАЦИЯ",
    nav_discover: "Обзор / Discovery",
    nav_new: "Новые релизы",
    nav_popular: "Популярное",
    nav_starred: "Мои звёзды",
    nav_installed: "Установленные",
    nav_settings: "Настройки",
    filters_header: "// ФИЛЬТРЫ",
    filter_platforms: "ПЛАТФОРМЫ",
    filter_all_platforms: "Все платформы",
    filter_categories: "КАТЕГОРИИ",
    cat_all: "Все категории",
    cat_ai: "ИИ и агенты",
    cat_dev: "Разработка / CLI",
    cat_privacy: "Приватность",
    cat_network: "Сеть и файлы",
    cat_media: "Медиа и графика",
    cat_games: "Игры",
    cat_reading: "Чтение и заметки",
    cat_social: "Соцсети",
    cat_utils: "Утилиты",
    cat_other: "Другое",
    tooltip_collapse_sidebar: "Свернуть панель",
    tooltip_expand_sidebar: "Развернуть панель",
    profile_guest: "Гость",
    profile_accounts: "Аккаунты сервисов",
    profile_guest_summary: "○ Гость · Войти в сервисы",

    source_label: "ИСТОЧНИК",
    custom_server_btn: "+ Свой сервер",
    all_os_chip: "ВСЕ ОС",
    search_placeholder: "Поиск репозитория или owner/repo (Enter)…",
    search_placeholder_aur: "Поиск пакетов AUR (Enter)…",
    search_placeholder_flathub: "Поиск приложений Flathub…",
    tooltip_refresh: "Обновить каталог",
    view_grid: "ПЛИТКИ",
    view_list: "СПИСОК",
    votes_prefix: "Голоса: ",
    col_app: "ПРИЛОЖЕНИЕ",
    col_description: "ОПИСАНИЕ",
    col_format: "ФОРМАТ",
    col_version: "ВЕРСИЯ",
    col_rating: "РЕЙТИНГ",
    col_action: "ДЕЙСТВИЕ",
    rail_header: "// КАТАЛОГ (1 КОЛОНКА)",
    feed_loading_compact: "⟳ ЗАГРУЗКА…",
    feed_loading_more: "⟳ ЗАГРУЗКА СЛЕДУЮЩИХ ПРОЕКТОВ…",
    feed_retry: "[ ↻ ПОВТОР ]",
    feed_load_more_compact: "[ ↓ ЗАГРУЗИТЬ ЕЩЁ ]",
    feed_load_more_prefix: "[ ↓ ЗАГРУЗИТЬ ЕЩЁ ПРОЕКТОВ · ПОКАЗАНО ",
    feed_all_compact_prefix: "— ВСЕ ПРОЕКТЫ (",
    feed_all_loaded_prefix: "— ВСЕ ДОСТУПНЫЕ ПРОЕКТЫ ЗАГРУЖЕНЫ (",
    feed_empty: "Ничего не найдено. Нажмите Enter для поиска.",
    feed_loading_apps: "⟳ Загрузка приложений…",
    feed_load_failed: "Не удалось загрузить каталог.",

    notif_title: "УВЕДОМЛЕНИЯ И ОБНОВЛЕНИЯ",
    notif_updates_prefix: "Доступно обновлений: ",
    notif_up_to_date: "Все приложения актуальны",
    notif_open: "ОТКРЫТЬ",
    notif_new_prefix: "Новых релизов: ",
    notif_no_new: "Новых релизов нет",
    notif_view: "СМОТРЕТЬ",
    notif_check: "↻ ПРОВЕРИТЬ",
    notif_never_checked: "Ещё не проверялось",
    lightbox_close: "✕ ЗАКРЫТЬ (ESC)",

    detail_project_link: "↗ ПРОЕКТ",
    detail_updated_prefix: " · Обновлено: ",
    detail_platforms_label: "ПЛАТФОРМЫ:",
    detail_aur_warning: "Пакеты AUR создаёт сообщество. Проверьте PKGBUILD и подтвердите сборку в терминале.",
    detail_aur_check_version: "Проверить версию",
    detail_channel_stable: "СТАБИЛЬНАЯ",
    detail_channel_all: "ВСЕ",
    detail_installed_prefix: "● УСТАНОВЛЕНО: ",
    detail_all_platforms_on: "[x] ВСЕ ПЛАТФОРМЫ",
    detail_all_platforms_off: "[ ] ВСЕ ПЛАТФОРМЫ",
    detail_asset_header_all: "ФАЙЛ РЕЛИЗА (ВСЕ ПЛАТФОРМЫ)",
    detail_version_label: "ВЕРСИЯ",
    detail_action_label: "ДЕЙСТВИЕ",
    detail_install_readme: "≡ УСТАНОВКА (README)",
    detail_update_btn: "↑ ОБНОВИТЬ",
    detail_open_btn: "▶ ОТКРЫТЬ",
    detail_uninstall_btn: "УДАЛИТЬ",
    detail_source_only_banner: "ГОТОВЫХ БИНАРНИКОВ ДЛЯ LINUX НЕТ · УСТАНОВКА ПО README",
    detail_open_install_section: "ОТКРЫТЬ РАЗДЕЛ «УСТАНОВКА»",
    detail_copy_btn: "КОПИРОВАТЬ",
    detail_stat_stars: "ЗВЁЗДЫ",
    detail_stat_forks: "ФОРКИ",
    detail_stat_target: "ЦЕЛЬ УСТАНОВКИ",
    detail_aur_info: "СВЕДЕНИЯ О ПАКЕТЕ",
    detail_tab_overview: "ОБЗОР",
    detail_tab_install: "УСТАНОВКА",
    detail_tab_changelog: "ЧТО НОВОГО",
    detail_tab_full: "ПОЛНЫЙ README",
    detail_translating: "ПЕРЕВОД…",
    detail_original_suffix: " · ОРИГИНАЛ",
    detail_translate_prefix: "[TR] ПЕРЕВЕСТИ (",
    readme_loading: "Загрузка и разбор README (GFM + HTML5 AST)…",
    readme_empty: "Описание отсутствует для данного раздела.",
    readme_zoom: "[ УВЕЛИЧИТЬ ]",
    readme_loading_image: "⟳ Загрузка изображения",
    readme_expand_prefix: "↓ ПОКАЗАТЬ ЕЩЁ +80 (ОСТАЛОСЬ ",
    readme_expand_suffix: " БЛОКОВ)",

    settings_title: "[ НАСТРОЙКИ ]",
    settings_tokens_hint: "Токены хранятся локально в ~/.config/gitshelf/config.toml (chmod 0600)",
    settings_tab_accounts: "АККАУНТЫ И ИСТОЧНИКИ",
    settings_tab_install: "УСТАНОВКА И ОБНОВЛЕНИЯ",
    settings_tab_translate: "ПЕРЕВОД",
    settings_tab_system: "ИНТЕРФЕЙС И КЭШ",
    settings_guest: "ГОСТЬ",
    settings_verify: "ПРОВЕРИТЬ",
    settings_apply: "ПРИМЕНИТЬ",
    settings_logout: "ВЫЙТИ",
    settings_gh_desc: "Поднимает лимит API до 5 000 req/h, открывает приватные релизы и раздел «Мои звёзды».",
    settings_gh_cli_btn: "ВОЙТИ ЧЕРЕЗ GH CLI",
    settings_gh_pat_label: "PERSONAL ACCESS TOKEN (ИЛИ ENV GITHUB_TOKEN)",
    settings_gh_pat_ph: "ghp_… или github_pat_…",
    settings_gh_cid_label: "OAUTH DEVICE FLOW CLIENT ID (ОПЦИОНАЛЬНО)",
    settings_device_code_label: "КОД ПОДТВЕРЖДЕНИЯ:",
    settings_open_browser: "ОТКРЫТЬ БРАУЗЕР",
    settings_gl_title: "GITLAB (GITLAB.COM И SELF-HOSTED)",
    settings_gl_desc: "Для API нужен Personal Access Token (Preferences → Access Tokens, scope `read_api` или `api`) либо `glab auth login` — SSH-ключи работают только для git.",
    settings_gl_host_label: "СЕРВЕР GITLAB (ПУСТО = GITLAB.COM)",
    settings_gl_pat_label: "PERSONAL ACCESS TOKEN (ИЛИ ENV GITLAB_TOKEN)",
    settings_gl_cli_btn: "ВОЙТИ ЧЕРЕЗ GLAB CLI",
    settings_forge_desc: "Для API нужен Access Token (Settings → Applications → Generate Token) — SSH-ключи работают только для git. Токен снимает HTTP 429 и включает звёзды.",
    settings_forge_host_label: "СЕРВЕР FORGEJO/GITEA (ПУСТО = CODEBERG.ORG)",
    settings_forge_pat_label: "ACCESS TOKEN (ИЛИ ENV CODEBERG_TOKEN / FORGE_TOKEN)",
    settings_forge_pat_ph: "Токен из Settings → Applications",
    settings_inst_title: "УСТАНОВКА ГОТОВЫХ СБОРОК НА LINUX",
    settings_inst_desc: "GitShelf устанавливает только готовые бинарники (AppImage, Flatpak, Linux-сборки, AUR). Для проектов без сборок отображается секция «Установка» и команда из README.",
    settings_inst_desktop_title: "Авто-создание .desktop ярлыков",
    settings_inst_desktop_desc: "AppImage и GUI-приложения сразу появляются в меню запуска (с авто-поддержкой FUSE2)",
    settings_inst_symlink_title: "Симлинки CLI → ~/.local/bin",
    settings_inst_symlink_desc: "Утилиты сразу доступны из терминала по имени",
    settings_inst_hide_title: "Скрывать пакеты других дистрибутивов (.deb / .rpm на Arch)",
    settings_inst_hide_desc: "Приоритет AppImage, Flatpak и нативных Linux-сборок",
    settings_sync_title: "ФОНОВАЯ СИНХРОНИЗАЦИЯ И ОБНОВЛЕНИЯ",
    settings_sync_upd_label: "ПРОВЕРКА ОБНОВЛЕНИЙ УСТАНОВЛЕННЫХ ПРИЛОЖЕНИЙ",
    settings_sync_news_label: "ОБНОВЛЕНИЕ ЛЕНТЫ НОВЫХ РЕЛИЗОВ",
    settings_sync_off: "ВЫКЛ",
    settings_sync_15m: "15 МИН",
    settings_sync_30m: "30 МИН",
    settings_sync_60m: "60 МИН",
    settings_sync_6h: "6 ЧАСОВ",
    settings_tr_title: "ПЕРЕВОД ОПИСАНИЙ И README",
    settings_tr_desc: "Переводит текстовые блоки AST, сохраняя code-блоки и CLI-команды в оригинале. Кэшируется в SQLite.",
    settings_tr_deepl_sub: "Free / Pro ключ · точный тех. перевод",
    settings_tr_google_sub: "Быстрый пакетный перевод (без ключа или Cloud API)",
    settings_tr_libre_sub: "Open-source / свой локальный инстанс",
    settings_tr_openai_title: "OpenAI-совм. LLM",
    settings_tr_disabled_title: "Отключён",
    settings_tr_disabled_sub: "Оригинал",
    settings_tr_apikey_label: "API KEY (ХРАНИТСЯ С CHMOD 0600)",
    settings_tr_apikey_ph: "Ключ API (для Google бесплатно можно оставить пустым)",
    settings_tr_lang_label: "ЯЗЫК (RU/EN/UK/ZH…)",
    settings_tr_save: "СОХРАНИТЬ НАСТРОЙКИ",
    settings_tr_test: "ТЕСТ ПЕРЕВОДА",
    settings_tr_auto_title: "Автоперевод открытой карточки",
    settings_tr_auto_desc: "Если выкл — перевод запускается кнопкой [ПЕРЕВЕСТИ]",
    settings_tr_code_title: "Защита блоков кода и CLI-команд",
    settings_tr_code_desc: "Не отправляет fenced code blocks в переводчик",
    settings_ui_title: "ИНТЕРФЕЙС",
    settings_lang_title: "Язык интерфейса",
    settings_lang_desc: "Применяется сразу без перезапуска (АВТО берёт системную локаль, по умолчанию English)",
    settings_lang_auto: "АВТО",
    settings_cache_title: "КЭШ ДАННЫХ И ИЗОБРАЖЕНИЙ",
    settings_cache_used_prefix: "Занято на диске: ",
    settings_cache_desc: "Очищает кэш поиска, README, переводов и картинок (установленные приложения сохраняются)",
    settings_cache_clear: "ОЧИСТИТЬ ВСЁ",

    action_install: "УСТАНОВИТЬ",
    action_download: "СКАЧАТЬ",
    action_loading: "ЗАГРУЗКА…",
    action_preparing: "ПОДГОТОВКА…",
    action_no_data: "НЕТ ДАННЫХ",
    action_in_terminal: "В ТЕРМИНАЛЕ",
    action_no_linux: "НЕТ ПОД LINUX",
    badge_other_os_only: "ТОЛЬКО ДРУГИЕ ОС",
    target_enable_all_or_readme: "Вкл. «ВСЕ ПЛАТФОРМЫ» или README",
    target_follow_readme: "По инструкции из README",
    target_32bit_hint: "Могут понадобиться 32-битные библиотеки",
    toast_copied: "Скопировано в буфер обмена",
    toast_starred_hint: "Войдите в GitHub, GitLab или Codeberg в настройках, чтобы видеть ваши звёзды",
    toast_refreshing_feed: "Обновление ленты…",
    toast_refreshing_card: "Обновление карточки…",
    toast_all_up_to_date: "Все установленные приложения актуальны",
    toast_install_busy: "Уже идёт установка/скачивание — дождитесь завершения или отмените",
    toast_aur_done_hint: "После завершения нажмите «Проверить версию»",
    toast_select_translator: "Выберите провайдер перевода в настройках",
    toast_settings_saved: "Настройки сохранены",
    toast_cache_cleared: "Кэш очищен",
};

const UA_STRINGS: UiStrings = UiStrings {
    page_discover: "ОГЛЯД",
    page_new: "НОВІ РЕЛІЗИ",
    page_popular: "ПОПУЛЯРНЕ",
    page_starred: "МОЇ ЗІРКИ",
    page_installed: "ВСТАНОВЛЕНІ",

    nav_header: "// НАВІГАЦІЯ",
    nav_discover: "Огляд / Discover",
    nav_new: "Нові релізи",
    nav_popular: "Популярне",
    nav_starred: "Мої зірки",
    nav_installed: "Встановлені",
    nav_settings: "Налаштування",
    filters_header: "// ФІЛЬТРИ",
    filter_platforms: "ПЛАТФОРМИ",
    filter_all_platforms: "Усі платформи",
    filter_categories: "КАТЕГОРІЇ",
    cat_all: "Усі категорії",
    cat_ai: "ШІ та агенти",
    cat_dev: "Розробка / CLI",
    cat_privacy: "Приватність",
    cat_network: "Мережа і файли",
    cat_media: "Медіа і графіка",
    cat_games: "Ігри",
    cat_reading: "Читання й нотатки",
    cat_social: "Соцмережі",
    cat_utils: "Утиліти",
    cat_other: "Інше",
    tooltip_collapse_sidebar: "Згорнути панель",
    tooltip_expand_sidebar: "Розгорнути панель",
    profile_guest: "Гість",
    profile_accounts: "Акаунти сервісів",
    profile_guest_summary: "○ Гість · Увійти в сервіси",

    source_label: "ДЖЕРЕЛО",
    custom_server_btn: "+ Свій сервер",
    all_os_chip: "УСІ ОС",
    search_placeholder: "Пошук репозиторію або owner/repo (Enter)…",
    search_placeholder_aur: "Пошук пакетів AUR (Enter)…",
    search_placeholder_flathub: "Пошук застосунків Flathub…",
    tooltip_refresh: "Оновити каталог",
    view_grid: "ПЛИТКИ",
    view_list: "СПИСОК",
    votes_prefix: "Голоси: ",
    col_app: "ЗАСТОСУНОК",
    col_description: "ОПИС",
    col_format: "ФОРМАТ",
    col_version: "ВЕРСІЯ",
    col_rating: "РЕЙТИНГ",
    col_action: "ДІЯ",
    rail_header: "// КАТАЛОГ (1 КОЛОНКА)",
    feed_loading_compact: "⟳ ЗАВАНТАЖЕННЯ…",
    feed_loading_more: "⟳ ЗАВАНТАЖЕННЯ НАСТУПНИХ ПРОЄКТІВ…",
    feed_retry: "[ ↻ ПОВТОРИТИ ]",
    feed_load_more_compact: "[ ↓ ЗАВАНТАЖИТИ ЩЕ ]",
    feed_load_more_prefix: "[ ↓ ЗАВАНТАЖИТИ ЩЕ ПРОЄКТІВ · ПОКАЗАНО ",
    feed_all_compact_prefix: "— УСІ ПРОЄКТИ (",
    feed_all_loaded_prefix: "— УСІ ДОСТУПНІ ПРОЄКТИ ЗАВАНТАЖЕНО (",
    feed_empty: "Нічого не знайдено. Натисніть Enter для пошуку.",
    feed_loading_apps: "⟳ Завантаження застосунків…",
    feed_load_failed: "Не вдалося завантажити каталог.",

    notif_title: "СПОВІЩЕННЯ ТА ОНОВЛЕННЯ",
    notif_updates_prefix: "Доступно оновлень: ",
    notif_up_to_date: "Усі застосунки актуальні",
    notif_open: "ВІДКРИТИ",
    notif_new_prefix: "Нових релізів: ",
    notif_no_new: "Нових релізів немає",
    notif_view: "ПЕРЕГЛЯНУТИ",
    notif_check: "↻ ПЕРЕВІРИТИ",
    notif_never_checked: "Ще не перевірялося",
    lightbox_close: "✕ ЗАКРИТИ (ESC)",

    detail_project_link: "↗ ПРОЄКТ",
    detail_updated_prefix: " · Оновлено: ",
    detail_platforms_label: "ПЛАТФОРМИ:",
    detail_aur_warning: "Пакети AUR підтримує спільнота. Перевірте PKGBUILD і підтвердьте збірку в терміналі.",
    detail_aur_check_version: "Перевірити версію",
    detail_channel_stable: "СТАБІЛЬНА",
    detail_channel_all: "УСІ",
    detail_installed_prefix: "● ВСТАНОВЛЕНО: ",
    detail_all_platforms_on: "[x] УСІ ПЛАТФОРМИ",
    detail_all_platforms_off: "[ ] УСІ ПЛАТФОРМИ",
    detail_asset_header_all: "ФАЙЛ РЕЛІЗУ (УСІ ПЛАТФОРМИ)",
    detail_version_label: "ВЕРСІЯ",
    detail_action_label: "ДІЯ",
    detail_install_readme: "≡ ВСТАНОВЛЕННЯ (README)",
    detail_update_btn: "↑ ОНОВИТИ",
    detail_open_btn: "▶ ВІДКРИТИ",
    detail_uninstall_btn: "ВИДАЛИТИ",
    detail_source_only_banner: "ГОТОВИХ БІНАРНИКІВ ДЛЯ LINUX НЕМАЄ · ВСТАНОВЛЕННЯ ЗА README",
    detail_open_install_section: "ВІДКРИТИ РОЗДІЛ «ВСТАНОВЛЕННЯ»",
    detail_copy_btn: "КОПІЮВАТИ",
    detail_stat_stars: "ЗІРКИ",
    detail_stat_forks: "ФОРКИ",
    detail_stat_target: "ЦІЛЬ ВСТАНОВЛЕННЯ",
    detail_aur_info: "ВІДОМОСТІ ПРО ПАКЕТ",
    detail_tab_overview: "ОГЛЯД",
    detail_tab_install: "ВСТАНОВЛЕННЯ",
    detail_tab_changelog: "ЗМІНИ",
    detail_tab_full: "ПОВНИЙ README",
    detail_translating: "ПЕРЕКЛАД…",
    detail_original_suffix: " · ОРИГІНАЛ",
    detail_translate_prefix: "[TR] ПЕРЕКЛАСТИ (",
    readme_loading: "Завантаження та розбір README (GFM + HTML5 AST)…",
    readme_empty: "Опис відсутній для цього розділу.",
    readme_zoom: "[ ЗБІЛЬШИТИ ]",
    readme_loading_image: "⟳ Завантаження зображення",
    readme_expand_prefix: "↓ ПОКАЗАТИ ЩЕ +80 (ЗАЛИШИЛОСЬ ",
    readme_expand_suffix: " БЛОКІВ)",

    settings_title: "[ НАЛАШТУВАННЯ ]",
    settings_tokens_hint: "Токени зберігаються локально в ~/.config/gitshelf/config.toml (chmod 0600)",
    settings_tab_accounts: "АКАУНТИ ТА ДЖЕРЕЛА",
    settings_tab_install: "ВСТАНОВЛЕННЯ Й ОНОВЛЕННЯ",
    settings_tab_translate: "ПЕРЕКЛАД",
    settings_tab_system: "ІНТЕРФЕЙС І КЕШ",
    settings_guest: "ГІСТЬ",
    settings_verify: "ПЕРЕВІРИТИ",
    settings_apply: "ЗАСТОСУВАТИ",
    settings_logout: "ВИЙТИ",
    settings_gh_desc: "Підвищує ліміт API до 5 000 req/h, відкриває приватні релізи та розділ «Мої зірки».",
    settings_gh_cli_btn: "УВІЙТИ ЧЕРЕЗ GH CLI",
    settings_gh_pat_label: "PERSONAL ACCESS TOKEN (АБО ENV GITHUB_TOKEN)",
    settings_gh_pat_ph: "ghp_… або github_pat_…",
    settings_gh_cid_label: "OAUTH DEVICE FLOW CLIENT ID (ОПЦІЙНО)",
    settings_device_code_label: "КОД ПІДТВЕРДЖЕННЯ:",
    settings_open_browser: "ВІДКРИТИ БРАУЗЕР",
    settings_gl_title: "GITLAB (GITLAB.COM І SELF-HOSTED)",
    settings_gl_desc: "Для API потрібен Personal Access Token (Preferences → Access Tokens, scope `read_api` або `api`) чи `glab auth login` — SSH-ключі працюють лише для git.",
    settings_gl_host_label: "СЕРВЕР GITLAB (ПУСТО = GITLAB.COM)",
    settings_gl_pat_label: "PERSONAL ACCESS TOKEN (АБО ENV GITLAB_TOKEN)",
    settings_gl_cli_btn: "УВІЙТИ ЧЕРЕЗ GLAB CLI",
    settings_forge_desc: "Для API потрібен Access Token (Settings → Applications → Generate Token) — SSH-ключі працюють лише для git. Знімає HTTP 429 і вмикає зірки.",
    settings_forge_host_label: "СЕРВЕР FORGEJO/GITEA (ПУСТО = CODEBERG.ORG)",
    settings_forge_pat_label: "ACCESS TOKEN (АБО ENV CODEBERG_TOKEN / FORGE_TOKEN)",
    settings_forge_pat_ph: "Токен із Settings → Applications",
    settings_inst_title: "ВСТАНОВЛЕННЯ ГОТОВИХ ЗБІРОК НА LINUX",
    settings_inst_desc: "GitShelf встановлює готові бінарники (AppImage, Flatpak, Linux-архіви, AUR). Для проєктів без збірок показується інструкція з README.",
    settings_inst_desktop_title: "Автостворення .desktop ярликів",
    settings_inst_desktop_desc: "AppImage і GUI-застосунки одразу з'являються в меню запуску (з підтримкою FUSE2)",
    settings_inst_symlink_title: "Симлінки CLI → ~/.local/bin",
    settings_inst_symlink_desc: "Утиліти одразу доступні з термінала за назвою",
    settings_inst_hide_title: "Приховувати пакети інших дистрибутивів (.deb / .rpm на Arch)",
    settings_inst_hide_desc: "Пріоритет AppImage, Flatpak та нативних Linux-збірок",
    settings_sync_title: "ФОНОВА СИНХРОНІЗАЦІЯ ТА ОНОВЛЕННЯ",
    settings_sync_upd_label: "ПЕРЕВІРКА ОНОВЛЕНЬ ВСТАНОВЛЕНИХ ЗАСТОСУНКІВ",
    settings_sync_news_label: "ОНОВЛЕННЯ СТРІЧКИ НОВИХ РЕЛІЗІВ",
    settings_sync_off: "ВИМК",
    settings_sync_15m: "15 ХВ",
    settings_sync_30m: "30 ХВ",
    settings_sync_60m: "60 ХВ",
    settings_sync_6h: "6 ГОД",
    settings_tr_title: "ПЕРЕКЛАД ОПИСІВ І README",
    settings_tr_desc: "Перекладає текстові блоки AST, зберігаючи code-блоки та CLI-команди без змін. Кешується в SQLite.",
    settings_tr_deepl_sub: "Free / Pro ключ · точний тех. переклад",
    settings_tr_google_sub: "Швидкий пакетний переклад (без ключа або Cloud API)",
    settings_tr_libre_sub: "Open-source / власний локальний інстанс",
    settings_tr_openai_title: "OpenAI-сум. LLM",
    settings_tr_disabled_title: "Вимкнено",
    settings_tr_disabled_sub: "Оригінал",
    settings_tr_apikey_label: "API KEY (ЗБЕРІГАЄТЬСЯ З CHMOD 0600)",
    settings_tr_apikey_ph: "Ключ API (для безкоштовного Google можна залишити порожнім)",
    settings_tr_lang_label: "МОВА (UK/EN/RU/ZH…)",
    settings_tr_save: "ЗБЕРЕГТИ НАЛАШТУВАННЯ",
    settings_tr_test: "ТЕСТ ПЕРЕКЛАДУ",
    settings_tr_auto_title: "Автопереклад відкритої картки",
    settings_tr_auto_desc: "Якщо вимк — переклад запускається кнопкою [ПЕРЕКЛАСТИ]",
    settings_tr_code_title: "Захист блоків коду й CLI-команд",
    settings_tr_code_desc: "Не надсилає fenced code blocks у перекладач",
    settings_ui_title: "ІНТЕРФЕЙС",
    settings_lang_title: "Мова інтерфейсу",
    settings_lang_desc: "Застосовується миттєво без перезапуску (АВТО бере системну локаль, за замовчуванням English)",
    settings_lang_auto: "АВТО",
    settings_cache_title: "КЕШ ДАНИХ І ЗОБРАЖЕНЬ",
    settings_cache_used_prefix: "Зайнято на диску: ",
    settings_cache_desc: "Очищає кеш пошуку, README, перекладів та зображень (встановлені застосунки зберігаються)",
    settings_cache_clear: "ОЧИСТИТИ ВСЕ",

    action_install: "ВСТАНОВИТИ",
    action_download: "ЗАВАНТАЖИТИ",
    action_loading: "ЗАВАНТАЖЕННЯ…",
    action_preparing: "ПІДГОТОВКА…",
    action_no_data: "НЕМАЄ ДАНИХ",
    action_in_terminal: "У ТЕРМІНАЛІ",
    action_no_linux: "НЕМАЄ ПІД LINUX",
    badge_other_os_only: "ЛИШЕ ІНШІ ОС",
    target_enable_all_or_readme: "Увімкніть «УСІ ПЛАТФОРМИ» або README",
    target_follow_readme: "За інструкцією з README",
    target_32bit_hint: "Можуть знадобитися 32-бітні бібліотеки",
    toast_copied: "Скопійовано в буфер обміну",
    toast_starred_hint: "Увійдіть у GitHub, GitLab або Codeberg у налаштуваннях, щоб бачити ваші зірки",
    toast_refreshing_feed: "Оновлення стрічки…",
    toast_refreshing_card: "Оновлення картки…",
    toast_all_up_to_date: "Усі встановлені застосунки актуальні",
    toast_install_busy: "Уже триває встановлення/завантаження — дочекайтеся або скасуйте",
    toast_aur_done_hint: "Після завершення натисніть «Перевірити версію»",
    toast_select_translator: "Оберіть провайдера перекладу в налаштуваннях",
    toast_settings_saved: "Налаштування збережено",
    toast_cache_cleared: "Кеш очищено",
};

const ZH_STRINGS: UiStrings = UiStrings {
    page_discover: "发现",
    page_new: "最新发布",
    page_popular: "热门应用",
    page_starred: "我的星标",
    page_installed: "已安装",

    nav_header: "// 导航",
    nav_discover: "发现",
    nav_new: "最新发布",
    nav_popular: "热门应用",
    nav_starred: "我的星标",
    nav_installed: "已安装",
    nav_settings: "设置",
    filters_header: "// 筛选",
    filter_platforms: "平台",
    filter_all_platforms: "全部平台",
    filter_categories: "分类",
    cat_all: "全部分类",
    cat_ai: "AI 与智能体",
    cat_dev: "开发 / CLI",
    cat_privacy: "隐私安全",
    cat_network: "网络与文件",
    cat_media: "影音与图形",
    cat_games: "游戏",
    cat_reading: "阅读与笔记",
    cat_social: "社交与聊天",
    cat_utils: "实用工具",
    cat_other: "其他",
    tooltip_collapse_sidebar: "收起侧边栏",
    tooltip_expand_sidebar: "展开侧边栏",
    profile_guest: "访客",
    profile_accounts: "服务账号",
    profile_guest_summary: "○ 访客 · 登录服务",

    source_label: "来源",
    custom_server_btn: "+ 自定义服务器",
    all_os_chip: "全部系统",
    search_placeholder: "搜索仓库或 owner/repo（回车）…",
    search_placeholder_aur: "搜索 AUR 软件包（回车）…",
    search_placeholder_flathub: "搜索 Flathub 应用…",
    tooltip_refresh: "刷新目录",
    view_grid: "网格",
    view_list: "列表",
    votes_prefix: "投票：",
    col_app: "应用",
    col_description: "简介",
    col_format: "格式",
    col_version: "版本",
    col_rating: "热度",
    col_action: "操作",
    rail_header: "// 目录（单列）",
    feed_loading_compact: "⟳ 加载中…",
    feed_loading_more: "⟳ 正在加载更多项目…",
    feed_retry: "[ ↻ 重试 ]",
    feed_load_more_compact: "[ ↓ 加载更多 ]",
    feed_load_more_prefix: "[ ↓ 加载更多项目 · 已显示 ",
    feed_all_compact_prefix: "— 全部项目（",
    feed_all_loaded_prefix: "— 已加载全部可用项目（",
    feed_empty: "未找到结果。按回车键进行搜索。",
    feed_loading_apps: "⟳ 正在加载应用…",
    feed_load_failed: "目录加载失败。",

    notif_title: "通知与更新",
    notif_updates_prefix: "可用更新：",
    notif_up_to_date: "所有已安装应用均为最新",
    notif_open: "查看",
    notif_new_prefix: "新发布：",
    notif_no_new: "暂无新发布",
    notif_view: "浏览",
    notif_check: "↻ 检查",
    notif_never_checked: "尚未检查",
    lightbox_close: "✕ 关闭 (ESC)",

    detail_project_link: "↗ 项目主页",
    detail_updated_prefix: " · 更新：",
    detail_platforms_label: "支持平台：",
    detail_aur_warning: "AUR 软件包由社区维护，请在终端中检查 PKGBUILD 后确认构建。",
    detail_aur_check_version: "检查版本",
    detail_channel_stable: "稳定版",
    detail_channel_all: "全部",
    detail_installed_prefix: "● 已安装：",
    detail_all_platforms_on: "[x] 全部平台",
    detail_all_platforms_off: "[ ] 全部平台",
    detail_asset_header_all: "发布文件（全部平台）",
    detail_version_label: "版本",
    detail_action_label: "操作",
    detail_install_readme: "≡ 按 README 安装",
    detail_update_btn: "↑ 更新",
    detail_open_btn: "▶ 打开",
    detail_uninstall_btn: "卸载",
    detail_source_only_banner: "无 Linux 预编译包 · 请参考 README 安装指南",
    detail_open_install_section: "打开安装说明",
    detail_copy_btn: "复制",
    detail_stat_stars: "星标",
    detail_stat_forks: "复刻",
    detail_stat_target: "安装位置",
    detail_aur_info: "软件包信息",
    detail_tab_overview: "概览",
    detail_tab_install: "安装",
    detail_tab_changelog: "更新日志",
    detail_tab_full: "完整 README",
    detail_translating: "翻译中…",
    detail_original_suffix: " · 原文",
    detail_translate_prefix: "[TR] 翻译 (",
    readme_loading: "正在加载并解析 README（GFM + HTML5 AST）…",
    readme_empty: "该部分暂无内容。",
    readme_zoom: "[ 放大 ]",
    readme_loading_image: "⟳ 正在加载图片",
    readme_expand_prefix: "↓ 加载更多 +80（剩余 ",
    readme_expand_suffix: " 个区块）",

    settings_title: "[ 设置 ]",
    settings_tokens_hint: "令牌仅保存在本地 ~/.config/gitshelf/config.toml (chmod 0600)",
    settings_tab_accounts: "账号与来源",
    settings_tab_install: "安装与同步",
    settings_tab_translate: "翻译",
    settings_tab_system: "界面与缓存",
    settings_guest: "访客",
    settings_verify: "验证",
    settings_apply: "应用",
    settings_logout: "退出登录",
    settings_gh_desc: "将 API 限额提升至 5,000 次/小时，解锁私有发布与“我的星标”。",
    settings_gh_cli_btn: "通过 GH CLI 登录",
    settings_gh_pat_label: "PERSONAL ACCESS TOKEN（或 GITHUB_TOKEN 环境变量）",
    settings_gh_pat_ph: "ghp_… 或 github_pat_…",
    settings_gh_cid_label: "OAUTH DEVICE FLOW CLIENT ID（可选）",
    settings_device_code_label: "验证码：",
    settings_open_browser: "打开浏览器",
    settings_gl_title: "GITLAB（GITLAB.COM 与自建）",
    settings_gl_desc: "API 登录需要 Personal Access Token（Preferences → Access Tokens，权限 `read_api` 或 `api`）或 `glab auth login` —— SSH 密钥仅用于 git。",
    settings_gl_host_label: "GITLAB 服务器（留空 = GITLAB.COM）",
    settings_gl_pat_label: "PERSONAL ACCESS TOKEN（或 GITLAB_TOKEN 环境变量）",
    settings_gl_cli_btn: "通过 GLAB CLI 登录",
    settings_forge_desc: "API 登录需要 Access Token（Settings → Applications → Generate Token）—— SSH 密钥仅用于 git。可避免 HTTP 429 并开启星标。",
    settings_forge_host_label: "FORGEJO/GITEA 服务器（留空 = CODEBERG.ORG）",
    settings_forge_pat_label: "ACCESS TOKEN（或 CODEBERG_TOKEN / FORGE_TOKEN）",
    settings_forge_pat_ph: "来自 Settings → Applications 的令牌",
    settings_inst_title: "LINUX 预编译包安装",
    settings_inst_desc: "GitShelf 仅安装预编译二进制文件（AppImage、Flatpak、压缩包、AUR）。无预编译包的项目会显示 README 安装指南。",
    settings_inst_desktop_title: "自动创建 .desktop 快捷方式",
    settings_inst_desktop_desc: "AppImage 和桌面应用自动出现在应用启动器中（支持 FUSE2 回退）",
    settings_inst_symlink_title: "创建 CLI 符号链接 → ~/.local/bin",
    settings_inst_symlink_desc: "安装后的命令行工具可直接在终端运行",
    settings_inst_hide_title: "隐藏其他发行版包（Arch 上隐藏 .deb / .rpm）",
    settings_inst_hide_desc: "优先显示 AppImage、Flatpak 和原生 Linux 构建",
    settings_sync_title: "后台同步与更新检查",
    settings_sync_upd_label: "已安装应用更新检查间隔",
    settings_sync_news_label: "最新发布动态刷新间隔",
    settings_sync_off: "关闭",
    settings_sync_15m: "15 分钟",
    settings_sync_30m: "30 分钟",
    settings_sync_60m: "60 分钟",
    settings_sync_6h: "6 小时",
    settings_tr_title: "简介与 README 翻译",
    settings_tr_desc: "按 AST 文本块翻译，自动保留代码块和 CLI 命令，并缓存至 SQLite。",
    settings_tr_deepl_sub: "Free / Pro 密钥 · 高质量技术翻译",
    settings_tr_google_sub: "快速批量翻译（免费接口或 Cloud API）",
    settings_tr_libre_sub: "开源 / 自建实例",
    settings_tr_openai_title: "OpenAI 兼容 LLM",
    settings_tr_disabled_title: "已禁用",
    settings_tr_disabled_sub: "仅原文",
    settings_tr_apikey_label: "API KEY（本地 CHMOD 0600 保存）",
    settings_tr_apikey_ph: "API 密钥（免费 Google 翻译可留空）",
    settings_tr_lang_label: "目标语言（ZH/EN/RU…）",
    settings_tr_save: "保存设置",
    settings_tr_test: "测试翻译",
    settings_tr_auto_title: "打开卡片时自动翻译",
    settings_tr_auto_desc: "关闭后可在应用详情页手动点击 [翻译]",
    settings_tr_code_title: "保护代码块与 CLI 命令",
    settings_tr_code_desc: "不将代码块发送到翻译服务",
    settings_ui_title: "界面",
    settings_lang_title: "界面语言",
    settings_lang_desc: "即时生效无需重启（自动模式跟随系统语言，其余默认 English）",
    settings_lang_auto: "自动",
    settings_cache_title: "数据与图片缓存",
    settings_cache_used_prefix: "磁盘占用：",
    settings_cache_desc: "清理搜索、README、翻译和图片缓存（保留已安装应用）",
    settings_cache_clear: "清空全部",

    action_install: "安装",
    action_download: "下载",
    action_loading: "加载中…",
    action_preparing: "准备中…",
    action_no_data: "无数据",
    action_in_terminal: "终端运行中",
    action_no_linux: "无 Linux 版本",
    badge_other_os_only: "仅其他系统",
    target_enable_all_or_readme: "请开启“全部平台”或查看 README",
    target_follow_readme: "请按 README 说明安装",
    target_32bit_hint: "可能需要 32 位运行库",
    toast_copied: "已复制到剪贴板",
    toast_starred_hint: "请在设置中登录 GitHub、GitLab 或 Codeberg 以查看星标",
    toast_refreshing_feed: "正在刷新目录…",
    toast_refreshing_card: "正在刷新详情…",
    toast_all_up_to_date: "所有已安装应用均为最新",
    toast_install_busy: "已有安装/下载任务进行中，请等待完成或先取消",
    toast_aur_done_hint: "终端命令完成后请点击“检查版本”",
    toast_select_translator: "请先在设置中选择翻译服务",
    toast_settings_saved: "设置已保存",
    toast_cache_cleared: "缓存已清空",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_detection_and_pref_parsing() {
        assert_eq!(Lang::from_locale_str("en_US.UTF-8"), Lang::En);
        assert_eq!(Lang::from_locale_str("de_DE.UTF-8"), Lang::En);
        assert_eq!(Lang::from_locale_str("C"), Lang::En);
        assert_eq!(Lang::from_locale_str("ru_RU.UTF-8"), Lang::Ru);
        assert_eq!(Lang::from_locale_str("uk_UA.UTF-8"), Lang::Ua);
        assert_eq!(Lang::from_locale_str("zh_CN.UTF-8"), Lang::Zh);

        assert_eq!(LangPref::parse("auto"), LangPref::Auto);
        assert_eq!(LangPref::parse("en"), LangPref::Fixed(Lang::En));
        assert_eq!(LangPref::parse("us"), LangPref::Fixed(Lang::En));
        assert_eq!(LangPref::parse("ru"), LangPref::Fixed(Lang::Ru));
        assert_eq!(LangPref::parse("ua"), LangPref::Fixed(Lang::Ua));
        assert_eq!(LangPref::parse("uk"), LangPref::Fixed(Lang::Ua));
        assert_eq!(LangPref::parse("zh"), LangPref::Fixed(Lang::Zh));
        assert_eq!(Lang::Ua.translation_target_code(), "uk");
    }

    #[test]
    fn all_dictionaries_are_populated() {
        for lang in [Lang::En, Lang::Ru, Lang::Ua, Lang::Zh] {
            let s = lang.ui();
            assert!(!s.nav_discover.is_empty());
            assert!(!s.settings_lang_title.is_empty());
            assert!(!s.toast_all_up_to_date.is_empty());
            assert!(!lang.page_title("discover", "").is_empty());
            assert!(!lang.format_relative_date("2026-01-01T00:00:00Z").is_empty());
        }
    }

    #[test]
    fn os_install_strings_differ_by_os_and_are_populated_in_all_languages() {
        use crate::asset_ranker::{HostOs, LinuxDistro};

        for lang in [Lang::En, Lang::Ru, Lang::Ua, Lang::Zh] {
            let ui = lang.ui();
            for os in [
                HostOs::Linux(LinuxDistro::Arch),
                HostOs::MacOs,
                HostOs::Windows,
            ] {
                let s = lang.os_install_strings(&os);
                let fields = [
                    s.tokens_hint,
                    s.inst_title,
                    s.inst_desc,
                    s.desktop_title,
                    s.desktop_desc,
                    s.symlink_title,
                    s.symlink_desc,
                    s.source_only_banner,
                ];
                for field in fields {
                    assert!(!field.is_empty(), "empty field for {lang:?} / {os:?}");
                }
                match os {
                    HostOs::Linux(_) => {
                        assert_eq!(s.tokens_hint, ui.settings_tokens_hint);
                        assert_eq!(s.inst_title, ui.settings_inst_title);
                        assert_eq!(s.inst_desc, ui.settings_inst_desc);
                        assert_eq!(s.desktop_title, ui.settings_inst_desktop_title);
                        assert_eq!(s.desktop_desc, ui.settings_inst_desktop_desc);
                        assert_eq!(s.symlink_title, ui.settings_inst_symlink_title);
                        assert_eq!(s.symlink_desc, ui.settings_inst_symlink_desc);
                        assert_eq!(s.source_only_banner, ui.detail_source_only_banner);
                    }
                    HostOs::MacOs => {
                        let joined = fields.join(" ");
                        assert!(
                            joined.contains("Applications") && joined.contains(".app"),
                            "macOS strings missing Applications/.app for {lang:?}: {joined}"
                        );
                        assert!(
                            !joined.contains(".desktop") && !joined.contains("FUSE2"),
                            "macOS strings contain Linux text for {lang:?}: {joined}"
                        );
                    }
                    HostOs::Windows => {
                        let joined = fields.join(" ");
                        assert!(
                            joined.contains("Start Menu")
                                || joined.contains("Пуск")
                                || joined.contains("开始菜单"),
                            "Windows strings missing Start Menu term for {lang:?}: {joined}"
                        );
                        assert!(
                            joined.contains("GitShelf"),
                            "Windows strings missing GitShelf for {lang:?}: {joined}"
                        );
                        assert!(
                            joined.contains("%APPDATA%") && joined.contains("%LOCALAPPDATA%"),
                            "Windows strings missing %APPDATA%/%LOCALAPPDATA% for {lang:?}: {joined}"
                        );
                        assert!(
                            !joined.to_ascii_lowercase().contains("chmod 0600")
                                && !joined.contains(".desktop"),
                            "Windows strings contain POSIX text for {lang:?}: {joined}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn format_no_host_build_reflects_os() {
        use crate::asset_ranker::{HostEnv, LinuxDistro};

        assert_eq!(
            Lang::En.format_no_host_build(&HostEnv::macos("aarch64")),
            "NO MACOS BUILD"
        );
        assert_eq!(
            Lang::En.format_no_host_build(&HostEnv::windows("x86_64")),
            "NO WINDOWS BUILD"
        );
        assert_eq!(
            Lang::En.format_no_host_build(&HostEnv::linux(LinuxDistro::Arch, "x86_64")),
            "NO LINUX BUILD"
        );

        assert_eq!(
            Lang::Ru.format_no_host_build(&HostEnv::macos("aarch64")),
            "НЕТ ПОД MACOS"
        );
        assert_eq!(
            Lang::Ru.format_no_host_build(&HostEnv::windows("x86_64")),
            "НЕТ ПОД WINDOWS"
        );
        assert_eq!(
            Lang::Ru.format_no_host_build(&HostEnv::linux(LinuxDistro::Arch, "x86_64")),
            "НЕТ ПОД LINUX"
        );

        assert_eq!(
            Lang::Ua.format_no_host_build(&HostEnv::macos("aarch64")),
            "НЕМАЄ ПІД MACOS"
        );
        assert_eq!(
            Lang::Ua.format_no_host_build(&HostEnv::windows("x86_64")),
            "НЕМАЄ ПІД WINDOWS"
        );
        assert_eq!(
            Lang::Ua.format_no_host_build(&HostEnv::linux(LinuxDistro::Arch, "x86_64")),
            "НЕМАЄ ПІД LINUX"
        );

        assert_eq!(
            Lang::Zh.format_no_host_build(&HostEnv::macos("aarch64")),
            "无 macOS 版本"
        );
        assert_eq!(
            Lang::Zh.format_no_host_build(&HostEnv::windows("x86_64")),
            "无 Windows 版本"
        );
        assert_eq!(
            Lang::Zh.format_no_host_build(&HostEnv::linux(LinuxDistro::Arch, "x86_64")),
            "无 Linux 版本"
        );
    }
}
