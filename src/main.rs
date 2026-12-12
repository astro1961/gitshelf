use anyhow::Result;
use omastore::asset_ranker::{HostEnv, rank_assets};
use omastore::catalog::{CatalogFilter, filter_catalog, load_seed_catalog};
use omastore::config::{AppConfig, TranslateProviderKind};
use omastore::db::StoreDb;
use omastore::github::GitHubClient;
use omastore::image_cache::ImageCache;
use omastore::installer::{AppInstaller, InstallPaths};
use omastore::models::{
    AppSummary, AssetKind, InstalledApp, RankedAsset, ReadmeBlock, ReadmeBlockKind, ReadmeDocument,
    ReleaseInfo, format_bytes, format_compact_count, format_relative_date,
};
use omastore::readme_parser::{RepoContext, parse_readme};
use omastore::theme::{OmarchyTheme, spawn_theme_watcher};
use omastore::translate::TranslateEngine;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

slint::include_modules!();

struct AppState {
    config: AppConfig,
    host: HostEnv,
    seed_apps: Vec<AppSummary>,
    live_search_apps: Option<Vec<AppSummary>>,
    starred_apps: Vec<AppSummary>,
    installed_map: HashMap<String, InstalledApp>,
    filter: CatalogFilter,

    // Currently opened app detail state
    current_app: Option<AppSummary>,
    releases: Vec<ReleaseInfo>,
    channel: String, // stable | prerelease | all
    filtered_releases: Vec<ReleaseInfo>,
    selected_release_idx: usize,
    ranked_assets: Vec<RankedAsset>,
    selected_asset_idx: usize,

    readme_doc: ReadmeDocument,
    changelog_blocks: Vec<ReadmeBlock>,
    readme_tab: String, // overview | changelog | full
    translated: bool,
    translated_blocks: Option<Vec<ReadmeBlock>>,
    active_cancel: Option<CancellationToken>,
    device_verification_uri: String,
    is_light_theme: bool,
}

impl AppState {
    fn new(config: AppConfig, installed: Vec<InstalledApp>, is_light_theme: bool) -> Self {
        let seed_apps = load_seed_catalog();
        let installed_map = installed
            .into_iter()
            .map(|a| (a.full_name.to_lowercase(), a))
            .collect();
        Self {
            config,
            host: HostEnv::detect(),
            seed_apps,
            live_search_apps: None,
            starred_apps: Vec::new(),
            installed_map,
            filter: CatalogFilter::default(),
            current_app: None,
            releases: Vec::new(),
            channel: "stable".into(),
            filtered_releases: Vec::new(),
            selected_release_idx: 0,
            ranked_assets: Vec::new(),
            selected_asset_idx: 0,
            readme_doc: ReadmeDocument::default(),
            changelog_blocks: Vec::new(),
            readme_tab: "overview".into(),
            translated: false,
            translated_blocks: None,
            active_cancel: None,
            device_verification_uri: String::new(),
            is_light_theme,
        }
    }

    fn visible_apps(&self) -> Vec<AppSummary> {
        match self.filter.nav_section.as_str() {
            "starred" => filter_catalog(&self.starred_apps, &self.filter),
            "installed" => {
                let mut list: Vec<AppSummary> = self
                    .installed_map
                    .values()
                    .map(|inst| {
                        if let Some(seed) = self
                            .seed_apps
                            .iter()
                            .find(|s| s.full_name().eq_ignore_ascii_case(&inst.full_name))
                        {
                            seed.clone()
                        } else {
                            let (owner, repo) = inst
                                .full_name
                                .split_once('/')
                                .unwrap_or(("local", &inst.name));
                            AppSummary {
                                owner: owner.into(),
                                repo: repo.into(),
                                name: inst.name.clone(),
                                description: format!("Установлено: {}", inst.exec_path),
                                category: "utils".into(),
                                platforms: vec!["linux".into()],
                                stars: 0,
                                forks: 0,
                                open_issues: 0,
                                downloads: 0,
                                latest_version: inst.version.clone(),
                                best_format: inst.install_kind.clone(),
                                license: "OSS".into(),
                                pushed_at: inst.installed_at.clone(),
                                default_branch: "main".into(),
                                is_new: false,
                                avatar_url: String::new(),
                            }
                        }
                    })
                    .collect();
                list.sort_by_key(|a| a.name.to_lowercase());
                list
            }
            _ => {
                if let Some(ref live) = self.live_search_apps {
                    live.clone()
                } else {
                    filter_catalog(&self.seed_apps, &self.filter)
                }
            }
        }
    }

    fn active_raw_blocks(&self) -> &[ReadmeBlock] {
        match self.readme_tab.as_str() {
            "changelog" => &self.changelog_blocks,
            "full" => &self.readme_doc.full_blocks,
            _ => &self.readme_doc.overview_blocks,
        }
    }

    fn find_app(&self, full_name: &str) -> Option<AppSummary> {
        if let Some(ref live) = self.live_search_apps
            && let Some(a) = live
                .iter()
                .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
        {
            return Some(a.clone());
        }
        if let Some(a) = self
            .starred_apps
            .iter()
            .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
        {
            return Some(a.clone());
        }
        self.seed_apps
            .iter()
            .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
            .cloned()
    }
}

fn apply_theme_to_window(win: &MainWindow, theme: &OmarchyTheme) {
    let p = win.global::<Palette>();
    p.set_theme_name(theme.name.clone().into());
    p.set_is_light(theme.is_light);
    p.set_bg(theme.background.to_slint_color());
    p.set_dark_bg(theme.dark_background.to_slint_color());
    p.set_darker_bg(theme.darker_background.to_slint_color());
    p.set_lighter_bg(theme.lighter_background.to_slint_color());
    p.set_selection(theme.selection.to_slint_color());
    p.set_muted(theme.muted.to_slint_color());
    p.set_fg(theme.foreground.to_slint_color());
    p.set_dark_fg(theme.dark_foreground.to_slint_color());
    p.set_bright_fg(theme.bright_foreground.to_slint_color());
    p.set_accent(theme.accent.to_slint_color());
    p.set_accent_fg(theme.accent_foreground.to_slint_color());
    p.set_green(theme.green.to_slint_color());
    p.set_yellow(theme.yellow.to_slint_color());
    p.set_cyan(theme.cyan.to_slint_color());
    p.set_magenta(theme.magenta.to_slint_color());
    p.set_red(theme.red.to_slint_color());
}

fn to_ui_app_item(app: &AppSummary, idx: usize, installed: Option<&InstalledApp>) -> UiAppItem {
    UiAppItem {
        full_name: app.full_name().into(),
        owner: app.owner.clone().into(),
        name: app.name.clone().into(),
        initials: app.initials().into(),
        description: app.description.clone().into(),
        category: app.category.clone().into(),
        stars_text: format_compact_count(app.stars).into(),
        downloads_text: if app.downloads > 0 {
            format_compact_count(app.downloads).into()
        } else {
            "—".into()
        },
        version: if app.latest_version.is_empty() {
            "latest".into()
        } else {
            app.latest_version.clone().into()
        },
        format_tag: app.best_format.clone().into(),
        installed: installed.is_some(),
        has_update: installed.map(|i| i.has_update()).unwrap_or(false),
        accent_index: (idx % 6) as i32,
    }
}

fn to_ui_readme_blocks(blocks: &[ReadmeBlock]) -> ModelRc<UiReadmeBlock> {
    let items: Vec<UiReadmeBlock> = blocks
        .iter()
        .map(|b| {
            let kind = match b.kind {
                ReadmeBlockKind::Heading => "heading",
                ReadmeBlockKind::Paragraph => "paragraph",
                ReadmeBlockKind::CodeBlock => "code",
                ReadmeBlockKind::Callout => "callout",
                ReadmeBlockKind::Blockquote => "quote",
                ReadmeBlockKind::ListItem => "list",
                ReadmeBlockKind::TableRow => "table",
                ReadmeBlockKind::Details => "details",
                ReadmeBlockKind::Image => "image",
                ReadmeBlockKind::BadgeStrip => "badge",
                ReadmeBlockKind::HorizontalRule => "hr",
            };
            UiReadmeBlock {
                kind: kind.into(),
                level: b.level,
                text: b.text.clone().into(),
                secondary: b.secondary.clone().into(),
                url: b.url.clone().into(),
                checked: b.checked,
                expanded: false,
            }
        })
        .collect();
    ModelRc::from(Rc::new(VecModel::from(items)))
}

fn refresh_catalog_ui(win: &MainWindow, state: &AppState) {
    let apps = state.visible_apps();
    let items: Vec<UiAppItem> = apps
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let inst = state.installed_map.get(&a.full_name().to_lowercase());
            to_ui_app_item(a, i, inst)
        })
        .collect();
    win.set_catalog_items(ModelRc::from(Rc::new(VecModel::from(items))));

    let new_cnt = state.seed_apps.iter().filter(|a| a.is_new).count() as i32;
    win.set_new_count(new_cnt);

    let upd_cnt = state
        .installed_map
        .values()
        .filter(|i| i.has_update())
        .count() as i32;
    win.set_updates_count(upd_cnt);

    let title = match state.filter.nav_section.as_str() {
        "new" => "НОВЫЕ РЕЛИЗЫ",
        "popular" => "ПОПУЛЯРНОЕ",
        "starred" => "МОИ ЗВЁЗДЫ",
        "installed" => "УСТАНОВЛЕННЫЕ",
        _ => "ОБЗОР",
    };
    win.set_page_title(title.into());
}

fn refresh_releases_ui(win: &MainWindow, state: &mut AppState) {
    let filtered: Vec<ReleaseInfo> = state
        .releases
        .iter()
        .filter(|r| match state.channel.as_str() {
            "stable" => !r.prerelease,
            "prerelease" => r.prerelease,
            _ => true,
        })
        .cloned()
        .collect();

    state.filtered_releases = if filtered.is_empty() && state.channel == "stable" {
        state.releases.clone()
    } else {
        filtered
    };
    state.selected_release_idx = state
        .selected_release_idx
        .min(state.filtered_releases.len().saturating_sub(1));

    let ver_opts: Vec<SharedString> = state
        .filtered_releases
        .iter()
        .map(|r| r.tag_name.clone().into())
        .collect();
    win.set_detail_versions(ModelRc::from(Rc::new(VecModel::from(ver_opts))));
    win.set_detail_version_index(state.selected_release_idx as i32);

    refresh_selected_release_assets(win, state);
}

fn refresh_selected_release_assets(win: &MainWindow, state: &mut AppState) {
    let Some(rel) = state.filtered_releases.get(state.selected_release_idx).cloned() else {
        state.ranked_assets.clear();
        win.set_detail_assets(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
        win.set_detail_install_label("НЕТ РЕЛИЗОВ".into());
        win.set_detail_asset_badge("NO RELEASES".into());
        return;
    };

    state.ranked_assets = rank_assets(
        &rel.assets,
        &state.host,
        state.config.install.hide_foreign_linux_pkgs,
    );
    state.selected_asset_idx = 0;

    let opts: Vec<SharedString> = state
        .ranked_assets
        .iter()
        .map(|r| {
            let tag = if r.recommended {
                "[BEST]".to_string()
            } else {
                format!("[{}]", r.badge)
            };
            format!("{}  {} · {}", r.asset.name, tag, format_bytes(r.asset.size)).into()
        })
        .collect();
    win.set_detail_assets(ModelRc::from(Rc::new(VecModel::from(opts))));
    win.set_detail_asset_index(0);

    // Parse release notes into Changelog blocks using the exact same Storefront README parser
    if let Some(ref app) = state.current_app {
        let ctx = RepoContext::new(&app.owner, &app.repo, &app.default_branch);
        let parsed = parse_readme(&rel.body, &ctx);
        state.changelog_blocks = parsed.full_blocks;
        if state.readme_tab == "changelog" {
            win.set_detail_readme_blocks(to_ui_readme_blocks(&state.changelog_blocks));
        }
    }

    update_selected_asset_cta(win, state);
}

fn update_selected_asset_cta(win: &MainWindow, state: &AppState) {
    let version = state
        .filtered_releases
        .get(state.selected_release_idx)
        .map(|r| r.tag_name.as_str())
        .unwrap_or("");

    if let Some(r) = state.ranked_assets.get(state.selected_asset_idx) {
        win.set_detail_install_label(
            format!("УСТАНОВИТЬ {version} · {}", format_bytes(r.asset.size)).into(),
        );
        let badge = if r.recommended {
            format!("{version} · ARCH MATCH")
        } else {
            format!("{version} · {}", r.badge)
        };
        win.set_detail_asset_badge(badge.into());

        let target = match r.kind {
            AssetKind::AppImage => "Super + Space (.desktop)".to_string(),
            AssetKind::Archive | AssetKind::Binary => {
                let name = state
                    .current_app
                    .as_ref()
                    .map(|a| a.repo.to_lowercase())
                    .unwrap_or_else(|| "app".into());
                format!("~/.local/bin/{name}")
            }
            AssetKind::ArchPackage => "pacman -U (terminal)".to_string(),
            AssetKind::Flatpak => "flatpak --user".to_string(),
            _ => "Не родной формат".to_string(),
        };
        win.set_detail_install_target(target.into());
    } else {
        win.set_detail_install_label("НЕТ LINUX-ФАЙЛОВ".into());
        win.set_detail_asset_badge("SOURCE ONLY".into());
        win.set_detail_install_target("—".into());
    }
}

fn sync_settings_to_ui(win: &MainWindow, cfg: &AppConfig, db: &StoreDb) {
    win.set_set_tr_provider(cfg.translation.provider.as_id().into());
    win.set_set_tr_api_key(cfg.translation.api_key.clone().into());
    win.set_set_tr_target_lang(cfg.translation.target_lang.clone().into());
    win.set_set_tr_endpoint(cfg.translation.endpoint.clone().into());
    win.set_set_tr_model(cfg.translation.model.clone().into());
    win.set_set_tr_auto(cfg.translation.auto_translate);
    win.set_set_tr_protect_code(cfg.translation.protect_code_blocks);

    win.set_set_gh_token(cfg.github_token.clone().into());
    win.set_set_gh_client_id(cfg.github_client_id.clone().into());
    win.set_set_cache_size(format_bytes(db.cache_size_bytes()).into());

    win.set_set_inst_desktop(cfg.install.create_desktop_entry);
    win.set_set_inst_symlink(cfg.install.symlink_cli_binaries);
    win.set_set_inst_hide_foreign(cfg.install.hide_foreign_linux_pkgs);

    let badge = if cfg.translation.provider == TranslateProviderKind::Disabled {
        "TR: OFF".into()
    } else {
        format!(
            "{}: {}",
            cfg.translation.provider.display_name(),
            cfg.translation.target_lang.to_uppercase()
        )
    };
    win.set_translator_badge(badge.into());
}

fn open_external_url(url: &str) {
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    for (cmd, args) in [("wl-copy", &[][..]), ("xclip", &["-selection", "clipboard"][..])] {
        if let Ok(mut child) = std::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            return;
        }
    }
}

/// Headless software-renderer screenshot mode for automated visual verification of the real Slint UI.
fn run_headless_screenshot(out_path: &str, view: &str) -> Result<()> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};

    struct HeadlessPlatform {
        window: Rc<MinimalSoftwareWindow>,
    }
    impl Platform for HeadlessPlatform {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.window.clone())
        }
    }

    let sw_win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let w = 1440u32;
    let h = 860u32;
    sw_win.set_size(slint::PhysicalSize::new(w, h));
    slint::platform::set_platform(Box::new(HeadlessPlatform {
        window: sw_win.clone(),
    }))
    .map_err(|e| anyhow::anyhow!("set_platform failed: {e}"))?;

    let main_win = MainWindow::new()?;
    let theme = OmarchyTheme::load_live();
    apply_theme_to_window(&main_win, &theme);

    let cfg = AppConfig::default();
    let dir = std::env::temp_dir().join("omastore_headless_check.db");
    let db = StoreDb::open(&dir)?;
    let mut state = AppState::new(cfg.clone(), Vec::new(), theme.is_light);
    state.installed_map.insert(
        "rtk-ai/rtk".into(),
        InstalledApp {
            full_name: "rtk-ai/rtk".into(),
            name: "rtk".into(),
            version: "v1.3.0".into(),
            asset_id: 1,
            asset_name: "rtk-x86_64-unknown-linux-gnu.tar.gz".into(),
            install_kind: "Архив".into(),
            exec_path: "~/.local/bin/rtk".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-12-12T10:00:00Z".into(),
            latest_available: "v1.3.0".into(),
        },
    );
    state.installed_map.insert(
        "localsend/localsend".into(),
        InstalledApp {
            full_name: "localsend/localsend".into(),
            name: "LocalSend".into(),
            version: "v1.16.0".into(),
            asset_id: 2,
            asset_name: "LocalSend-linux-x86_64.AppImage".into(),
            install_kind: "AppImage".into(),
            exec_path: "~/.local/share/omastore/apps/localsend".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-12-01T10:00:00Z".into(),
            latest_available: "v1.17.0".into(),
        },
    );

    main_win.set_host_label(state.host.label().into());
    main_win.set_authenticated(true);
    main_win.set_profile_login("astro1961".into());
    main_win.set_profile_initials("AS".into());
    main_win.set_rate_limit_text("GH API 4980/5000".into());
    sync_settings_to_ui(&main_win, &cfg, &db);
    refresh_catalog_ui(&main_win, &state);

    match view {
        "list" => {
            main_win.set_sidebar_collapsed(true);
            main_win.set_view_mode("list".into());
            main_win.set_status_text("LIST VIEW".into());
        }
        "detail" => {
            main_win.set_sidebar_collapsed(true);
            main_win.set_detail_open(true);
            main_win.set_selected_full_name("rtk-ai/rtk".into());
            main_win.set_detail_name("rtk".into());
            main_win.set_detail_owner("rtk-ai".into());
            main_win.set_detail_initials("RT".into());
            main_win.set_detail_description(
                "CLI proxy that reduces LLM token consumption by 60-90% on common dev commands. Single Rust binary, zero dependencies.".into(),
            );
            main_win.set_detail_license("MIT".into());
            main_win.set_detail_pushed("2 дн. назад".into());
            main_win.set_detail_stars("90k".into());
            main_win.set_detail_forks("5.1k".into());
            main_win.set_detail_issues("142".into());
            main_win.set_detail_starred(true);
            main_win.set_detail_asset_badge("v1.3.0 · ARCH MATCH".into());
            main_win.set_detail_install_label("УСТАНОВИТЬ v1.3.0 · 4.8 MB".into());
            main_win.set_detail_install_target("~/.local/bin/rtk".into());
            main_win.set_detail_versions(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("v1.3.0"),
                SharedString::from("v1.2.4"),
            ]))));
            main_win.set_detail_assets(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("rtk-x86_64-unknown-linux-gnu.tar.gz  [BEST] · 4.8 MB"),
                SharedString::from("rtk-x86_64-unknown-linux-musl.tar.gz  [TAR.GZ] · 4.9 MB"),
            ]))));

            let sample_md = r#"
# rtk — Rust Token Killer

> [!NOTE]
> Нативный Storefront-рендер README (`comrak` + `scraper`): бейджи shields.io не ломают ширину, таблицы аккуратно структурированы, а код защищён от искажений при переводе.

```bash
rtk init --global && rtk gain
```

| Команда | Обычный вывод | Через rtk | Экономия |
| --- | --- | --- | --- |
| git log / diff | ~4 200 tokens | ~680 tokens | -84% |
| cargo test / pytest | ~6 800 tokens | ~950 tokens | -86% |

- [x] Единый статический Rust-бинарник для Linux x86_64
- [x] Автоматический симлинк в `~/.local/bin/rtk`
- [ ] Поддержка пользовательских фильтров

<details>
<summary>Как работает фильтрация вывода?</summary>
rtk перехватывает stdout популярных CLI-инструментов и сжимает повторяющиеся строки без потери ошибок.
</details>
"#;
            let doc = parse_readme(sample_md, &RepoContext::new("rtk-ai", "rtk", "main"));
            main_win.set_detail_readme_blocks(to_ui_readme_blocks(&doc.overview_blocks));
            main_win.set_status_text("DETAIL VIEW".into());
        }
        "settings" => {
            main_win.set_active_nav("settings".into());
            main_win.set_set_tr_provider("deepl".into());
            main_win.set_set_tr_endpoint("https://api-free.deepl.com/v2/translate".into());
            main_win.set_set_tr_test_result("✓ DeepL готов к работе".into());
            main_win.set_status_text("SETTINGS".into());
        }
        _ => {
            main_win.set_status_text("DISCOVERY GRID".into());
        }
    }

    main_win.show()?;
    sw_win.request_redraw();
    let mut pixels = vec![slint::Rgb8Pixel::new(0, 0, 0); (w * h) as usize];
    sw_win.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w as usize);
    });

    let mut raw = Vec::with_capacity((w * h * 3) as usize);
    for p in pixels {
        raw.push(p.r);
        raw.push(p.g);
        raw.push(p.b);
    }
    let img = image::RgbImage::from_raw(w, h, raw)
        .ok_or_else(|| anyhow::anyhow!("failed creating rgb image"))?;
    img.save(out_path)?;
    let _ = std::fs::remove_file(&dir);
    println!("Saved real Slint screenshot ({view}) to {out_path}");
    Ok(())
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "omastore=info".into()),
        )
        .init();

    // Check CLI headless screenshot mode: `omastore --screenshot out.png [--view grid|list|detail|settings]`
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--screenshot") {
        let out_path = args
            .get(pos + 1)
            .cloned()
            .unwrap_or_else(|| "/tmp/omastore.png".into());
        let view = args
            .iter()
            .position(|a| a == "--view")
            .and_then(|p| args.get(p + 1))
            .map(|s| s.as_str())
            .unwrap_or("grid");
        return run_headless_screenshot(&out_path, view);
    }

    let rt = Arc::new(Runtime::new()?);
    let config = AppConfig::load();
    let db = StoreDb::open_default()?;
    let installed = db.list_installed().unwrap_or_default();
    let theme = OmarchyTheme::load_live();

    let gh = GitHubClient::new(db.clone(), config.effective_github_token())?;
    let translator = TranslateEngine::new(db.clone())?;
    let installer = AppInstaller::new(db.clone(), InstallPaths::default_user())?;
    let image_cache = ImageCache::new()?;

    let state = Arc::new(Mutex::new(AppState::new(
        config.clone(),
        installed,
        theme.is_light,
    )));

    let win = MainWindow::new()?;
    apply_theme_to_window(&win, &theme);

    // Live Omarchy theme watcher
    let win_weak_theme = win.as_weak();
    let state_theme = state.clone();
    let _theme_watcher = spawn_theme_watcher(move |new_theme| {
        state_theme.lock().unwrap().is_light_theme = new_theme.is_light;
        let weak = win_weak_theme.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = weak.upgrade() {
                apply_theme_to_window(&w, &new_theme);
            }
        });
    });

    // Initial UI sync
    {
        let st = state.lock().unwrap();
        win.set_host_label(st.host.label().into());
        win.set_sidebar_collapsed(st.config.ui.sidebar_collapsed);
        win.set_view_mode(st.config.ui.view_mode.clone().into());
        sync_settings_to_ui(&win, &st.config, &db);
        refresh_catalog_ui(&win, &st);
    }

    // Background startup: verify GitHub profile (if token present) & check updates
    {
        let gh_c = gh.clone();
        let db_c = db.clone();
        let st_c = state.clone();
        let weak = win.as_weak();
        rt.spawn(async move {
            if let Ok(prof) = gh_c.fetch_profile().await {
                let initials: String = prof
                    .login
                    .chars()
                    .take(2)
                    .collect::<String>()
                    .to_uppercase();
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        win.set_authenticated(prof.authenticated);
                        if prof.authenticated {
                            win.set_profile_login(prof.login.into());
                            win.set_profile_initials(
                                if initials.is_empty() { "GH".into() } else { initials.into() },
                            );
                        }
                        win.set_rate_limit_text(
                            format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit).into(),
                        );
                    }
                });
            }
            if let Ok(upd) = gh_c.check_updates_for_installed().await {
                if let Ok(list) = db_c.list_installed() {
                    let mut st = st_c.lock().unwrap();
                    st.installed_map = list
                        .into_iter()
                        .map(|a| (a.full_name.to_lowercase(), a))
                        .collect();
                }
                let st_ref = st_c.clone();
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        let st = st_ref.lock().unwrap();
                        refresh_catalog_ui(&win, &st);
                        if upd > 0 {
                            win.set_toast_message(format!("Доступно обновлений: {upd}").into());
                        }
                    }
                });
            }
        });
    }

    // Helper: load app details asynchronously when selected
    let load_app_detail = {
        let rt = rt.clone();
        let gh = gh.clone();
        let tr = translator.clone();
        let img_cache = image_cache.clone();
        let state = state.clone();
        let weak = win.as_weak();

        move |full_name: String| {
            let app = {
                let mut st = state.lock().unwrap();
                let Some(found) = st.find_app(&full_name) else {
                    return;
                };
                st.current_app = Some(found.clone());
                st.releases.clear();
                st.filtered_releases.clear();
                st.ranked_assets.clear();
                st.readme_doc = ReadmeDocument::default();
                st.changelog_blocks.clear();
                st.readme_tab = "overview".into();
                st.translated = false;
                st.translated_blocks = None;
                found
            };

            if let Some(w) = weak.upgrade() {
                let st = state.lock().unwrap();
                let inst = st.installed_map.get(&app.full_name().to_lowercase());
                w.set_detail_open(true);
                w.set_selected_full_name(app.full_name().into());
                w.set_detail_name(app.name.clone().into());
                w.set_detail_owner(app.owner.clone().into());
                w.set_detail_initials(app.initials().into());
                w.set_detail_description(app.description.clone().into());
                w.set_detail_license(app.license.clone().into());
                w.set_detail_pushed(format_relative_date(&app.pushed_at).into());
                w.set_detail_stars(format_compact_count(app.stars).into());
                w.set_detail_forks(format_compact_count(app.forks).into());
                w.set_detail_issues(format_compact_count(app.open_issues).into());
                w.set_detail_installed(inst.is_some());
                w.set_detail_has_update(inst.map(|i| i.has_update()).unwrap_or(false));
                w.set_detail_installed_version(
                    inst.map(|i| i.version.clone()).unwrap_or_default().into(),
                );
                w.set_detail_readme_tab("overview".into());
                w.set_detail_readme_loading(true);
                w.set_detail_translated(false);
                w.set_detail_screenshots(ModelRc::from(Rc::new(
                    VecModel::<UiScreenshotItem>::default(),
                )));
                w.set_detail_readme_blocks(ModelRc::from(Rc::new(
                    VecModel::<UiReadmeBlock>::default(),
                )));
                w.set_status_text(format!("LOADING {}", app.name).into());
            }

            let gh_c = gh.clone();
            let tr_c = tr.clone();
            let img_c = img_cache.clone();
            let st_c = state.clone();
            let w_weak = weak.clone();
            let owner = app.owner.clone();
            let repo = app.repo.clone();
            let branch = app.default_branch.clone();
            let target_full = app.full_name();

            rt.spawn(async move {
                let (repo_res, rel_res, readme_res, star_res) = tokio::join!(
                    gh_c.fetch_repository(&owner, &repo),
                    gh_c.fetch_releases(&owner, &repo),
                    gh_c.fetch_readme(&owner, &repo, &branch),
                    gh_c.is_starred(&owner, &repo),
                );

                let (rem, lim) = gh_c.rate_limit();
                let effective_branch = repo_res
                    .as_ref()
                    .map(|r| r.default_branch.clone())
                    .unwrap_or_else(|_| branch.clone());

                let parsed_doc = match readme_res {
                    Ok(raw) => parse_readme(&raw, &RepoContext::new(&owner, &repo, &effective_branch)),
                    Err(_) => ReadmeDocument::default(),
                };
                let releases = rel_res.unwrap_or_default();
                let starred = star_res.unwrap_or(false);

                let (is_light, auto_tr, tr_cfg) = {
                    let mut st = st_c.lock().unwrap();
                    if st
                        .current_app
                        .as_ref()
                        .map(|a| a.full_name())
                        .as_deref()
                        != Some(target_full.as_str())
                    {
                        return;
                    }
                    if let Ok(fresh_repo) = repo_res {
                        st.current_app = Some(fresh_repo);
                    }
                    st.releases = releases;
                    st.readme_doc = parsed_doc.clone();
                    (
                        st.is_light_theme,
                        st.config.translation.auto_translate
                            && st.config.translation.provider != TranslateProviderKind::Disabled,
                        st.config.translation.clone(),
                    )
                };

                // Update UI with releases + parsed README + placeholder screenshots
                let screenshots = parsed_doc.screenshots.clone();
                let w1 = w_weak.clone();
                let st1 = st_c.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w1.upgrade() {
                        let mut st = st1.lock().unwrap();
                        if let Some(ref cur) = st.current_app {
                            w.set_detail_description(cur.description.clone().into());
                            w.set_detail_stars(format_compact_count(cur.stars).into());
                            w.set_detail_forks(format_compact_count(cur.forks).into());
                            w.set_detail_issues(format_compact_count(cur.open_issues).into());
                            w.set_detail_license(cur.license.clone().into());
                            w.set_detail_pushed(format_relative_date(&cur.pushed_at).into());
                        }
                        w.set_detail_starred(starred);
                        w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                        refresh_releases_ui(&w, &mut st);
                        w.set_detail_readme_blocks(to_ui_readme_blocks(st.active_raw_blocks()));
                        w.set_detail_readme_loading(false);
                        w.set_status_text("READY".into());

                        let ui_shots: Vec<UiScreenshotItem> = screenshots
                            .iter()
                            .take(4)
                            .map(|s| UiScreenshotItem {
                                alt: s.alt.clone().into(),
                                url: s.url_for_mode(is_light).into(),
                                image: slint::Image::default(),
                                loaded: false,
                            })
                            .collect();
                        w.set_detail_screenshots(ModelRc::from(Rc::new(VecModel::from(ui_shots))));
                    }
                });

                // Load screenshot images in background (up to 4 for carousel)
                for (idx, shot) in parsed_doc.screenshots.iter().take(4).enumerate() {
                    let url = shot.url_for_mode(is_light).to_string();
                    let alt = shot.alt.clone();
                    if let Ok(decoded) = img_c.fetch_rgba(&url, 1280).await {
                        let w_img = w_weak.clone();
                        let t_full = target_full.clone();
                        let st_check = st_c.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            let still_same = st_check
                                .lock()
                                .unwrap()
                                .current_app
                                .as_ref()
                                .map(|a| a.full_name() == t_full)
                                .unwrap_or(false);
                            if !still_same {
                                return;
                            }
                            if let Some(w) = w_img.upgrade() {
                                let model = w.get_detail_screenshots();
                                if let Some(vec_model) =
                                    model.as_any().downcast_ref::<VecModel<UiScreenshotItem>>()
                                    && idx < vec_model.row_count()
                                {
                                    vec_model.set_row_data(
                                        idx,
                                        UiScreenshotItem {
                                            alt: alt.into(),
                                            url: url.into(),
                                            image: decoded.to_slint_image(),
                                            loaded: true,
                                        },
                                    );
                                }
                            }
                        });
                    }
                }

                // Auto-translate if enabled in settings
                if auto_tr {
                    let raw_blocks = parsed_doc.overview_blocks.clone();
                    if let Ok(translated) = tr_c
                        .translate_blocks(&format!("{target_full}:overview"), &raw_blocks, &tr_cfg)
                        .await
                    {
                        let w_tr = w_weak.clone();
                        let st_tr = st_c.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_tr.upgrade() {
                                let mut st = st_tr.lock().unwrap();
                                st.translated = true;
                                st.translated_blocks = Some(translated.clone());
                                w.set_detail_translated(true);
                                w.set_detail_readme_blocks(to_ui_readme_blocks(&translated));
                            }
                        });
                    }
                }
            });
        }
    };

    // --- Wire UI Callbacks ---

    // Sidebar toggle
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_toggle_sidebar(move || {
            if let Some(w) = w_weak.upgrade() {
                let next = !w.get_sidebar_collapsed();
                w.set_sidebar_collapsed(next);
                let mut s = st.lock().unwrap();
                s.config.ui.sidebar_collapsed = next;
                let _ = s.config.save();
            }
        });
    }

    // Navigation section switch
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_select_nav(move |nav| {
            let nav_str = nav.to_string();
            if let Some(w) = w_weak.upgrade() {
                w.set_active_nav(nav.clone());
                if nav_str == "settings" {
                    w.set_detail_open(false);
                    return;
                }
                let mut s = st.lock().unwrap();
                s.filter.nav_section = nav_str.clone();
                s.live_search_apps = None;
                w.set_detail_open(false);
                refresh_catalog_ui(&w, &s);
            }

            if nav_str == "starred" {
                let gh_inner = gh_c.clone();
                let st_inner = st.clone();
                let w_inner = w_weak.clone();
                rt_c.spawn(async move {
                    match gh_inner.fetch_user_starred().await {
                        Ok(list) => {
                            let mut s = st_inner.lock().unwrap();
                            s.starred_apps = list;
                            drop(s);
                            let st2 = st_inner.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_inner.upgrade() {
                                    let s = st2.lock().unwrap();
                                    refresh_catalog_ui(&w, &s);
                                    if s.starred_apps.is_empty() && !w.get_authenticated() {
                                        w.set_toast_message(
                                            "Войдите в GitHub в настройках, чтобы видеть ваши звёзды".into(),
                                        );
                                    }
                                }
                            });
                        }
                        Err(e) => {
                            let msg = format!("{e}");
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_inner.upgrade() {
                                    w.set_toast_message(msg.into());
                                }
                            });
                        }
                    }
                });
            }
        });
    }

    // Platform filter
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_select_platform(move |plat| {
            if let Some(w) = w_weak.upgrade() {
                w.set_selected_platform(plat.clone());
                let mut s = st.lock().unwrap();
                s.filter.platform = plat.to_string();
                s.live_search_apps = None;
                if w.get_active_nav() == "settings" {
                    w.set_active_nav("discover".into());
                    s.filter.nav_section = "discover".into();
                }
                refresh_catalog_ui(&w, &s);
            }
        });
    }

    // Category filter
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_select_category(move |cat| {
            if let Some(w) = w_weak.upgrade() {
                w.set_selected_category(cat.clone());
                let mut s = st.lock().unwrap();
                s.filter.category = cat.to_string();
                s.live_search_apps = None;
                if w.get_active_nav() == "settings" {
                    w.set_active_nav("discover".into());
                    s.filter.nav_section = "discover".into();
                }
                refresh_catalog_ui(&w, &s);
            }
        });
    }

    // Grid / List switcher
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_set_view_mode(move |mode| {
            if let Some(w) = w_weak.upgrade() {
                w.set_view_mode(mode.clone());
                w.set_detail_open(false);
                let mut s = st.lock().unwrap();
                s.config.ui.view_mode = mode.to_string();
                let _ = s.config.save();
            }
        });
    }

    // Sort cycle
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_cycle_sort(move || {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                let (next_id, next_lbl) = match s.filter.sort_by.as_str() {
                    "popular" => ("stars", "STARS"),
                    "stars" => ("updated", "UPDATED"),
                    _ => ("popular", "TOP"),
                };
                s.filter.sort_by = next_id.into();
                w.set_sort_label(next_lbl.into());
                refresh_catalog_ui(&w, &s);
            }
        });
    }

    // Instant local filter on typing
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_search_edited(move |q| {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.filter.query = q.to_string();
                if q.trim().is_empty() {
                    s.live_search_apps = None;
                }
                refresh_catalog_ui(&w, &s);
            }
        });
    }

    // Live GitHub API search (or direct owner/repo open) on Enter
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        let loader = load_app_detail.clone();

        win.on_search_submitted(move |q| {
            let query = q.trim().to_string();
            if query.is_empty() {
                let mut s = st.lock().unwrap();
                s.live_search_apps = None;
                if let Some(w) = w_weak.upgrade() {
                    refresh_catalog_ui(&w, &s);
                }
                return;
            }
            if let Some(w) = w_weak.upgrade() {
                w.set_searching(true);
                w.set_status_text("SEARCHING GITHUB…".into());
            }
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            let loader_c = loader.clone();
            let sort = st.lock().unwrap().filter.sort_by.clone();
            let direct_slug = GitHubClient::parse_repo_input(&query);

            rt_c.spawn(async move {
                let res = gh_inner.search_repositories(&query, &sort).await;
                let (rem, lim) = gh_inner.rate_limit();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        w.set_searching(false);
                        w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                        match res {
                            Ok(apps) => {
                                let open_first =
                                    direct_slug.is_some().then(|| apps.first().map(|a| a.full_name())).flatten();
                                {
                                    let mut s = st_inner.lock().unwrap();
                                    s.live_search_apps = Some(apps);
                                    refresh_catalog_ui(&w, &s);
                                }
                                w.set_status_text("READY".into());
                                if let Some(first_full) = open_first {
                                    loader_c(first_full);
                                }
                            }
                            Err(e) => {
                                w.set_status_text("SEARCH ERROR".into());
                                w.set_toast_message(format!("{e}").into());
                            }
                        }
                    }
                });
            });
        });
    }

    // Select app -> collapse to 1-column rail + open detail
    {
        let loader = load_app_detail.clone();
        win.on_app_selected(move |full_name| {
            loader(full_name.to_string());
        });
    }

    // Quick action in Compact List row
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let loader = load_app_detail.clone();
        let w_weak = win.as_weak();
        win.on_app_quick_action(move |full_name| {
            let key = full_name.to_string();
            let is_inst = st
                .lock()
                .unwrap()
                .installed_map
                .contains_key(&key.to_lowercase());
            if is_inst {
                if let Err(e) = inst_c.launch_installed(&key)
                    && let Some(w) = w_weak.upgrade()
                {
                    w.set_toast_message(format!("{e}").into());
                }
            } else {
                loader(key);
            }
        });
    }

    // Close detail -> restore wide Grid / List
    {
        let w_weak = win.as_weak();
        win.on_close_detail(move || {
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_open(false);
            }
        });
    }

    // GitHub Star toggle
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_toggle_star(move || {
            let (owner, repo, target_star) = {
                let s = st.lock().unwrap();
                let Some(ref app) = s.current_app else {
                    return;
                };
                let cur_starred = w_weak
                    .upgrade()
                    .map(|w| w.get_detail_starred())
                    .unwrap_or(false);
                (app.owner.clone(), app.repo.clone(), !cur_starred)
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_star_busy(true);
            }
            let gh_inner = gh_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = gh_inner.set_starred(&owner, &repo, target_star).await;
                let (rem, lim) = gh_inner.rate_limit();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        w.set_detail_star_busy(false);
                        w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                        match res {
                            Ok(()) => {
                                w.set_detail_starred(target_star);
                                w.set_toast_message(
                                    if target_star {
                                        format!("★ Звезда поставлена на {owner}/{repo}")
                                    } else {
                                        format!("☆ Звезда снята с {owner}/{repo}")
                                    }
                                    .into(),
                                );
                            }
                            Err(e) => {
                                w.set_toast_message(format!("{e}").into());
                            }
                        }
                    }
                });
            });
        });
    }

    // Open GitHub in browser
    {
        let st = state.clone();
        win.on_open_github(move || {
            if let Some(ref app) = st.lock().unwrap().current_app {
                open_external_url(&format!("https://github.com/{}/{}", app.owner, app.repo));
            }
        });
    }

    // Channel / Version / Asset selectors
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_set_channel(move |ch| {
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_channel(ch.clone());
                let mut s = st.lock().unwrap();
                s.channel = ch.to_string();
                s.selected_release_idx = 0;
                refresh_releases_ui(&w, &mut s);
            }
        });
    }
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_version_changed(move |idx| {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.selected_release_idx = idx.max(0) as usize;
                refresh_selected_release_assets(&w, &mut s);
            }
        });
    }
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_asset_changed(move |idx| {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.selected_asset_idx = idx.max(0) as usize;
                update_selected_asset_cta(&w, &s);
            }
        });
    }

    // Install selected release asset
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let db_c = db.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();

        win.on_install_clicked(move || {
            let (app, version, ranked, cfg, cancel) = {
                let mut s = st.lock().unwrap();
                let Some(app) = s.current_app.clone() else {
                    return;
                };
                let Some(rel) = s.filtered_releases.get(s.selected_release_idx).cloned() else {
                    return;
                };
                let Some(ranked) = s.ranked_assets.get(s.selected_asset_idx).cloned() else {
                    return;
                };
                let cancel = CancellationToken::new();
                s.active_cancel = Some(cancel.clone());
                (app, rel.tag_name, ranked, s.config.install.clone(), cancel)
            };

            if let Some(w) = w_weak.upgrade() {
                w.set_detail_installing(true);
                w.set_detail_install_progress(0.0);
                w.set_detail_install_stage("ПОДГОТОВКА…".into());
                w.set_status_text(format!("INSTALLING {}", app.name).into());
            }

            let inst_inner = inst_c.clone();
            let db_inner = db_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();

            rt_c.spawn(async move {
                let w_prog = w_inner.clone();
                let res = inst_inner
                    .install_asset(&app, &version, &ranked, &cfg, cancel, move |p| {
                        let frac = if p.total > 0 {
                            (p.downloaded as f32 / p.total as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let stage = p.stage.clone();
                        let w_p = w_prog.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_p.upgrade() {
                                w.set_detail_install_progress(frac);
                                w.set_detail_install_stage(stage.into());
                            }
                        });
                    })
                    .await;

                if let Ok(list) = db_inner.list_installed() {
                    let mut s = st_inner.lock().unwrap();
                    s.installed_map = list
                        .into_iter()
                        .map(|a| (a.full_name.to_lowercase(), a))
                        .collect();
                    s.active_cancel = None;
                }

                let st_ui = st_inner.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        w.set_detail_installing(false);
                        w.set_status_text("READY".into());
                        let s = st_ui.lock().unwrap();
                        refresh_catalog_ui(&w, &s);
                        match res {
                            Ok(installed) => {
                                w.set_detail_installed(true);
                                w.set_detail_has_update(false);
                                w.set_detail_installed_version(installed.version.clone().into());
                                w.set_toast_message(
                                    format!(
                                        "Установлено {} {} → {}",
                                        installed.name, installed.version, installed.exec_path
                                    )
                                    .into(),
                                );
                            }
                            Err(e) => {
                                w.set_toast_message(format!("Ошибка установки: {e}").into());
                            }
                        }
                    }
                });
            });
        });
    }

    // Cancel install
    {
        let st = state.clone();
        win.on_cancel_install_clicked(move || {
            if let Some(ref c) = st.lock().unwrap().active_cancel {
                c.cancel();
            }
        });
    }

    // Launch installed
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let w_weak = win.as_weak();
        win.on_launch_clicked(move || {
            if let Some(ref app) = st.lock().unwrap().current_app
                && let Err(e) = inst_c.launch_installed(&app.full_name())
                && let Some(w) = w_weak.upgrade()
            {
                w.set_toast_message(format!("{e}").into());
            }
        });
    }

    // Uninstall installed
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let db_c = db.clone();
        let w_weak = win.as_weak();
        win.on_uninstall_clicked(move || {
            let Some(app) = st.lock().unwrap().current_app.clone() else {
                return;
            };
            match inst_c.uninstall(&app.full_name()) {
                Ok(()) => {
                    if let Ok(list) = db_c.list_installed() {
                        st.lock().unwrap().installed_map = list
                            .into_iter()
                            .map(|a| (a.full_name.to_lowercase(), a))
                            .collect();
                    }
                    if let Some(w) = w_weak.upgrade() {
                        w.set_detail_installed(false);
                        w.set_detail_has_update(false);
                        w.set_detail_installed_version("".into());
                        let s = st.lock().unwrap();
                        refresh_catalog_ui(&w, &s);
                        w.set_toast_message(format!("Удалено: {}", app.name).into());
                    }
                }
                Err(e) => {
                    if let Some(w) = w_weak.upgrade() {
                        w.set_toast_message(format!("Ошибка удаления: {e}").into());
                    }
                }
            }
        });
    }

    // README tab switching (Overview | Changelog | Full README)
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_set_readme_tab(move |tab| {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.readme_tab = tab.to_string();
                s.translated = false;
                s.translated_blocks = None;
                w.set_detail_readme_tab(tab);
                w.set_detail_translated(false);
                w.set_detail_readme_blocks(to_ui_readme_blocks(s.active_raw_blocks()));
            }
        });
    }

    // Toggle Translate / Original on README
    {
        let st = state.clone();
        let tr_c = translator.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();

        win.on_toggle_translate(move || {
            let (already_tr, raw_blocks, key, cfg) = {
                let mut s = st.lock().unwrap();
                if s.translated {
                    s.translated = false;
                    let orig = s.active_raw_blocks().to_vec();
                    if let Some(w) = w_weak.upgrade() {
                        w.set_detail_translated(false);
                        w.set_detail_readme_blocks(to_ui_readme_blocks(&orig));
                    }
                    return;
                }
                let app_name = s
                    .current_app
                    .as_ref()
                    .map(|a| a.full_name())
                    .unwrap_or_default();
                let key = format!("{app_name}:{}", s.readme_tab);
                (
                    s.translated,
                    s.active_raw_blocks().to_vec(),
                    key,
                    s.config.translation.clone(),
                )
            };
            if already_tr {
                return;
            }
            if cfg.provider == TranslateProviderKind::Disabled {
                if let Some(w) = w_weak.upgrade() {
                    w.set_toast_message("Выберите провайдер перевода в настройках".into());
                }
                return;
            }
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_translating(true);
            }
            let tr_inner = tr_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = tr_inner.translate_blocks(&key, &raw_blocks, &cfg).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        w.set_detail_translating(false);
                        match res {
                            Ok(blocks) => {
                                let mut s = st_inner.lock().unwrap();
                                s.translated = true;
                                s.translated_blocks = Some(blocks.clone());
                                w.set_detail_translated(true);
                                w.set_detail_readme_blocks(to_ui_readme_blocks(&blocks));
                            }
                            Err(e) => {
                                w.set_toast_message(format!("Ошибка перевода: {e}").into());
                            }
                        }
                    }
                });
            });
        });
    }

    // Copy code & open URL
    {
        let w_weak = win.as_weak();
        win.on_copy_code(move |code| {
            copy_to_clipboard(&code);
            if let Some(w) = w_weak.upgrade() {
                w.set_toast_message("Скопировано в буфер обмена".into());
            }
        });
    }
    win.on_open_url(move |u| open_external_url(&u));

    // Check updates button
    {
        let gh_c = gh.clone();
        let db_c = db.clone();
        let st_c = state.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_check_updates(move || {
            if let Some(w) = w_weak.upgrade() {
                w.set_status_text("CHECKING UPDATES…".into());
            }
            let gh_inner = gh_c.clone();
            let db_inner = db_c.clone();
            let st_inner = st_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = gh_inner.check_updates_for_installed().await;
                if let Ok(list) = db_inner.list_installed() {
                    st_inner.lock().unwrap().installed_map = list
                        .into_iter()
                        .map(|a| (a.full_name.to_lowercase(), a))
                        .collect();
                }
                let st2 = st_inner.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        w.set_status_text("READY".into());
                        let s = st2.lock().unwrap();
                        refresh_catalog_ui(&w, &s);
                        match res {
                            Ok(0) => w.set_toast_message("Все установленные приложения актуальны".into()),
                            Ok(n) => w.set_toast_message(format!("Найдено обновлений: {n}").into()),
                            Err(e) => w.set_toast_message(format!("Ошибка проверки: {e}").into()),
                        }
                    }
                });
            });
        });
    }

    // --- Settings Callbacks ---
    {
        let st = state.clone();
        let db_c = db.clone();
        let w_weak = win.as_weak();
        win.on_select_provider(move |prov_id| {
            if let Some(w) = w_weak.upgrade() {
                let kind = TranslateProviderKind::from_id(&prov_id);
                w.set_set_tr_provider(kind.as_id().into());
                w.set_set_tr_endpoint(kind.default_endpoint().into());
                let mut s = st.lock().unwrap();
                s.config.translation.provider = kind.clone();
                s.config.translation.endpoint = kind.default_endpoint().into();
                let _ = s.config.save();
                sync_settings_to_ui(&w, &s.config, &db_c);
            }
        });
    }

    {
        let st = state.clone();
        let db_c = db.clone();
        let w_weak = win.as_weak();
        win.on_save_settings(move || {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.config.translation.provider =
                    TranslateProviderKind::from_id(&w.get_set_tr_provider());
                s.config.translation.api_key = w.get_set_tr_api_key().to_string();
                s.config.translation.target_lang = w.get_set_tr_target_lang().to_string();
                s.config.translation.endpoint = w.get_set_tr_endpoint().to_string();
                s.config.translation.model = w.get_set_tr_model().to_string();
                s.config.translation.auto_translate = w.get_set_tr_auto();
                s.config.translation.protect_code_blocks = w.get_set_tr_protect_code();
                s.config.github_client_id = w.get_set_gh_client_id().to_string();
                s.config.install.create_desktop_entry = w.get_set_inst_desktop();
                s.config.install.symlink_cli_binaries = w.get_set_inst_symlink();
                s.config.install.hide_foreign_linux_pkgs = w.get_set_inst_hide_foreign();
                let _ = s.config.save();
                sync_settings_to_ui(&w, &s.config, &db_c);
                w.set_toast_message("Настройки сохранены (chmod 0600)".into());
            }
        });
    }

    {
        let st = state.clone();
        let tr_c = translator.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_test_translator(move || {
            let cfg = if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.config.translation.provider =
                    TranslateProviderKind::from_id(&w.get_set_tr_provider());
                s.config.translation.api_key = w.get_set_tr_api_key().to_string();
                s.config.translation.target_lang = w.get_set_tr_target_lang().to_string();
                s.config.translation.endpoint = w.get_set_tr_endpoint().to_string();
                s.config.translation.model = w.get_set_tr_model().to_string();
                let _ = s.config.save();
                w.set_set_tr_test_result("Тестирование…".into());
                s.config.translation.clone()
            } else {
                return;
            };
            let tr_inner = tr_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = tr_inner.test_connection(&cfg).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(sample) => w.set_set_tr_test_result(format!("✓ {sample}").into()),
                            Err(e) => w.set_set_tr_test_result(format!("✕ {e}").into()),
                        }
                    }
                });
            });
        });
    }

    // 1-click GitHub login via `gh auth token`
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_import_gh_cli(move || {
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = match GitHubClient::import_from_gh_cli().await {
                    Ok(tok) => {
                        gh_inner.set_token(Some(tok.clone()));
                        match gh_inner.fetch_profile().await {
                            Ok(prof) => {
                                let mut s = st_inner.lock().unwrap();
                                s.config.github_token = tok;
                                let _ = s.config.save();
                                Ok(prof)
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(prof) => {
                                let init: String = prof.login.chars().take(2).collect::<String>().to_uppercase();
                                w.set_authenticated(true);
                                w.set_profile_login(prof.login.clone().into());
                                w.set_profile_initials(init.into());
                                w.set_rate_limit_text(
                                    format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit).into(),
                                );
                                w.set_toast_message(format!("Вход выполнен: @{}", prof.login).into());
                            }
                            Err(e) => w.set_toast_message(format!("{e}").into()),
                        }
                    }
                });
            });
        });
    }

    // Verify manual GitHub PAT
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_verify_gh_token(move || {
            let token = w_weak
                .upgrade()
                .map(|w| w.get_set_gh_token().to_string())
                .unwrap_or_default();
            gh_c.set_token(Some(token.clone()));
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = gh_inner.fetch_profile().await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(prof) if prof.authenticated => {
                                let mut s = st_inner.lock().unwrap();
                                s.config.github_token = token;
                                let _ = s.config.save();
                                let init: String = prof.login.chars().take(2).collect::<String>().to_uppercase();
                                w.set_authenticated(true);
                                w.set_profile_login(prof.login.clone().into());
                                w.set_profile_initials(init.into());
                                w.set_rate_limit_text(
                                    format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit).into(),
                                );
                                w.set_toast_message(format!("Токен подтверждён: @{}", prof.login).into());
                            }
                            Ok(_) => w.set_toast_message("Токен пустой".into()),
                            Err(e) => w.set_toast_message(format!("{e}").into()),
                        }
                    }
                });
            });
        });
    }

    // GitHub OAuth Device Flow
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_start_device_flow(move || {
            let client_id = {
                let mut s = st.lock().unwrap();
                if let Some(w) = w_weak.upgrade() {
                    s.config.github_client_id = w.get_set_gh_client_id().to_string();
                    let _ = s.config.save();
                }
                s.config.effective_client_id()
            };
            let Some(cid) = client_id else {
                if let Some(w) = w_weak.upgrade() {
                    w.set_toast_message(
                        "Укажите OAuth Client ID (или войдите в 1 клик через GH CLI)".into(),
                    );
                }
                return;
            };
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                match gh_inner.start_device_flow(&cid).await {
                    Ok(flow) => {
                        st_inner.lock().unwrap().device_verification_uri =
                            flow.verification_uri.clone();
                        let code = flow.user_code.clone();
                        let uri = flow.verification_uri.clone();
                        let w1 = w_inner.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w1.upgrade() {
                                w.set_set_device_code(code.into());
                                w.set_set_device_uri(uri.into());
                            }
                        });
                        // Poll until authorized or expired
                        let interval = flow.interval.max(5);
                        let max_polls = (flow.expires_in / interval).min(60);
                        for _ in 0..max_polls {
                            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
                            match gh_inner.poll_device_token(&cid, &flow.device_code).await {
                                Ok(Some(tok)) => {
                                    gh_inner.set_token(Some(tok.clone()));
                                    if let Ok(prof) = gh_inner.fetch_profile().await {
                                        let mut s = st_inner.lock().unwrap();
                                        s.config.github_token = tok;
                                        let _ = s.config.save();
                                        let w2 = w_inner.clone();
                                        let _ = slint::invoke_from_event_loop(move || {
                                            if let Some(w) = w2.upgrade() {
                                                let init: String = prof.login.chars().take(2).collect::<String>().to_uppercase();
                                                w.set_authenticated(true);
                                                w.set_profile_login(prof.login.clone().into());
                                                w.set_profile_initials(init.into());
                                                w.set_set_device_code("".into());
                                                w.set_toast_message(format!("Device Flow успешен: @{}", prof.login).into());
                                            }
                                        });
                                    }
                                    break;
                                }
                                Ok(None) => continue,
                                Err(e) => {
                                    let msg = format!("{e}");
                                    let w2 = w_inner.clone();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(w) = w2.upgrade() {
                                            w.set_set_device_code("".into());
                                            w.set_toast_message(msg.into());
                                        }
                                    });
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e}");
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_inner.upgrade() {
                                w.set_toast_message(msg.into());
                            }
                        });
                    }
                }
            });
        });
    }

    {
        let st = state.clone();
        win.on_open_device_url(move || {
            let uri = st.lock().unwrap().device_verification_uri.clone();
            if !uri.is_empty() {
                open_external_url(&uri);
            }
        });
    }

    // Logout GitHub
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let w_weak = win.as_weak();
        win.on_logout_gh(move || {
            gh_c.set_token(None);
            {
                let mut s = st.lock().unwrap();
                s.config.github_token.clear();
                let _ = s.config.save();
            }
            if let Some(w) = w_weak.upgrade() {
                w.set_authenticated(false);
                w.set_profile_login("Гость".into());
                w.set_profile_initials("GH".into());
                w.set_set_gh_token("".into());
                w.set_rate_limit_text("GH API 60/60".into());
                w.set_toast_message("Выход из GitHub выполнен".into());
            }
        });
    }

    // Clear SQLite cache
    {
        let db_c = db.clone();
        let w_weak = win.as_weak();
        win.on_clear_cache(move || {
            let _ = db_c.clear_caches();
            if let Some(w) = w_weak.upgrade() {
                w.set_set_cache_size(format_bytes(db_c.cache_size_bytes()).into());
                w.set_toast_message("Кэш очищен (установленные приложения сохранены)".into());
            }
        });
    }

    // Dismiss toast
    {
        let w_weak = win.as_weak();
        win.on_dismiss_toast(move || {
            if let Some(w) = w_weak.upgrade() {
                w.set_toast_message("".into());
            }
        });
    }

    win.run()?;
    Ok(())
}
