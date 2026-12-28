#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod app;
#[cfg(target_os = "linux")]
mod scroll;

use anyhow::Result;
use app::icons::{IconLoader, ReadmeImageLoader};
#[cfg(feature = "screenshots")]
use app::screenshot::run_headless_screenshot;
use app::state::{
    AppState, SHORT_FEED_PREFETCH_THRESHOLD, append_catalog_batch_ui, apply_catalog_snapshot_ui,
    apply_feed_flags_ui, apply_readme_chunk_ui, extend_readme_chunk_ui,
    refresh_catalog_badges_from_state, refresh_releases_ui, refresh_selected_release_assets,
    snapshot_catalog_ui, snapshot_feed_flags, to_ui_app_item, update_selected_asset_cta,
};
use app::{
    ToastLevel, ToastManager, apply_locale_to_window, apply_theme_to_window, copy_to_clipboard,
    open_external_url, read_from_clipboard, sync_settings_to_ui, total_cache_size_text,
    update_accounts_summary_ui, update_waybar_provider_badge,
};
use gitshelf::aur::{self, AUR, Aur};
use gitshelf::catalog::{SEARCH_PER_PAGE, filter_catalog, merge_unique_apps};
use gitshelf::config::{AppConfig, TranslateProviderKind};
use gitshelf::db::{NewsBatch, StoreDb};
use gitshelf::forge::Forge;
use gitshelf::github::GitHubClient;
use gitshelf::gitlab::GitLab;
use gitshelf::i18n::{Lang, LangPref};
use gitshelf::image_cache::ImageCache;
use gitshelf::installer::{
    AppInstaller, DownloadAuth, InstallOutcome, InstallPaths, is_direct_managed_install,
};
use gitshelf::models::{ReadmeDocument, format_compact_count};
use gitshelf::readme_parser::{RepoContext, parse_readme};
use gitshelf::sources::{FLATHUB, Flathub, SourceProvider};
use gitshelf::theme::OmarchyTheme;
use gitshelf::theme::spawn_theme_watcher;
use gitshelf::translate::TranslateEngine;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

slint::include_modules!();

fn main() -> Result<()> {
    let log_filter = std::env::var("GITSHELF_LOG_LEVEL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            std::env::var("RUST_LOG")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .map(|v| {
            let trimmed = v.trim();
            if trimmed.contains('=') {
                trimmed.to_string()
            } else {
                format!("gitshelf={trimmed}")
            }
        })
        .unwrap_or_else(|| "gitshelf=info".to_string());
    let env_filter = tracing_subscriber::EnvFilter::try_new(&log_filter)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("gitshelf=info"));
    tracing_subscriber::fmt().with_env_filter(env_filter).init();

    // Check CLI headless screenshot mode: `gitshelf --screenshot out.png [--view grid|list|detail|aur|settings|settings-system] [--lang en|ru|ua|zh]`
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("gitshelf {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    #[cfg(not(feature = "screenshots"))]
    if args.iter().any(|a| a == "--screenshot") {
        anyhow::bail!("Build GitShelf with `--features screenshots` to use `--screenshot`");
    }
    #[cfg(feature = "screenshots")]
    if let Some(pos) = args.iter().position(|a| a == "--screenshot") {
        let out_path = args.get(pos + 1).cloned().unwrap_or_else(|| {
            std::env::temp_dir()
                .join("gitshelf.png")
                .to_string_lossy()
                .into_owned()
        });
        let view = args
            .iter()
            .position(|a| a == "--view")
            .and_then(|p| args.get(p + 1))
            .map(|s| s.as_str())
            .unwrap_or("grid");
        let lang = args
            .iter()
            .position(|a| a == "--lang")
            .and_then(|p| args.get(p + 1))
            .map(|s| s.as_str())
            .unwrap_or("en");
        return run_headless_screenshot(&out_path, view, lang);
    }

    let rt = Arc::new(Runtime::new()?);
    let config = AppConfig::load();
    #[cfg(target_os = "linux")]
    slint::BackendSelector::new()
        .with_winit_custom_application_handler(scroll::TouchpadScroll::default())
        .select()?;
    let db = StoreDb::open_default()?;
    let installed = db.list_installed().unwrap_or_default();
    let theme = OmarchyTheme::load_live();

    let gh = GitHubClient::new(db.clone(), config.effective_github_token())?;
    let aur = Aur::default();
    let translator = TranslateEngine::new(db.clone())?;
    let installer = AppInstaller::new(db.clone(), InstallPaths::default_user())?;
    let image_cache = ImageCache::new()?;
    let icon_loader = IconLoader::new(image_cache.clone());
    let readme_images = ReadmeImageLoader::new(image_cache.clone(), rt.handle().clone());
    let toast = ToastManager::new();

    // Prune expired SQLite cache entries in the background on startup
    {
        let db_prune = db.clone();
        rt.spawn_blocking(move || {
            let _ = db_prune.prune_expired_caches(7 * 86_400, 30 * 86_400, 90 * 86_400);
        });
    }

    let mut initial = AppState::new(config.clone(), installed, theme.is_light);
    db.record_news(&initial.seed_apps, NewsBatch::Seed)?;
    initial.sync_news(&db, false)?;
    let state = Arc::new(Mutex::new(initial));

    let win = MainWindow::new()?;
    apply_theme_to_window(&win, &theme);

    // Live Omarchy theme watcher
    let win_weak_theme = win.as_weak();
    let state_theme = state.clone();
    let readme_imgs_theme = readme_images.clone();
    let _theme_watcher = spawn_theme_watcher(move |new_theme| {
        let st_ui = state_theme.clone();
        let weak = win_weak_theme.clone();
        let imgs = readme_imgs_theme.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = weak.upgrade() {
                apply_theme_to_window(&w, &new_theme);
                let chunk = {
                    let mut st = st_ui.lock().unwrap();
                    let light_changed = st.is_light_theme != new_theme.is_light;
                    st.is_light_theme = new_theme.is_light;
                    if light_changed && st.current_app.is_some() {
                        Some(st.prepare_readme_initial_chunk(Some(&imgs)))
                    } else {
                        None
                    }
                };
                if let Some(chunk) = chunk {
                    apply_readme_chunk_ui(&w, chunk, &imgs);
                }
            }
        });
    });

    // Initial UI sync
    {
        let (host, host_label, collapsed, view_mode, cfg_snap, cat_snap) = {
            let st = state.lock().unwrap();
            (
                st.host.clone(),
                st.host.label(),
                st.config.ui.sidebar_collapsed,
                st.config.ui.view_mode.clone(),
                st.config.clone(),
                snapshot_catalog_ui(&st, Some(&icon_loader)),
            )
        };
        let init_lang = cfg_snap.effective_lang();
        apply_locale_to_window(&win, init_lang, &host);
        win.set_last_sync_text(init_lang.ui().notif_never_checked.into());
        win.set_host_label(host_label.into());
        win.set_is_linux_host(host.is_linux());
        win.set_host_os_id(host.platform_id().into());
        win.set_host_os_chip(host.os_chip_label().into());
        win.set_selected_platform(host.platform_id().into());
        win.set_app_version(env!("CARGO_PKG_VERSION").into());
        win.set_sidebar_collapsed(collapsed);
        win.set_view_mode(view_mode.into());
        sync_settings_to_ui(&win, &cfg_snap, &db, Some(&image_cache));
        update_accounts_summary_ui(&win, init_lang);
        apply_catalog_snapshot_ui(&win, cat_snap, Some((&icon_loader, &rt)));
        if let Some(ref err) = cfg_snap.load_error {
            toast.show(
                &win,
                format!("config.toml повреждён, автосохранение отключено: {err}"),
                ToastLevel::Warn,
            );
        }
    }

    // Cross-platform clipboard bridge (Wayland/X11, pbcopy/pbpaste, PowerShell)
    {
        let cb = win.global::<ClipboardBridge>();
        cb.on_read_text(|| read_from_clipboard().into());
        cb.on_write_text(|text| copy_to_clipboard(text.as_str()));
    }

    // Periodic background sync (installed app updates + news)
    app::sync::spawn_background_sync(
        gh.clone(),
        db.clone(),
        state.clone(),
        icon_loader.clone(),
        rt.clone(),
        toast.clone(),
        win.as_weak(),
    );

    // Background startup: verify GitHub, GitLab & Forgejo profiles in parallel
    {
        let gh_c = gh.clone();
        let st_startup = state.clone();
        let cfg_startup = state.lock().unwrap().config.clone();
        let weak = win.as_weak();
        rt.spawn(async move {
            let gl_client = GitLab::from_config(&cfg_startup).ok();
            let fg_client = Forge::from_config(&cfg_startup).ok();
            let (gh_res, gl_res, fg_res) = tokio::join!(
                gh_c.fetch_profile(),
                async {
                    match gl_client {
                        Some(ref gl) if gl.has_token() => gl.fetch_profile().await.ok(),
                        _ => None,
                    }
                },
                async {
                    match fg_client {
                        Some(ref fg) if fg.has_token() => fg.fetch_profile().await.ok(),
                        _ => None,
                    }
                }
            );
            let w = weak.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(win) = w.upgrade() {
                    if let Ok(prof) = gh_res {
                        win.set_gh_authenticated(prof.authenticated);
                        win.set_gh_login(prof.login.into());
                        win.set_rate_limit_text(
                            format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit).into(),
                        );
                    }
                    if let Some(prof) = gl_res {
                        win.set_gitlab_authenticated(prof.authenticated);
                        win.set_gitlab_login(prof.login.into());
                    }
                    if let Some(prof) = fg_res {
                        win.set_forge_authenticated(prof.authenticated);
                        win.set_forge_login(prof.login.into());
                    }
                    let lang = st_startup.lock().unwrap().lang();
                    update_accounts_summary_ui(&win, lang);
                }
            });
        });
    }

    // Helper: load app details asynchronously when selected
    let load_app_detail = {
        let db = db.clone();
        let rt = rt.clone();
        let gh = gh.clone();
        let aur = aur.clone();
        let tr = translator.clone();
        let readme_imgs = readme_images.clone();
        let icons = icon_loader.clone();
        let state = state.clone();
        let weak = win.as_weak();

        move |full_name: String| {
            let (app, detail_gen, detail_cancel, cfg_snap, source_kind) = {
                let mut st = state.lock().unwrap();
                let Some(found) = st.find_app(&full_name) else {
                    return;
                };
                if let Some(prev) = st.detail_cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                st.detail_cancel = Some(cancel.clone());
                st.detail_generation = st.detail_generation.wrapping_add(1);
                let gen_id = st.detail_generation;
                st.current_app = Some(found.clone());
                st.releases.clear();
                st.channel = "stable".into();
                st.filtered_releases.clear();
                st.selected_release_idx = 0;
                st.ranked_assets.clear();
                st.selected_asset_idx = 0;
                st.show_all_platforms = false;
                st.readme_doc = ReadmeDocument::default();
                st.changelog_blocks.clear();
                st.readme_tab = "overview".into();
                st.readme_expanded_all = false;
                st.readme_shown_source_count = 0;
                st.readme_shown_images = 0;
                st.translated = false;
                st.translated_blocks = None;
                let src = st.source_kind_for(&found.owner);
                (found, gen_id, cancel, st.config.clone(), src)
            };

            if let Some(w) = weak.upgrade() {
                let (
                    inst_present,
                    inst_update,
                    inst_ver,
                    lang,
                    host_hdr,
                    active_inst,
                    is_uninstalling,
                ) = {
                    let st = state.lock().unwrap();
                    let lang = st.lang();
                    let key_lower = app.full_name().to_lowercase();
                    let inst = st.installed_map.get(&key_lower);
                    (
                        inst.is_some(),
                        inst.map(|i| i.has_update()).unwrap_or(false),
                        inst.map(|i| i.version.clone()).unwrap_or_default(),
                        lang,
                        lang.format_asset_header_for_host(&st.host.label()),
                        st.active_install_for(&app.full_name()).cloned(),
                        st.active_uninstalls.contains(&key_lower),
                    )
                };
                let initial_plats: Vec<SharedString> = app
                    .platforms
                    .iter()
                    .map(|p| p.to_uppercase().into())
                    .collect();
                let cached_icon = icons.get_image(&app.full_name());
                let has_icon = cached_icon.is_some();
                w.set_detail_open(true);
                w.set_selected_full_name(app.full_name().into());
                w.set_detail_name(app.name.clone().into());
                w.set_detail_owner(app.owner.clone().into());
                w.set_aur_enabled(false);
                w.set_detail_gitlab(GitLab::for_owner_with_config(&app.owner, &cfg_snap).is_some());
                w.set_detail_forge(app.owner.contains('/'));
                w.set_detail_initials(app.initials().into());
                w.set_detail_icon(cached_icon.unwrap_or_default());
                w.set_detail_has_icon(has_icon);
                if !has_icon {
                    let url = app.effective_avatar_url();
                    if !url.is_empty() {
                        icons.prefetch(
                            &rt,
                            weak.clone(),
                            vec![(app.full_name().to_lowercase(), url)],
                        );
                    }
                }
                w.set_detail_description(app.description.clone().into());
                w.set_detail_supported_platforms(ModelRc::from(Rc::new(VecModel::from(
                    initial_plats,
                ))));
                w.set_detail_license(app.license.clone().into());
                w.set_detail_pushed(lang.format_relative_date(&app.pushed_at).into());
                w.set_detail_stars(format_compact_count(app.stars).into());
                w.set_detail_forks(format_compact_count(app.forks).into());
                w.set_detail_issues(format_compact_count(app.open_issues).into());
                w.set_detail_installed(inst_present);
                w.set_detail_has_update(inst_update);
                w.set_detail_installed_version(inst_ver.into());
                if let Some(ai) = active_inst {
                    w.set_detail_installing(true);
                    w.set_detail_install_progress(ai.progress);
                    w.set_detail_install_stage(ai.stage.into());
                } else {
                    w.set_detail_installing(false);
                    w.set_detail_install_progress(0.0);
                    w.set_detail_install_stage("".into());
                }
                w.set_detail_uninstalling(is_uninstalling);
                w.set_detail_starred(false);
                w.set_detail_star_busy(false);
                w.set_detail_translating(false);
                w.set_detail_channel("stable".into());
                w.set_detail_show_all_platforms(false);
                w.set_detail_asset_header(host_hdr.into());
                w.set_detail_versions(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
                w.set_detail_assets(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
                w.set_detail_asset_badge(lang.ui().action_loading.into());
                w.set_detail_install_label(lang.ui().action_loading.into());
                w.set_detail_install_target("—".into());
                w.set_detail_source_only(false);
                w.set_detail_install_command("".into());
                w.set_detail_has_install_guide(false);
                w.set_detail_readme_tab("overview".into());
                w.set_detail_readme_loading(true);
                w.set_detail_readme_hidden_count(0);
                w.set_detail_translated(false);
                w.set_detail_readme_blocks(ModelRc::from(Rc::new(
                    VecModel::<UiReadmeBlock>::default(),
                )));
                w.set_status_text(format!("LOADING {}", app.name).into());
            }

            let db_c = db.clone();
            let gh_c = gh.clone();
            let tr_c = tr.clone();
            let readme_imgs_c = readme_imgs.clone();
            let st_c = state.clone();
            let aur_c = aur.clone();
            let w_weak = weak.clone();
            let owner = app.owner.clone();
            let repo = app.repo.clone();
            let target_full = app.full_name();

            rt.spawn(async move {
                let fetch_fut = async {
                    if owner == AUR {
                        aur_c.fetch_details_cached(&db_c, &app).await
                    } else if owner == FLATHUB {
                        Flathub.fetch_details_cached(&db_c, &app).await
                    } else if let Some(lab) = GitLab::for_owner_with_config(&owner, &cfg_snap) {
                        lab.fetch_details_cached(&db_c, &app).await
                    } else if owner.contains('/') {
                        match Forge::for_owner_with_config(&owner, &cfg_snap) {
                            Ok(forge) => forge.fetch_details_cached(&db_c, &app).await,
                            Err(err) => Err(err),
                        }
                    } else {
                        gh_c.fetch_details(&app).await
                    }
                };
                let result = tokio::select! {
                    biased;
                    _ = detail_cancel.cancelled() => return,
                    res = fetch_fut => res,
                };
                let details = match result {
                    Ok(data) => data,
                    Err(err) => {
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_weak.upgrade() {
                                let (matches, lang) = {
                                    let s = st_c.lock().unwrap();
                                    (s.detail_generation == detail_gen, s.lang())
                                };
                                if matches {
                                    w.set_detail_readme_loading(false);
                                    w.set_status_text("ERROR".into());
                                    w.set_detail_asset_badge(
                                        if owner == AUR { "AUR" } else { "ERROR" }.into(),
                                    );
                                    w.set_detail_install_label(lang.ui().action_no_data.into());
                                    w.set_detail_install_target(format!("{err}").into());
                                    w.set_toast_message(format!("{owner}: {err}").into());
                                }
                            }
                        });
                        return;
                    }
                };
                let (rem, lim) = gh_c.rate_limit();
                let aur_status = if owner == AUR {
                    Some(aur::status(&details.app).await)
                } else {
                    None
                };
                let parsed_doc = parse_readme(
                    &details.readme,
                    &RepoContext::with_source(
                        &owner,
                        &repo,
                        &details.app.default_branch,
                        source_kind,
                    ),
                );
                let releases = details.releases;
                let starred = details.starred;

                let (auto_tr, tr_cfg) = {
                    let mut st = st_c.lock().unwrap();
                    if st.detail_generation != detail_gen {
                        return;
                    }
                    st.current_app = Some(details.app);
                    st.releases = releases;
                    st.readme_doc = parsed_doc.clone();
                    (
                        st.config.translation.auto_translate
                            && st.config.translation.provider != TranslateProviderKind::Disabled,
                        st.config.translation.clone(),
                    )
                };

                // Update UI with releases + parsed README (inline images load asynchronously in place)
                let partial_error = details.partial_error.clone();
                let w1 = w_weak.clone();
                let st1 = st_c.clone();
                let imgs1 = readme_imgs_c.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w1.upgrade() {
                        let mut st = st1.lock().unwrap();
                        if st.detail_generation == detail_gen {
                            if let Some(ref cur) = st.current_app {
                                let lang = st.lang();
                                w.set_detail_description(cur.description.clone().into());
                                w.set_detail_stars(format_compact_count(cur.stars).into());
                                w.set_detail_forks(format_compact_count(cur.forks).into());
                                w.set_detail_issues(format_compact_count(cur.open_issues).into());
                                w.set_detail_license(cur.license.clone().into());
                                w.set_detail_pushed(
                                    lang.format_relative_date(&cur.pushed_at).into(),
                                );
                            }
                            w.set_detail_starred(starred);
                            w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                            if let Some(status) = aur_status {
                                w.set_detail_asset_badge("AUR".into());
                                w.set_detail_install_target(status.versions.into());
                                w.set_detail_install_label(status.action.into());
                                w.set_aur_enabled(status.enabled);
                            } else {
                                refresh_releases_ui(&w, &mut st, &imgs1);
                            }
                            let chunk = st.prepare_readme_initial_chunk(Some(&imgs1));
                            drop(st);
                            apply_readme_chunk_ui(&w, chunk, &imgs1);
                            w.set_detail_readme_loading(false);
                            if let Some(err_msg) = partial_error {
                                w.set_status_text("PARTIAL ERROR".into());
                                w.set_detail_install_target(err_msg.clone().into());
                                w.set_toast_message(err_msg.into());
                            } else {
                                w.set_status_text("READY".into());
                            }
                        }
                    }
                });

                // Auto-translate if enabled in settings
                if auto_tr {
                    let raw_blocks = parsed_doc.overview_blocks.clone();
                    if let Ok(translated) = tr_c
                        .translate_blocks(&format!("{target_full}:overview"), &raw_blocks, &tr_cfg)
                        .await
                    {
                        let w_tr = w_weak.clone();
                        let st_tr = st_c.clone();
                        let imgs_tr = readme_imgs_c.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_tr.upgrade() {
                                let chunk = {
                                    let mut st = st_tr.lock().unwrap();
                                    if st.detail_generation == detail_gen
                                        && st.readme_tab == "overview"
                                    {
                                        st.translated = true;
                                        st.translated_blocks = Some(translated);
                                        Some(st.prepare_readme_initial_chunk(Some(&imgs_tr)))
                                    } else {
                                        None
                                    }
                                };
                                if let Some(chunk) = chunk {
                                    w.set_detail_translated(true);
                                    apply_readme_chunk_ui(&w, chunk, &imgs_tr);
                                }
                            }
                        });
                    }
                }
            });
        }
    };

    // Helper: load next page for infinite scroll (Discovery / New / Popular / Search / Starred)
    let load_next_page = {
        let db = db.clone();
        let aur = aur.clone();
        let rt = rt.clone();
        let gh = gh.clone();
        let icons = icon_loader.clone();
        let state = state.clone();
        let weak = win.as_weak();

        move || {
            let (feed_gen, feed_cancel) = {
                let mut s = state.lock().unwrap();
                if s.feed.loading_more || !s.feed.cursor.has_more {
                    return;
                }
                if let Some(prev) = s.feed.cancel.take() {
                    prev.cancel();
                }
                let cancel = CancellationToken::new();
                s.feed.cancel = Some(cancel.clone());
                s.feed.loading_more = true;
                s.feed.load_error = None;
                (s.feed.generation, cancel)
            };

            if let Some(w) = weak.upgrade() {
                w.set_catalog_loading_more(true);
                w.set_catalog_load_error("".into());
                w.set_status_text("LOADING MORE…".into());
            }

            let gh_c = gh.clone();
            let db = db.clone();
            let aur = aur.clone();
            let ic_c = icons.clone();
            let rt_c = rt.clone();
            let st_c = state.clone();
            let w_weak = weak.clone();

            rt.spawn(async move {
                const MAX_EMPTY_HOPS: u8 = 3;
                for hop in 0..MAX_EMPTY_HOPS {
                    if feed_cancel.is_cancelled() {
                        return;
                    }
                    let (
                        nav,
                        filter,
                        page,
                        cursor,
                        starred_cur,
                        live_search,
                        force_refresh,
                        cfg_snap,
                    ) = {
                        let s = st_c.lock().unwrap();
                        if s.feed.generation != feed_gen {
                            return;
                        }
                        (
                            s.filter.nav_section.clone(),
                            s.filter.clone(),
                            s.feed.cursor.next_page,
                            s.feed.cursor.clone(),
                            s.feed.starred.clone(),
                            s.feed.live_search,
                            s.feed.force_refresh,
                            s.config.clone(),
                        )
                    };

                    let mut notice = String::new();
                    let mut next_starred_cur: Option<app::state::StarredCursors> = None;
                    let (res, supports_star_cursor) = if nav == "starred" {
                        let gl_opt = GitLab::from_config(&cfg_snap)
                            .ok()
                            .filter(GitLab::has_token);
                        let fg_opt = Forge::from_config(&cfg_snap).ok().filter(Forge::has_token);
                        let gh_active = starred_cur.gh_more && gh_c.current_token().is_some();
                        let gl_active = starred_cur.gl_more && gl_opt.is_some();
                        let fg_active = starred_cur.fg_more && fg_opt.is_some();

                        let (gh_res, gl_res, fg_res) = tokio::join!(
                            async {
                                if gh_active || (!gl_active && !fg_active && starred_cur.gh_more) {
                                    Some(
                                        gh_c.fetch_user_starred_page(
                                            starred_cur.gh_page,
                                            SEARCH_PER_PAGE,
                                        )
                                        .await,
                                    )
                                } else {
                                    None
                                }
                            },
                            async {
                                if gl_active {
                                    match gl_opt {
                                        Some(ref gl) => Some(
                                            gl.fetch_user_starred_page(starred_cur.gl_page, 50)
                                                .await,
                                        ),
                                        None => None,
                                    }
                                } else {
                                    None
                                }
                            },
                            async {
                                if fg_active {
                                    match fg_opt {
                                        Some(ref fg) => Some(
                                            fg.fetch_user_starred_page(starred_cur.fg_page, 50)
                                                .await,
                                        ),
                                        None => None,
                                    }
                                } else {
                                    None
                                }
                            }
                        );

                        let mut updated = starred_cur.clone();
                        let mut merged_items = Vec::new();
                        let mut merged_raw = 0usize;
                        let mut any_ok = false;
                        let mut first_err: Option<anyhow::Error> = None;

                        match gh_res {
                            Some(Ok(p)) => {
                                any_ok = true;
                                merged_raw += p.raw_count;
                                merged_items.extend(p.items);
                                if p.has_next_page && p.raw_count > 0 {
                                    updated.gh_page = updated.gh_page.saturating_add(1);
                                    updated.gh_more = true;
                                } else {
                                    updated.gh_more = false;
                                }
                            }
                            Some(Err(err)) => {
                                updated.gh_more = false;
                                first_err.get_or_insert(err);
                            }
                            None => {
                                if gh_c.current_token().is_none() {
                                    updated.gh_more = false;
                                }
                            }
                        }

                        match gl_res {
                            Some(Ok(p)) => {
                                any_ok = true;
                                merged_raw += p.raw_count;
                                merged_items.extend(p.items);
                                if p.has_next_page && p.raw_count > 0 {
                                    updated.gl_page = updated.gl_page.saturating_add(1);
                                    updated.gl_more = true;
                                } else {
                                    updated.gl_more = false;
                                }
                            }
                            Some(Err(err)) => {
                                updated.gl_more = false;
                                first_err.get_or_insert(err);
                            }
                            None => {
                                if gl_opt.is_none() {
                                    updated.gl_more = false;
                                }
                            }
                        }

                        match fg_res {
                            Some(Ok(p)) => {
                                any_ok = true;
                                merged_raw += p.raw_count;
                                merged_items.extend(p.items);
                                if p.has_next_page && p.raw_count > 0 {
                                    updated.fg_page = updated.fg_page.saturating_add(1);
                                    updated.fg_more = true;
                                } else {
                                    updated.fg_more = false;
                                }
                            }
                            Some(Err(err)) => {
                                updated.fg_more = false;
                                first_err.get_or_insert(err);
                            }
                            None => {
                                if fg_opt.is_none() {
                                    updated.fg_more = false;
                                }
                            }
                        }

                        let has_more_any = updated.has_any_more();
                        next_starred_cur = Some(updated);
                        let merged = if any_ok {
                            Ok(gitshelf::github::PagedRepos {
                                raw_count: merged_raw,
                                items: merged_items,
                                total_count: None,
                                has_next_page: has_more_any,
                                min_stars: None,
                            })
                        } else if let Some(err) = first_err {
                            Err(err)
                        } else {
                            Ok(gitshelf::github::PagedRepos {
                                raw_count: 0,
                                items: Vec::new(),
                                total_count: Some(0),
                                has_next_page: false,
                                min_stars: None,
                            })
                        };
                        (merged, false)
                    } else {
                        let result = tokio::select! {
                            biased;
                            _ = feed_cancel.cancelled() => return,
                            r = async {
                                if nav == "aur" {
                                    aur.search_cached(&db, &filter, &cursor, force_refresh).await
                                } else if nav == "flathub" {
                                    Flathub.search_cached(&db, &filter, &cursor, force_refresh).await
                                } else if nav == "gitlab" {
                                    match GitLab::from_config(&cfg_snap) {
                                        Ok(lab) => lab
                                            .catalog_page(&db, &filter, &cursor, force_refresh)
                                            .await
                                            .map(|(page, info)| {
                                                notice = info;
                                                (page, false)
                                            }),
                                        Err(err) => Err(err),
                                    }
                                } else if nav == "forge" {
                                    match Forge::from_config(&cfg_snap) {
                                        Ok(forge) => forge.catalog_page(&db, &filter, &cursor).await.map(
                                            |(page, info)| {
                                                notice = info;
                                                (page, false)
                                            },
                                        ),
                                        Err(err) => Err(err),
                                    }
                                } else if force_refresh && page == 1 {
                                    match cursor.search_plan(&filter, live_search) {
                                        Some(plan) => gh_c
                                            .search_repositories_page_fresh(
                                                &plan.query,
                                                plan.sort,
                                                cursor.next_page,
                                                SEARCH_PER_PAGE,
                                                plan.filter_non_apps,
                                            )
                                            .await
                                            .map(|p| (p, plan.supports_star_cursor)),
                                        None => Err(anyhow::anyhow!("Нет следующей страницы")),
                                    }
                                } else {
                                    gh_c.search(&filter, &cursor, live_search).await
                                }
                            } => r,
                        };
                        match result {
                            Ok((page, supports)) => (Ok(page), supports),
                            Err(err) => (Err(err), false),
                        }
                    };

                    let (rem, lim) = gh_c.rate_limit();

                    match res {
                        Ok(paged) => {
                            if feed_cancel.is_cancelled() {
                                return;
                            }
                            if nav == "new"
                                && filter.query.is_empty()
                                && let Err(err) = db
                                    .record_news_async(paged.items.clone(), NewsBatch::ViewedPage)
                                    .await
                            {
                                tracing::warn!("Не удалось сохранить страницу новинок: {err}");
                            }
                            let (visible_added, should_continue, show_starred_guest_hint) = {
                                let mut s = st_c.lock().unwrap();
                                if s.feed.generation != feed_gen {
                                    return;
                                }

                                if !notice.is_empty() {
                                    s.feed.notice = notice;
                                }
                                let raw_count = paged.raw_count;
                                let min_stars = paged.min_stars;
                                let has_next = paged.has_next_page;

                                let added = if nav == "starred" {
                                    let mut incoming = paged.items;
                                    gitshelf::catalog::sort_catalog(
                                        &mut incoming,
                                        &s.filter.sort_by,
                                    );
                                    let mut seen = std::mem::take(&mut s.feed.seen_keys);
                                    let newly =
                                        merge_unique_apps(&mut seen, &mut s.starred_apps, incoming);
                                    s.feed.seen_keys = seen;
                                    if let Some(next_st) = next_starred_cur.take() {
                                        s.feed.starred = next_st;
                                        s.feed.cursor.has_more = s.feed.starred.has_any_more();
                                        if s.feed.cursor.has_more {
                                            s.feed.cursor.next_page =
                                                s.feed.cursor.next_page.saturating_add(1);
                                        }
                                    } else if has_next && raw_count > 0 {
                                        s.feed.cursor.next_page =
                                            s.feed.cursor.next_page.saturating_add(1);
                                        s.feed.cursor.has_more = true;
                                    } else {
                                        s.feed.cursor.has_more = false;
                                    }
                                    filter_catalog(&newly, &s.filter)
                                } else {
                                    let mut incoming = paged.items;
                                    if !matches!(nav.as_str(), "aur" | "flathub") {
                                        gitshelf::catalog::sort_catalog(
                                            &mut incoming,
                                            &s.filter.sort_by,
                                        );
                                    }
                                    let mut seen = std::mem::take(&mut s.feed.seen_keys);
                                    let newly = merge_unique_apps(
                                        &mut seen,
                                        &mut s.feed.remote_apps,
                                        incoming,
                                    );
                                    s.feed.seen_keys = seen;

                                    let filter_snap = s.filter.clone();
                                    let is_live = s.feed.live_search;
                                    if matches!(
                                        nav.as_str(),
                                        "aur" | "flathub" | "forge" | "gitlab"
                                    ) {
                                        s.feed.cursor.has_more = has_next;
                                        s.feed.cursor.next_page += 1;
                                    } else {
                                        s.feed.cursor.advance_search_page(
                                            &filter_snap,
                                            is_live,
                                            supports_star_cursor,
                                            SEARCH_PER_PAGE,
                                            raw_count,
                                            min_stars,
                                            has_next,
                                        );
                                    }
                                    newly
                                };

                                let should_continue = added.is_empty()
                                    && s.feed.cursor.has_more
                                    && hop + 1 < MAX_EMPTY_HOPS;
                                if !should_continue {
                                    s.feed.loading_more = false;
                                }
                                let guest_hint = nav == "starred"
                                    && s.starred_apps.is_empty()
                                    && gh_c.current_token().is_none();
                                (added, should_continue, guest_hint)
                            };

                            if should_continue {
                                continue;
                            }

                            let st_ui = st_c.clone();
                            let ic_ui = ic_c.clone();
                            let rt_ui = rt_c.clone();
                            let w_ui = w_weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_ui.upgrade() {
                                    let s = st_ui.lock().unwrap();
                                    if s.feed.generation != feed_gen {
                                        return;
                                    }
                                    // Append newly fetched pages below the existing list so
                                    // visible tiles and scroll position never shift on pagination.
                                    if w.get_catalog_items().row_count() > 0 {
                                        let start = w.get_catalog_items().row_count();
                                        let mut missing = Vec::new();
                                        let batch = visible_added
                                            .iter()
                                            .enumerate()
                                            .map(|(i, app)| {
                                                let key = app.full_name().to_lowercase();
                                                let img = ic_ui.get_image(&key);
                                                if img.is_none() {
                                                    let url = app.effective_avatar_url();
                                                    if !url.is_empty() {
                                                        missing.push((key.clone(), url));
                                                    }
                                                }
                                                to_ui_app_item(
                                                    app,
                                                    start + i,
                                                    s.installed_map.get(&key),
                                                    img,
                                                )
                                            })
                                            .collect();
                                        let flags = snapshot_feed_flags(&s);
                                        drop(s);
                                        append_catalog_batch_ui(&w, batch, &flags, &ic_ui);
                                        ic_ui.prefetch(&rt_ui, w.as_weak(), missing);
                                    } else {
                                        let snap = snapshot_catalog_ui(&s, Some(&ic_ui));
                                        drop(s);
                                        apply_catalog_snapshot_ui(&w, snap, Some((&ic_ui, &rt_ui)));
                                    }
                                    w.set_searching(false);
                                    update_waybar_provider_badge(&w, &nav, (rem, lim));
                                    w.set_status_text("READY".into());
                                    if show_starred_guest_hint && !w.get_authenticated() {
                                        let lang = st_ui.lock().unwrap().lang();
                                        w.set_toast_message(lang.ui().toast_starred_hint.into());
                                    }
                                }
                            });
                            break;
                        }
                        Err(e) => {
                            let msg = format!("{e}");
                            {
                                let mut s = st_c.lock().unwrap();
                                if s.feed.generation != feed_gen {
                                    return;
                                }
                                s.feed.loading_more = false;
                                s.feed.load_error = Some(msg.clone());
                            }
                            let st_ui = st_c.clone();
                            let w_ui = w_weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_ui.upgrade() {
                                    let flags = {
                                        let s = st_ui.lock().unwrap();
                                        if s.feed.generation != feed_gen {
                                            return;
                                        }
                                        snapshot_feed_flags(&s)
                                    };
                                    apply_feed_flags_ui(&w, &flags);
                                    w.set_searching(false);
                                    w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                                    w.set_status_text("LOAD ERROR".into());
                                    w.set_toast_message(msg.into());
                                }
                            });
                            break;
                        }
                    }
                }
            });
        }
    };

    // --- Wire UI Callbacks ---

    // Infinite scroll / Load more trigger
    {
        let load_more = load_next_page.clone();
        win.on_load_more(move || {
            load_more();
        });
    }

    // Sidebar toggle
    {
        let st = state.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_toggle_sidebar(move || {
            if let Some(w) = w_weak.upgrade() {
                let next = !w.get_sidebar_collapsed();
                w.set_sidebar_collapsed(next);
                let save_err = {
                    let mut s = st.lock().unwrap();
                    s.config.ui.sidebar_collapsed = next;
                    s.config.save().err()
                };
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving sidebar state: {err}");
                    toast_c.show(&w, format!("{err}"), ToastLevel::Warn);
                }
            }
        });
    }

    // Navigation section switch
    {
        let db = db.clone();
        let gh_c = gh.clone();
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_select_nav(move |nav| {
            let mut nav_str = nav.to_string();
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                let is_linux_host = st.lock().unwrap().host.is_linux();
                if !is_linux_host && matches!(nav_str.as_str(), "aur" | "flathub") {
                    nav_str = "discover".to_string();
                }
                w.set_active_nav(nav_str.as_str().into());
                update_waybar_provider_badge(&w, &nav_str, gh_c.rate_limit());
                if nav_str == "settings" {
                    st.lock().unwrap().close_detail();
                    w.set_detail_open(false);
                    return;
                }
                let (snap, should_fetch, feed_gen) = {
                    let mut s = st.lock().unwrap();
                    s.close_detail();
                    if matches!(nav_str.as_str(), "aur" | "flathub")
                        && !matches!(s.filter.platform.as_str(), "all" | "linux")
                    {
                        s.filter.platform = "linux".into();
                        w.set_selected_platform("linux".into());
                    }
                    s.filter.nav_section = nav_str.clone();
                    if nav_str == "starred" {
                        s.reset_starred_feed();
                    } else {
                        s.reset_feed(false);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = matches!(nav_str.as_str(), "starred" | "new")
                        || (s.feed.cursor.has_more
                            && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD);
                    (snap, fetch, s.feed.generation)
                };
                w.set_detail_open(false);
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                if nav_str == "new" {
                    let db_bg = db.clone();
                    let st_bg = st.clone();
                    let ic_bg = ic.clone();
                    let rt_bg = rt_c.clone();
                    let w_bg = w_weak.clone();
                    rt_c.spawn(async move {
                        let res = db_bg.unread_news_async(false).await;
                        let _ = slint::invoke_from_event_loop(move || {
                            let Some(w) = w_bg.upgrade() else { return };
                            match res {
                                Ok(pending) => {
                                    let mut s = st_bg.lock().unwrap();
                                    let still_new = s.filter.nav_section == "new"
                                        && s.feed.generation == feed_gen;
                                    let before = s.feed.remote_apps.len();
                                    s.apply_unread_news(pending, still_new);
                                    let snap = (still_new && s.feed.remote_apps.len() != before)
                                        .then(|| snapshot_catalog_ui(&s, Some(&ic_bg)));
                                    let notifs = snap
                                        .is_none()
                                        .then(|| crate::app::state::snapshot_notifications(&s));
                                    drop(s);
                                    if still_new {
                                        let db_mark = db_bg.clone();
                                        let w_mark = w_bg.clone();
                                        rt_bg.spawn(async move {
                                            if let Err(err) = db_mark.unread_news_async(true).await
                                            {
                                                let _ = slint::invoke_from_event_loop(move || {
                                                    if let Some(w) = w_mark.upgrade() {
                                                        w.set_toast_message(
                                                            format!("Не удалось сохранить просмотр: {err}")
                                                                .into(),
                                                        );
                                                    }
                                                });
                                            }
                                        });
                                    }
                                    if let Some(snap) = snap {
                                        apply_catalog_snapshot_ui(&w, snap, Some((&ic_bg, &rt_bg)));
                                    } else if let Some(notifs) = notifs {
                                        crate::app::state::apply_notifications_ui(&w, notifs);
                                    }
                                }
                                Err(err) => {
                                    w.set_toast_message(
                                        format!("Не удалось прочитать новинки: {err}").into(),
                                    );
                                }
                            }
                        });
                    });
                }
                should_fetch
            } else {
                false
            };

            if should_fetch {
                load_more();
            }
        });
    }

    // Platform filter
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_select_platform(move |plat| {
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                let was_settings = w.get_active_nav() == "settings";
                w.set_selected_platform(plat.clone());
                if was_settings {
                    w.set_active_nav("discover".into());
                }
                let (snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    s.filter.platform = plat.to_string();
                    if was_settings {
                        s.filter.nav_section = "discover".into();
                    }
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(false);
                    } else {
                        s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = s.filter.nav_section != "starred"
                        && s.feed.cursor.has_more
                        && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD;
                    (snap, fetch)
                };
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                should_fetch
            } else {
                false
            };
            if should_fetch {
                load_more();
            }
        });
    }

    // Category filter
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_select_category(move |cat| {
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                let was_settings = w.get_active_nav() == "settings";
                w.set_selected_category(cat.clone());
                if was_settings {
                    w.set_active_nav("discover".into());
                }
                let (snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    s.filter.category = cat.to_string();
                    if was_settings {
                        s.filter.nav_section = "discover".into();
                    }
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(false);
                    } else {
                        s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = s.filter.nav_section != "starred"
                        && s.feed.cursor.has_more
                        && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD;
                    (snap, fetch)
                };
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                should_fetch
            } else {
                false
            };
            if should_fetch {
                load_more();
            }
        });
    }

    // Grid / List switcher
    {
        let st = state.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_set_view_mode(move |mode| {
            if let Some(w) = w_weak.upgrade() {
                w.set_view_mode(mode.clone());
                w.set_detail_open(false);
                let save_err = {
                    let mut s = st.lock().unwrap();
                    s.config.ui.view_mode = mode.to_string();
                    s.config.save().err()
                };
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving view mode: {err}");
                    toast_c.show(&w, format!("{err}"), ToastLevel::Warn);
                }
            }
        });
    }

    // Sort cycle
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_cycle_sort(move || {
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                let (next_lbl, snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    let (next_id, next_lbl) = match s.filter.sort_by.as_str() {
                        "popular" => ("stars", "STARS"),
                        "stars" => ("updated", "UPDATED"),
                        _ => ("popular", "TOP"),
                    };
                    s.filter.sort_by = next_id.into();
                    let keep_live = s.feed.live_search && !s.filter.query.trim().is_empty();
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(keep_live);
                    } else {
                        let sort_by = s.filter.sort_by.clone();
                        gitshelf::catalog::sort_catalog(&mut s.starred_apps, &sort_by);
                        s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = keep_live
                        || (s.filter.nav_section != "starred"
                            && s.feed.cursor.has_more
                            && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD);
                    (next_lbl, snap, fetch)
                };
                w.set_sort_label(next_lbl.into());
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                should_fetch
            } else {
                false
            };
            if should_fetch {
                load_more();
            }
        });
    }

    // Debounced local filter on typing (110ms) to avoid rebuilding the grid on every keystroke
    let search_debounce_seq = Arc::new(AtomicU64::new(0));
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let seq_c = search_debounce_seq.clone();
        let w_weak = win.as_weak();
        win.on_search_edited(move |q| {
            let my_seq = seq_c.fetch_add(1, Ordering::SeqCst) + 1;
            let q_str = q.to_string();
            let st_in = st.clone();
            let ic_in = ic.clone();
            let rt_in = rt_c.clone();
            let seq_in = seq_c.clone();
            let w_in = w_weak.clone();
            let nav_now = st.lock().unwrap().filter.nav_section.clone();
            let trimmed_len = q_str.trim().chars().count();
            let delay_ms = if matches!(nav_now.as_str(), "installed" | "starred") {
                110
            } else if trimmed_len == 0 {
                150
            } else if matches!(nav_now.as_str(), "flathub" | "aur") {
                320
            } else {
                400
            };
            rt_c.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                if seq_in.load(Ordering::SeqCst) != my_seq {
                    return;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if seq_in.load(Ordering::SeqCst) != my_seq {
                        return;
                    }
                    let Some(w) = w_in.upgrade() else {
                        return;
                    };
                    let (snap, should_auto_load, set_searching) = {
                        let mut s = st_in.lock().unwrap();
                        s.filter.query = q_str;
                        let q_len = s.filter.query.trim().chars().count();
                        let is_local_nav =
                            matches!(s.filter.nav_section.as_str(), "installed" | "starred");
                        let is_live_remote = !is_local_nav && q_len >= 2;
                        if !is_local_nav {
                            s.reset_feed(is_live_remote);
                        } else {
                            s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                        }
                        let snap = snapshot_catalog_ui(&s, Some(&ic_in));
                        let auto_load = !is_local_nav
                            && s.feed.cursor.has_more
                            && (is_live_remote
                                || (q_len == 0
                                    && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD)
                                || (s.filter.nav_section == "aur" && q_len == 1));
                        (snap, auto_load, is_live_remote)
                    };
                    if set_searching {
                        w.set_searching(true);
                    }
                    apply_catalog_snapshot_ui(&w, snap, Some((&ic_in, &rt_in)));
                    if should_auto_load {
                        w.invoke_load_more();
                    }
                });
            });
        });
    }

    // Live GitHub API search (or direct owner/repo open) on Enter
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let seq_c = search_debounce_seq.clone();
        let w_weak = win.as_weak();
        let loader = load_app_detail.clone();
        let load_more = load_next_page.clone();

        win.on_search_submitted(move |q| {
            // Cancel any pending local-filter debounce so Enter wins cleanly
            seq_c.fetch_add(1, Ordering::SeqCst);
            let query = q.trim().to_string();
            if query.is_empty() {
                let (snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    s.filter.query.clear();
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(false);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic_c));
                    let fetch = s.filter.nav_section != "starred"
                        && s.feed.cursor.has_more
                        && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD;
                    (snap, fetch)
                };
                if let Some(w) = w_weak.upgrade() {
                    apply_catalog_snapshot_ui(&w, snap, Some((&ic_c, &rt_c)));
                }
                if should_fetch {
                    load_more();
                }
                return;
            }

            let nav_now = st.lock().unwrap().filter.nav_section.clone();
            if matches!(nav_now.as_str(), "installed" | "starred") {
                let snap = {
                    let mut s = st.lock().unwrap();
                    s.filter.query = query;
                    s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                    snapshot_catalog_ui(&s, Some(&ic_c))
                };
                if let Some(w) = w_weak.upgrade() {
                    apply_catalog_snapshot_ui(&w, snap, Some((&ic_c, &rt_c)));
                }
                return;
            }

            if !matches!(nav_now.as_str(), "aur" | "flathub" | "forge" | "gitlab")
                && let Some((owner, repo)) = GitHubClient::parse_repo_input(&query)
            {
                let feed_gen = {
                    let mut s = st.lock().unwrap();
                    s.filter.query = query.clone();
                    s.reset_feed(true);
                    s.feed.cursor.has_more = false;
                    s.feed.generation
                };
                if let Some(w) = w_weak.upgrade() {
                    w.set_searching(true);
                    w.set_status_text("LOADING REPO…".into());
                }
                let gh_inner = gh_c.clone();
                let st_inner = st.clone();
                let ic_inner = ic_c.clone();
                let rt_inner = rt_c.clone();
                let w_inner = w_weak.clone();
                let loader_c = loader.clone();
                rt_c.spawn(async move {
                    let res = gh_inner.fetch_repository(&owner, &repo).await;
                    let (rem, lim) = gh_inner.rate_limit();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_inner.upgrade() {
                            w.set_searching(false);
                            w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                            match res {
                                Ok(app) => {
                                    let full = app.full_name();
                                    let snap = {
                                        let mut s = st_inner.lock().unwrap();
                                        if s.feed.generation != feed_gen {
                                            return;
                                        }
                                        s.feed.remote_apps = vec![app];
                                        s.feed.cursor.has_more = false;
                                        snapshot_catalog_ui(&s, Some(&ic_inner))
                                    };
                                    apply_catalog_snapshot_ui(
                                        &w,
                                        snap,
                                        Some((&ic_inner, &rt_inner)),
                                    );
                                    w.set_status_text("READY".into());
                                    loader_c(full);
                                }
                                Err(e) => {
                                    w.set_status_text("SEARCH ERROR".into());
                                    w.set_toast_message(format!("{e}").into());
                                }
                            }
                        }
                    });
                });
                return;
            }

            let (is_local_section, snap) = {
                let mut s = st.lock().unwrap();
                s.filter.query = query;
                let local =
                    s.filter.nav_section == "installed" || s.filter.nav_section == "starred";
                if local {
                    s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                } else {
                    s.reset_feed(true);
                }
                (local, snapshot_catalog_ui(&s, Some(&ic_c)))
            };
            if let Some(w) = w_weak.upgrade() {
                if !is_local_section {
                    w.set_searching(true);
                }
                apply_catalog_snapshot_ui(&w, snap, Some((&ic_c, &rt_c)));
            }
            if !is_local_section {
                load_more();
            }
        });
    }

    // Select app -> collapse to 1-column rail + open detail
    {
        let loader = load_app_detail.clone();
        win.on_app_selected(move |full_name| {
            loader(full_name.to_string());
        });
    }

    // Open a specific notification item by full_name without clearing unrelated unread news
    {
        let st = state.clone();
        let db_c = db.clone();
        let gh_c = gh.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let loader = load_app_detail.clone();
        let w_weak = win.as_weak();
        win.on_notification_item_clicked(move |kind, full_name| {
            let key = full_name.to_string();
            let mut should_fetch = false;
            if let Some(w) = w_weak.upgrade()
                && w.get_active_nav() == "settings"
            {
                let target_nav = if kind.as_str() == "update" {
                    "installed"
                } else {
                    "discover"
                };
                let (snap, fetch) = {
                    let mut s = st.lock().unwrap();
                    s.filter.nav_section = target_nav.into();
                    s.reset_feed(false);
                    let snap = snapshot_catalog_ui(&s, Some(&ic_c));
                    let fetch =
                        s.feed.cursor.has_more && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD;
                    (snap, fetch)
                };
                w.set_active_nav(target_nav.into());
                update_waybar_provider_badge(&w, target_nav, gh_c.rate_limit());
                apply_catalog_snapshot_ui(&w, snap, Some((&ic_c, &rt_c)));
                should_fetch = fetch;
            }
            loader(key.clone());
            if should_fetch {
                load_more();
            }
            let Some(w) = w_weak.upgrade() else { return };
            let opened = w.get_detail_open()
                && st
                    .lock()
                    .unwrap()
                    .current_app
                    .as_ref()
                    .is_some_and(|a| a.full_name().eq_ignore_ascii_case(&key));
            if opened && kind.as_str() == "new" {
                let notifs = {
                    let mut s = st.lock().unwrap();
                    s.apply_news_item_read(&key);
                    crate::app::state::snapshot_notifications(&s)
                };
                crate::app::state::apply_notifications_ui(&w, notifs);
                let db_bg = db_c.clone();
                rt_c.spawn(async move {
                    if let Err(err) = db_bg.mark_news_read_async(key).await {
                        tracing::warn!("Не удалось отметить новость прочитанной: {err}");
                    }
                });
            }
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

    // Close detail -> restore wide Grid / List and cancel in-flight detail fetch
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_close_detail(move || {
            st.lock().unwrap().close_detail();
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_open(false);
                w.set_detail_readme_loading(false);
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
            let (owner, repo, target_star, cfg_snap) = {
                let s = st.lock().unwrap();
                let Some(ref app) = s.current_app else {
                    return;
                };
                if matches!(app.owner.as_str(), FLATHUB | AUR) {
                    return;
                }
                let cur_starred = w_weak
                    .upgrade()
                    .map(|w| w.get_detail_starred())
                    .unwrap_or(false);
                (
                    app.owner.clone(),
                    app.repo.clone(),
                    !cur_starred,
                    s.config.clone(),
                )
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_star_busy(true);
            }
            let target_full = format!("{owner}/{repo}");
            let st_inner = st.clone();
            let gh_inner = gh_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = if let Some(lab) = GitLab::for_owner_with_config(&owner, &cfg_snap) {
                    lab.set_starred(&owner, &repo, target_star).await
                } else if owner.contains('/') {
                    match Forge::for_owner_with_config(&owner, &cfg_snap) {
                        Ok(forge) => forge.set_starred(&owner, &repo, target_star).await,
                        Err(err) => Err(err),
                    }
                } else {
                    gh_inner.set_starred(&owner, &repo, target_star).await
                };
                let (rem, lim) = gh_inner.rate_limit();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        let same_card = w
                            .get_selected_full_name()
                            .as_str()
                            .eq_ignore_ascii_case(&target_full);
                        if same_card {
                            w.set_detail_star_busy(false);
                        }
                        w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                        match res {
                            Ok(()) => {
                                if same_card {
                                    w.set_detail_starred(target_star);
                                }
                                let lang = st_inner.lock().unwrap().lang();
                                let msg = match (lang, target_star) {
                                    (Lang::En, true) => format!("★ Starred {owner}/{repo}"),
                                    (Lang::En, false) => format!("☆ Unstarred {owner}/{repo}"),
                                    (Lang::Ru, true) => {
                                        format!("★ Звезда поставлена на {owner}/{repo}")
                                    }
                                    (Lang::Ru, false) => format!("☆ Звезда снята с {owner}/{repo}"),
                                    (Lang::Ua, true) => format!("★ Зірку додано: {owner}/{repo}"),
                                    (Lang::Ua, false) => format!("☆ Зірку знято: {owner}/{repo}"),
                                    (Lang::Zh, true) => format!("★ 已收藏 {owner}/{repo}"),
                                    (Lang::Zh, false) => format!("☆ 已取消收藏 {owner}/{repo}"),
                                };
                                w.set_toast_message(msg.into());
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
                if app.owner == AUR {
                    open_external_url(&format!("https://aur.archlinux.org/packages/{}", app.repo));
                } else if app.owner == FLATHUB {
                    open_external_url(&format!("https://flathub.org/apps/{}", app.repo));
                } else if app.owner.contains('/') {
                    open_external_url(&format!("https://{}/{}", app.owner, app.repo));
                } else {
                    open_external_url(&format!("https://github.com/{}/{}", app.owner, app.repo));
                }
            }
        });
    }

    // Channel / Version / Asset selectors
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_set_channel(move |ch| {
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_channel(ch.clone());
                let mut s = st.lock().unwrap();
                s.channel = ch.to_string();
                s.selected_release_idx = 0;
                refresh_releases_ui(&w, &mut s, &imgs);
            }
        });
    }
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_version_changed(move |idx| {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.selected_release_idx = idx.max(0) as usize;
                refresh_selected_release_assets(&w, &mut s, &imgs);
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
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_toggle_all_platforms(move || {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.show_all_platforms = !s.show_all_platforms;
                refresh_selected_release_assets(&w, &mut s, &imgs);
            }
        });
    }

    // Install selected release asset
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let db_c = db.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();

        win.on_install_clicked(move || {
            let (package, lang) = {
                let s = st.lock().unwrap();
                (
                    s.current_app
                        .as_ref()
                        .filter(|app| app.owner == AUR)
                        .map(|app| app.repo.clone()),
                    s.lang(),
                )
            };
            if let Some(name) = package {
                if let Some(w) = w_weak.upgrade()
                    && w.get_aur_enabled()
                {
                    match aur::handoff(&name) {
                        Ok(()) => {
                            w.set_aur_enabled(false);
                            w.set_detail_install_label(lang.ui().action_in_terminal.into());
                            w.set_toast_message(lang.ui().toast_aur_done_hint.into());
                        }
                        Err(err) => w.set_toast_message(err.to_string().into()),
                    }
                }
                return;
            }
            let (app, version, ranked, cfg, auth_header, op_id, cancel) = {
                let mut s = st.lock().unwrap();
                let Some(app) = s.current_app.clone() else {
                    return;
                };
                let Some(rel) = s.filtered_releases.get(s.selected_release_idx).cloned() else {
                    let msg = s.lang().ui().action_no_data;
                    drop(s);
                    if let Some(w) = w_weak.upgrade() {
                        w.set_toast_message(msg.into());
                    }
                    return;
                };
                let Some(ranked) = s.ranked_assets.get(s.selected_asset_idx).cloned() else {
                    let msg = s.lang().format_no_host_build(&s.host);
                    drop(s);
                    if let Some(w) = w_weak.upgrade() {
                        w.set_toast_message(msg.into());
                    }
                    return;
                };
                let Some((op_id, cancel)) = s.start_install(app.full_name()) else {
                    let busy_msg = s.lang().ui().toast_install_busy;
                    drop(s);
                    if let Some(w) = w_weak.upgrade() {
                        w.set_toast_message(busy_msg.into());
                    }
                    return;
                };
                let auth =
                    if !app.owner.contains('/') && !matches!(app.owner.as_str(), FLATHUB | AUR) {
                        s.config
                            .effective_github_token()
                            .map(|t| DownloadAuth::github(&t))
                    } else if let Some((host, _)) = app.owner.split_once('/') {
                        if GitLab::for_owner_with_config(&app.owner, &s.config).is_some() {
                            s.config
                                .effective_gitlab_token(host)
                                .map(|t| DownloadAuth::gitlab(host, &t))
                        } else {
                            s.config
                                .effective_forge_token(host)
                                .map(|t| DownloadAuth::forge(host, &t))
                        }
                    } else {
                        None
                    };
                (
                    app,
                    rel.tag_name,
                    ranked,
                    s.config.install.clone(),
                    auth,
                    op_id,
                    cancel,
                )
            };

            let target_full = app.full_name();
            let managed = is_direct_managed_install(&ranked);
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_installing(true);
                w.set_detail_install_progress(0.0);
                w.set_detail_install_stage(lang.ui().action_preparing.into());
                let st_verb = if managed { "INSTALLING" } else { "DOWNLOADING" };
                w.set_status_text(format!("{st_verb} {}", app.name).into());
            }

            let inst_inner = inst_c.clone();
            let db_inner = db_c.clone();
            let st_inner = st.clone();
            let ic_inner = ic_c.clone();
            let rt_inner = rt_c.clone();
            let w_inner = w_weak.clone();

            rt_c.spawn(async move {
                let w_prog = w_inner.clone();
                let st_prog = st_inner.clone();
                let target_prog = target_full.clone();
                let progress_cb = move |p: gitshelf::installer::InstallProgress| {
                    let frac = if p.total > 0 {
                        (p.downloaded as f32 / p.total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let stage = p.stage.clone();
                    let still_on_card = st_prog
                        .lock()
                        .unwrap()
                        .update_install_progress(op_id, frac, &stage);
                    if !still_on_card {
                        return;
                    }
                    let w_p = w_prog.clone();
                    let t_full = target_prog.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_p.upgrade()
                            && w.get_selected_full_name()
                                .as_str()
                                .eq_ignore_ascii_case(&t_full)
                        {
                            w.set_detail_install_progress(frac);
                            w.set_detail_install_stage(stage.into());
                        }
                    });
                };

                if !ranked.compatible_host {
                    let res = inst_inner
                        .download_asset_with_auth(&ranked, auth_header, cancel, progress_cb)
                        .await;
                    let lang = {
                        let mut s = st_inner.lock().unwrap();
                        s.finish_install(op_id);
                        s.lang()
                    };
                    let t_full = target_full.clone();
                    let app_name = app.name.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_inner.upgrade() {
                            if w.get_selected_full_name()
                                .as_str()
                                .eq_ignore_ascii_case(&t_full)
                            {
                                w.set_detail_installing(false);
                            }
                            w.set_status_text("READY".into());
                            match res {
                                Ok(path) => {
                                    let msg = match lang {
                                        Lang::En => {
                                            format!("Downloaded {app_name} → {}", path.display())
                                        }
                                        Lang::Ru => {
                                            format!("Скачано {app_name} → {}", path.display())
                                        }
                                        Lang::Ua => {
                                            format!("Завантажено {app_name} → {}", path.display())
                                        }
                                        Lang::Zh => {
                                            format!("已下载 {app_name} → {}", path.display())
                                        }
                                    };
                                    w.set_toast_message(msg.into());
                                }
                                Err(e) => {
                                    w.set_toast_message(format!("{app_name}: {e}").into());
                                }
                            }
                        }
                    });
                    return;
                }

                let avatar_url = app.effective_avatar_url();
                let icon_bytes = if !avatar_url.is_empty() {
                    ic_inner.cache.fetch_raw_bytes(&avatar_url).await.ok()
                } else {
                    None
                };

                let res = inst_inner
                    .install_asset_with_auth(
                        &app,
                        &version,
                        &ranked,
                        &cfg,
                        auth_header,
                        icon_bytes,
                        cancel,
                        progress_cb,
                    )
                    .await;

                let installed_list = db_inner.list_installed_async().await.ok();
                {
                    let mut s = st_inner.lock().unwrap();
                    if let Some(list) = installed_list {
                        s.installed_map = list
                            .into_iter()
                            .map(|a| (a.full_name.to_lowercase(), a))
                            .collect();
                    }
                    s.finish_install(op_id);
                }

                let st_ui = st_inner.clone();
                let ic_ui = ic_inner.clone();
                let rt_ui = rt_inner.clone();
                let t_full = target_full.clone();
                let app_name = app.name.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        let same_card = w
                            .get_selected_full_name()
                            .as_str()
                            .eq_ignore_ascii_case(&t_full);
                        if same_card {
                            w.set_detail_installing(false);
                        }
                        w.set_status_text("READY".into());
                        refresh_catalog_badges_from_state(&w, &st_ui, &ic_ui, &rt_ui);
                        let lang = st_ui.lock().unwrap().lang();
                        match res {
                            Ok(InstallOutcome::Installed(installed)) => {
                                if same_card {
                                    w.set_detail_installed(true);
                                    w.set_detail_has_update(false);
                                    w.set_detail_installed_version(
                                        installed.version.clone().into(),
                                    );
                                    let s = st_ui.lock().unwrap();
                                    if s.current_app.as_ref().is_some_and(|a| a.owner != AUR) {
                                        update_selected_asset_cta(&w, &s);
                                    }
                                }
                                let has_pending_fp_cleanup = installed
                                    .files
                                    .iter()
                                    .any(|f| f.starts_with("flatpak-cleanup:"));
                                let msg = if has_pending_fp_cleanup {
                                    match lang {
                                        Lang::En => format!(
                                            "Installed {} {}, but failed to remove previous Flatpak (will retry on next uninstall/update)",
                                            installed.name, installed.version
                                        ),
                                        Lang::Ru => format!(
                                            "Установлено {} {}, но не удалось удалить прежний Flatpak (повтор при удалении/обновлении)",
                                            installed.name, installed.version
                                        ),
                                        Lang::Ua => format!(
                                            "Встановлено {} {}, але не вдалося видалити попередній Flatpak (повтор при видаленні/оновленні)",
                                            installed.name, installed.version
                                        ),
                                        Lang::Zh => format!(
                                            "已安装 {} {}，但未能移除旧版 Flatpak（将在下次卸载/更新时重试）",
                                            installed.name, installed.version
                                        ),
                                    }
                                } else {
                                    match lang {
                                        Lang::En => format!(
                                            "Installed {} {} → {}",
                                            installed.name, installed.version, installed.exec_path
                                        ),
                                        Lang::Ru => format!(
                                            "Установлено {} {} → {}",
                                            installed.name, installed.version, installed.exec_path
                                        ),
                                        Lang::Ua => format!(
                                            "Встановлено {} {} → {}",
                                            installed.name, installed.version, installed.exec_path
                                        ),
                                        Lang::Zh => format!(
                                            "已安装 {} {} → {}",
                                            installed.name, installed.version, installed.exec_path
                                        ),
                                    }
                                };
                                w.set_toast_message(msg.into());
                            }
                            Ok(InstallOutcome::DownloadedWithHint { path, hint_cmd }) => {
                                copy_to_clipboard(&hint_cmd);
                                gitshelf::platform::reveal_in_file_manager(&path);
                                let msg = match lang {
                                    Lang::En => format!(
                                        "Downloaded → {} · Command copied: {hint_cmd}",
                                        path.display()
                                    ),
                                    Lang::Ru => format!(
                                        "Скачано → {} · Команда скопирована: {hint_cmd}",
                                        path.display()
                                    ),
                                    Lang::Ua => format!(
                                        "Завантажено → {} · Команду скопійовано: {hint_cmd}",
                                        path.display()
                                    ),
                                    Lang::Zh => format!(
                                        "已下载 → {} · 命令已复制：{hint_cmd}",
                                        path.display()
                                    ),
                                };
                                w.set_toast_message(msg.into());
                            }
                            Err(e) => {
                                w.set_toast_message(format!("{app_name}: {e}").into());
                            }
                        }
                    }
                });
            });
        });
    }

    // Cancel install (only cancels if the currently opened app owns the active operation)
    {
        let st = state.clone();
        win.on_cancel_install_clicked(move || {
            let s = st.lock().unwrap();
            if let Some(ref cur) = s.current_app
                && let Some(ai) = s.active_install_for(&cur.full_name())
            {
                ai.cancel.cancel();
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

    // Uninstall installed asynchronously (so Flatpak / IO never blocks Slint UI thread)
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let db_c = db.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_uninstall_clicked(move || {
            let (full, app_name) = {
                let mut s = st.lock().unwrap();
                let Some(app) = s.current_app.clone() else {
                    return;
                };
                let full = app.full_name();
                if !s.start_uninstall(&full) {
                    return;
                }
                (full, app.name)
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_uninstalling(true);
                w.set_status_text(format!("UNINSTALLING {app_name}").into());
            }
            let inst_inner = inst_c.clone();
            let db_inner = db_c.clone();
            let st_inner = st.clone();
            let ic_inner = ic_c.clone();
            let rt_inner = rt_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = inst_inner.uninstall_async(full.clone()).await;
                if res.is_ok()
                    && let Ok(list) = db_inner.list_installed_async().await
                {
                    st_inner.lock().unwrap().installed_map = list
                        .into_iter()
                        .map(|a| (a.full_name.to_lowercase(), a))
                        .collect();
                }
                st_inner.lock().unwrap().finish_uninstall(&full);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        let same_card = w
                            .get_selected_full_name()
                            .as_str()
                            .eq_ignore_ascii_case(&full);
                        if same_card {
                            w.set_detail_uninstalling(false);
                        }
                        w.set_status_text("READY".into());
                        match res {
                            Ok(()) => {
                                if same_card {
                                    w.set_detail_installed(false);
                                    w.set_detail_has_update(false);
                                    w.set_detail_installed_version("".into());
                                    let s = st_inner.lock().unwrap();
                                    if s.current_app.as_ref().is_some_and(|a| a.owner != AUR) {
                                        update_selected_asset_cta(&w, &s);
                                    }
                                }
                                refresh_catalog_badges_from_state(
                                    &w, &st_inner, &ic_inner, &rt_inner,
                                );
                                let lang = st_inner.lock().unwrap().lang();
                                let msg = match lang {
                                    Lang::En => format!("Uninstalled: {app_name}"),
                                    Lang::Ru => format!("Удалено: {app_name}"),
                                    Lang::Ua => format!("Видалено: {app_name}"),
                                    Lang::Zh => format!("已卸载：{app_name}"),
                                };
                                w.set_toast_message(msg.into());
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

    // README tab switching (Overview | Changelog | Full README)
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_set_readme_tab(move |tab| {
            if let Some(w) = w_weak.upgrade() {
                let chunk = {
                    let mut s = st.lock().unwrap();
                    s.readme_tab = tab.to_string();
                    s.readme_expanded_all = false;
                    s.readme_shown_source_count = 0;
                    s.readme_shown_images = 0;
                    s.translated = false;
                    s.translated_blocks = None;
                    s.prepare_readme_initial_chunk(Some(&imgs))
                };
                w.set_detail_readme_tab(tab);
                w.set_detail_translated(false);
                apply_readme_chunk_ui(&w, chunk, &imgs);
            }
        });
    }

    // Expand full README when progressive rendering truncated > INITIAL_README_BLOCKS_LIMIT blocks
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_expand_all_readme(move || {
            if let Some(w) = w_weak.upgrade() {
                let chunk = st.lock().unwrap().prepare_readme_expand_chunk(Some(&imgs));
                extend_readme_chunk_ui(&w, chunk, &imgs);
            }
        });
    }

    // Toggle Translate / Original on README
    {
        let st = state.clone();
        let tr_c = translator.clone();
        let imgs = readme_images.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();

        win.on_toggle_translate(move || {
            let (already_tr, raw_blocks, target_app, target_tab, key, cfg) = {
                let mut s = st.lock().unwrap();
                if s.translated {
                    s.translated = false;
                    let chunk = s.prepare_readme_initial_chunk(Some(&imgs));
                    drop(s);
                    if let Some(w) = w_weak.upgrade() {
                        w.set_detail_translated(false);
                        apply_readme_chunk_ui(&w, chunk, &imgs);
                    }
                    return;
                }
                let app_name = s
                    .current_app
                    .as_ref()
                    .map(|a| a.full_name())
                    .unwrap_or_default();
                let tab_name = s.readme_tab.clone();
                let key = format!("{app_name}:{tab_name}");
                (
                    s.translated,
                    s.active_raw_blocks().to_vec(),
                    app_name,
                    tab_name,
                    key,
                    s.config.translation.clone(),
                )
            };
            if already_tr {
                return;
            }
            if cfg.provider == TranslateProviderKind::Disabled {
                if let Some(w) = w_weak.upgrade() {
                    let msg = st.lock().unwrap().lang().ui().toast_select_translator;
                    w.set_toast_message(msg.into());
                }
                return;
            }
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_translating(true);
            }
            let tr_inner = tr_c.clone();
            let st_inner = st.clone();
            let imgs_inner = imgs.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = tr_inner.translate_blocks(&key, &raw_blocks, &cfg).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        let same_card = w
                            .get_selected_full_name()
                            .as_str()
                            .eq_ignore_ascii_case(&target_app);
                        if same_card {
                            w.set_detail_translating(false);
                        }
                        match res {
                            Ok(blocks) => {
                                let chunk = {
                                    let mut s = st_inner.lock().unwrap();
                                    let matches_state = s
                                        .current_app
                                        .as_ref()
                                        .map(|a| a.full_name().eq_ignore_ascii_case(&target_app))
                                        .unwrap_or(false)
                                        && s.readme_tab == target_tab;
                                    if matches_state {
                                        s.translated = true;
                                        s.translated_blocks = Some(blocks);
                                        Some(s.prepare_readme_initial_chunk(Some(&imgs_inner)))
                                    } else {
                                        None
                                    }
                                };
                                if let Some(chunk) = chunk {
                                    w.set_detail_translated(true);
                                    apply_readme_chunk_ui(&w, chunk, &imgs_inner);
                                }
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

    // Copy code, copy README install command, open README install tab & open URL
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_copy_code(move |code| {
            copy_to_clipboard(&code);
            if let Some(w) = w_weak.upgrade() {
                let msg = st.lock().unwrap().lang().ui().toast_copied;
                w.set_toast_message(msg.into());
            }
        });
    }
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_copy_install_command(move || {
            let (cmd, lang) = {
                let s = st.lock().unwrap();
                (
                    s.readme_doc.install_guide.primary_command().to_string(),
                    s.lang(),
                )
            };
            if !cmd.is_empty() {
                copy_to_clipboard(&cmd);
                if let Some(w) = w_weak.upgrade() {
                    w.set_toast_message(format!("{}: {cmd}", lang.ui().toast_copied).into());
                }
            }
        });
    }
    {
        let w_weak = win.as_weak();
        win.on_open_install_guide(move || {
            if let Some(w) = w_weak.upgrade() {
                w.invoke_set_readme_tab("install".into());
            }
        });
    }
    win.on_open_url(move |u| open_external_url(&u));

    // Check updates button (manual refresh of updates + news)
    {
        let gh_c = gh.clone();
        let db_c = db.clone();
        let st_c = state.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_check_updates(move || {
            if let Some(w) = w_weak.upgrade() {
                w.set_status_text("CHECKING UPDATES…".into());
            }
            let gh_inner = gh_c.clone();
            let db_inner = db_c.clone();
            let st_inner = st_c.clone();
            let ic_inner = ic_c.clone();
            let rt_inner = rt_c.clone();
            let toast_inner = toast_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                app::sync::run_news_refresh(
                    &gh_inner, &db_inner, &st_inner, &ic_inner, &rt_inner, &w_inner,
                )
                .await;
                app::sync::run_updates_check(
                    &gh_inner,
                    &db_inner,
                    &st_inner,
                    &ic_inner,
                    &rt_inner,
                    &toast_inner,
                    &w_inner,
                    true,
                )
                .await;
            });
        });
    }

    // Waybar updates badge click: open Installed tab if updates exist, else run check
    {
        let w_weak = win.as_weak();
        win.on_waybar_updates_clicked(move || {
            if let Some(w) = w_weak.upgrade() {
                if w.get_updates_count() > 0 {
                    w.invoke_select_nav("installed".into());
                } else {
                    w.invoke_check_updates();
                }
            }
        });
    }

    // Force-refresh current feed (bypassing search cache TTL)
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_refresh_feed(move || {
            let Some(w) = w_weak.upgrade() else { return };
            let nav = st.lock().unwrap().filter.nav_section.clone();
            if nav == "installed" {
                w.invoke_check_updates();
                return;
            }
            let (snap, msg) = {
                let mut s = st.lock().unwrap();
                let keep_live = s.feed.live_search && !s.filter.query.trim().is_empty();
                if nav == "starred" {
                    s.reset_starred_feed();
                } else {
                    s.reset_feed(keep_live);
                }
                s.feed.force_refresh = true;
                (
                    snapshot_catalog_ui(&s, Some(&ic)),
                    s.lang().ui().toast_refreshing_feed,
                )
            };
            apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
            toast_c.show(&w, msg, ToastLevel::Info);
            load_more();
        });
    }

    // Force-refresh open detail card
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let loader = load_app_detail.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_refresh_detail(move || {
            if let Some(w) = w_weak.upgrade() {
                let full = w.get_selected_full_name().to_string();
                if !full.is_empty() {
                    imgs.clear_failed();
                    let msg = st.lock().unwrap().lang().ui().toast_refreshing_card;
                    toast_c.show(&w, msg, ToastLevel::Info);
                    loader(full);
                }
            }
        });
    }

    // --- Settings Callbacks ---
    {
        let state = state.clone();
        let db_c = db.clone();
        let img_c = image_cache.clone();
        let ic_c = icon_loader.clone();
        let rm_c = readme_images.clone();
        let rt_c = rt.clone();
        let toast_c = toast.clone();
        let weak = win.as_weak();
        win.on_set_ui_language_clicked(move |code| {
            let Some(w) = weak.upgrade() else { return };
            let pref = LangPref::parse(&code);
            let (lang, host, cfg_snap, cat_snap, detail_pushed_opt, refresh_detail_assets) = {
                let mut s = state.lock().unwrap();
                s.config.ui.language = pref.as_config_str().into();
                if let Err(err) = s.config.save() {
                    toast_c.show(&w, format!("{err}"), ToastLevel::Error);
                    return;
                }
                let lang = s.lang();
                let pushed = s
                    .current_app
                    .as_ref()
                    .map(|a| lang.format_relative_date(&a.pushed_at));
                let is_non_aur = s.current_app.as_ref().is_some_and(|a| a.owner != AUR);
                (
                    lang,
                    s.host.clone(),
                    s.config.clone(),
                    snapshot_catalog_ui(&s, Some(&ic_c)),
                    pushed,
                    is_non_aur,
                )
            };
            apply_locale_to_window(&w, lang, &host);
            sync_settings_to_ui(&w, &cfg_snap, &db_c, Some(&img_c));
            update_accounts_summary_ui(&w, lang);
            apply_catalog_snapshot_ui(&w, cat_snap, Some((&ic_c, &rt_c)));
            if w.get_detail_open() {
                if let Some(pushed) = detail_pushed_opt {
                    w.set_detail_pushed(pushed.into());
                }
                if refresh_detail_assets {
                    let mut s = state.lock().unwrap();
                    refresh_selected_release_assets(&w, &mut s, &rm_c);
                }
            }
            toast_c.show(&w, lang.ui().toast_settings_saved, ToastLevel::Success);
        });
    }
    {
        let state = state.clone();
        let db_c = db.clone();
        let img_c = image_cache.clone();
        let toast_c = toast.clone();
        let weak = win.as_weak();
        win.on_apply_forge_host(move |input| {
            let Some(w) = weak.upgrade() else { return };
            let result = Forge::normalize_host(&input).and_then(|host| {
                let mut s = state.lock().unwrap();
                let mut cfg = s.config.clone();
                cfg.forge_host = host.clone();
                cfg.save()?;
                s.config = cfg.clone();
                Ok((host, cfg))
            });
            match result {
                Ok((host, cfg)) => {
                    sync_settings_to_ui(&w, &cfg, &db_c, Some(&img_c));
                    w.set_forge_authenticated(false);
                    w.set_forge_login("".into());
                    update_accounts_summary_ui(&w, cfg.effective_lang());
                    let label = if host.is_empty() {
                        "codeberg.org".to_string()
                    } else {
                        host
                    };
                    toast_c.show(&w, format!("Forgejo/Gitea: {label}"), ToastLevel::Success);
                }
                Err(err) => toast_c.show(&w, format!("{err}"), ToastLevel::Error),
            }
        });
    }
    {
        let state = state.clone();
        let db_c = db.clone();
        let img_c = image_cache.clone();
        let toast_c = toast.clone();
        let weak = win.as_weak();
        win.on_apply_gitlab_host(move |input| {
            let Some(w) = weak.upgrade() else { return };
            let result = GitLab::normalize_host(&input).and_then(|host| {
                let mut s = state.lock().unwrap();
                let mut cfg = s.config.clone();
                cfg.gitlab_host = host.clone();
                cfg.save()?;
                s.config = cfg.clone();
                Ok((host, cfg))
            });
            match result {
                Ok((host, cfg)) => {
                    sync_settings_to_ui(&w, &cfg, &db_c, Some(&img_c));
                    w.set_gitlab_authenticated(false);
                    w.set_gitlab_login("".into());
                    update_accounts_summary_ui(&w, cfg.effective_lang());
                    let label = if host.is_empty() {
                        "gitlab.com".to_string()
                    } else {
                        host
                    };
                    toast_c.show(&w, format!("GitLab: {label}"), ToastLevel::Success);
                }
                Err(err) => toast_c.show(&w, format!("{err}"), ToastLevel::Error),
            }
        });
    }
    {
        let st = state.clone();
        let rt_c = rt.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_import_glab_cli(move || {
            let host = st.lock().unwrap().config.effective_gitlab_host();
            let st_inner = st.clone();
            let toast_inner = toast_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = match GitLab::import_from_glab_cli(&host).await {
                    Ok(tok) => match GitLab::with_token(&host, Some(tok.clone())) {
                        Ok(lab) => match lab.fetch_profile().await {
                            Ok(prof) => {
                                let save_err = {
                                    let mut s = st_inner.lock().unwrap();
                                    s.config.gitlab_tokens.insert(host.clone(), tok.clone());
                                    s.config.save().err()
                                };
                                Ok((prof, tok, save_err))
                            }
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    },
                    Err(e) => Err(e),
                };
                let st_ui = st_inner.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok((prof, tok, save_err)) => {
                                let lang = st_ui.lock().unwrap().lang();
                                w.set_set_gitlab_token(tok.into());
                                w.set_gitlab_authenticated(true);
                                w.set_gitlab_login(prof.login.clone().into());
                                update_accounts_summary_ui(&w, lang);
                                if let Some(err) = save_err {
                                    tracing::warn!("Failed saving GitLab token: {err}");
                                    toast_inner.show(&w, format!("{err}"), ToastLevel::Warn);
                                } else {
                                    toast_inner.show(
                                        &w,
                                        format!("GitLab ({host}): @{}", prof.login),
                                        ToastLevel::Success,
                                    );
                                }
                            }
                            Err(e) => toast_inner.show(&w, format!("{e}"), ToastLevel::Error),
                        }
                    }
                });
            });
        });
    }
    {
        let st = state.clone();
        let rt_c = rt.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_verify_gitlab_token(move || {
            let (host, token) = {
                let s = st.lock().unwrap();
                let tok = w_weak
                    .upgrade()
                    .map(|w| w.get_set_gitlab_token().to_string().trim().to_string())
                    .unwrap_or_default();
                (s.config.effective_gitlab_host(), tok)
            };
            let st_inner = st.clone();
            let toast_inner = toast_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = match GitLab::with_token(&host, Some(token.clone())) {
                    Ok(lab) => lab.fetch_profile().await,
                    Err(e) => Err(e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(prof) if prof.authenticated => {
                                let (lang, save_err) = {
                                    let mut s = st_inner.lock().unwrap();
                                    s.config.gitlab_tokens.insert(host.clone(), token);
                                    let err = s.config.save().err();
                                    (s.lang(), err)
                                };
                                w.set_gitlab_authenticated(true);
                                w.set_gitlab_login(prof.login.clone().into());
                                update_accounts_summary_ui(&w, lang);
                                if let Some(err) = save_err {
                                    tracing::warn!("Failed saving GitLab token: {err}");
                                    toast_inner.show(&w, format!("{err}"), ToastLevel::Warn);
                                } else {
                                    toast_inner.show(
                                        &w,
                                        format!("GitLab ({host}): @{}", prof.login),
                                        ToastLevel::Success,
                                    );
                                }
                            }
                            Ok(_) => {
                                toast_inner.show(&w, "GitLab token is empty", ToastLevel::Warn)
                            }
                            Err(e) => toast_inner.show(&w, format!("{e}"), ToastLevel::Error),
                        }
                    }
                });
            });
        });
    }
    {
        let st = state.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_logout_gitlab(move || {
            let (host, lang, save_err) = {
                let mut s = st.lock().unwrap();
                let h = s.config.effective_gitlab_host();
                s.config.gitlab_tokens.remove(&h);
                let err = s.config.save().err();
                (h, s.lang(), err)
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_gitlab_authenticated(false);
                w.set_gitlab_login("".into());
                w.set_set_gitlab_token("".into());
                update_accounts_summary_ui(&w, lang);
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving GitLab logout: {err}");
                    toast_c.show(&w, format!("{err}"), ToastLevel::Warn);
                } else {
                    toast_c.show(
                        &w,
                        format!("GitLab ({host}): {}", lang.ui().settings_logout),
                        ToastLevel::Info,
                    );
                }
            }
        });
    }
    {
        let st = state.clone();
        let rt_c = rt.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_verify_forge_token(move || {
            let (host, token) = {
                let s = st.lock().unwrap();
                let tok = w_weak
                    .upgrade()
                    .map(|w| w.get_set_forge_token().to_string().trim().to_string())
                    .unwrap_or_default();
                (s.config.effective_forge_host(), tok)
            };
            let st_inner = st.clone();
            let toast_inner = toast_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = match Forge::with_token(&host, Some(token.clone())) {
                    Ok(fg) => fg.fetch_profile().await,
                    Err(e) => Err(e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(prof) if prof.authenticated => {
                                let (lang, save_err) = {
                                    let mut s = st_inner.lock().unwrap();
                                    s.config.forge_tokens.insert(host.clone(), token);
                                    let err = s.config.save().err();
                                    (s.lang(), err)
                                };
                                w.set_forge_authenticated(true);
                                w.set_forge_login(prof.login.clone().into());
                                update_accounts_summary_ui(&w, lang);
                                if let Some(err) = save_err {
                                    tracing::warn!("Failed saving Forge token: {err}");
                                    toast_inner.show(&w, format!("{err}"), ToastLevel::Warn);
                                } else {
                                    toast_inner.show(
                                        &w,
                                        format!("{host}: @{}", prof.login),
                                        ToastLevel::Success,
                                    );
                                }
                            }
                            Ok(_) => toast_inner.show(&w, "Token is empty", ToastLevel::Warn),
                            Err(e) => toast_inner.show(&w, format!("{e}"), ToastLevel::Error),
                        }
                    }
                });
            });
        });
    }
    {
        let st = state.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_logout_forge(move || {
            let (host, lang, save_err) = {
                let mut s = st.lock().unwrap();
                let h = s.config.effective_forge_host();
                s.config.forge_tokens.remove(&h);
                let err = s.config.save().err();
                (h, s.lang(), err)
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_forge_authenticated(false);
                w.set_forge_login("".into());
                w.set_set_forge_token("".into());
                update_accounts_summary_ui(&w, lang);
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving Forge logout: {err}");
                    toast_c.show(&w, format!("{err}"), ToastLevel::Warn);
                } else {
                    toast_c.show(
                        &w,
                        format!("{host}: {}", lang.ui().settings_logout),
                        ToastLevel::Info,
                    );
                }
            }
        });
    }
    {
        let st = state.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_set_sync_intervals(move |upd_mins, news_mins| {
            let upd = upd_mins.max(0) as u32;
            let news = news_mins.max(0) as u32;
            let (msg, save_err) = {
                let mut s = st.lock().unwrap();
                s.config.sync.updates_interval_mins = upd;
                s.config.sync.news_interval_mins = news;
                let err = s.config.save().err();
                (s.lang().ui().toast_settings_saved, err)
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_set_sync_updates_mins(upd as i32);
                w.set_set_sync_news_mins(news as i32);
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving sync intervals: {err}");
                    toast_c.show(&w, format!("{err}"), ToastLevel::Warn);
                } else {
                    toast_c.show(&w, msg, ToastLevel::Success);
                }
            }
        });
    }
    {
        let st = state.clone();
        let db_c = db.clone();
        let img_c = image_cache.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_select_provider(move |prov_id| {
            if let Some(w) = w_weak.upgrade() {
                let kind = TranslateProviderKind::from_id(&prov_id);
                w.set_set_tr_provider(kind.as_id().into());
                w.set_set_tr_endpoint(kind.default_endpoint().into());
                let (cfg_snap, save_err) = {
                    let mut s = st.lock().unwrap();
                    s.config.translation.provider = kind.clone();
                    s.config.translation.endpoint = kind.default_endpoint().into();
                    let err = s.config.save().err();
                    (s.config.clone(), err)
                };
                sync_settings_to_ui(&w, &cfg_snap, &db_c, Some(&img_c));
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving translator provider: {err}");
                    toast_c.show(&w, format!("{err}"), ToastLevel::Warn);
                }
            }
        });
    }

    {
        let st = state.clone();
        let db_c = db.clone();
        let img_c = image_cache.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_save_settings(move || {
            if let Some(w) = w_weak.upgrade() {
                let (cfg_snap, saved_msg, save_err) = {
                    let mut s = st.lock().unwrap();
                    s.config.translation.provider =
                        TranslateProviderKind::from_id(&w.get_set_tr_provider());
                    s.config.translation.api_key = w.get_set_tr_api_key().to_string();
                    s.config.translation.target_lang = w.get_set_tr_target_lang().to_string();
                    s.config.translation.endpoint = w.get_set_tr_endpoint().to_string();
                    s.config.translation.model = w.get_set_tr_model().to_string();
                    s.config.translation.folder_id = w.get_set_tr_folder_id().to_string();
                    s.config.translation.auto_translate = w.get_set_tr_auto();
                    s.config.translation.protect_code_blocks = w.get_set_tr_protect_code();
                    s.config.github_client_id = w.get_set_gh_client_id().to_string();
                    s.config.install.create_desktop_entry = w.get_set_inst_desktop();
                    s.config.install.symlink_cli_binaries = w.get_set_inst_symlink();
                    s.config.install.hide_foreign_linux_pkgs = w.get_set_inst_hide_foreign();
                    let err = s.config.save().err();
                    (s.config.clone(), s.lang().ui().toast_settings_saved, err)
                };
                sync_settings_to_ui(&w, &cfg_snap, &db_c, Some(&img_c));
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving settings: {err}");
                    toast_c.show(&w, format!("{err}"), ToastLevel::Error);
                } else {
                    toast_c.show(&w, saved_msg, ToastLevel::Success);
                }
            }
        });
    }

    {
        let st = state.clone();
        let tr_c = translator.clone();
        let rt_c = rt.clone();
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_test_translator(move || {
            let (cfg, save_err) = if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.config.translation.provider =
                    TranslateProviderKind::from_id(&w.get_set_tr_provider());
                s.config.translation.api_key = w.get_set_tr_api_key().to_string();
                s.config.translation.target_lang = w.get_set_tr_target_lang().to_string();
                s.config.translation.endpoint = w.get_set_tr_endpoint().to_string();
                s.config.translation.model = w.get_set_tr_model().to_string();
                s.config.translation.folder_id = w.get_set_tr_folder_id().to_string();
                let err = s.config.save().err();
                w.set_set_tr_test_result(s.lang().ui().action_loading.into());
                (s.config.translation.clone(), err)
            } else {
                return;
            };
            if let Some(err) = save_err
                && let Some(w) = w_weak.upgrade()
            {
                tracing::warn!("Failed saving translator config before test: {err}");
                toast_c.show(&w, format!("{err}"), ToastLevel::Warn);
            }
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
                    Ok(tok) => match gh_inner.verify_token(&tok).await {
                        Ok(prof) if prof.authenticated => {
                            gh_inner.set_token(Some(tok.clone()));
                            let save_err = {
                                let mut s = st_inner.lock().unwrap();
                                s.config.github_token = tok;
                                s.feed.load_error = None;
                                s.config.save().err()
                            };
                            Ok((prof, save_err))
                        }
                        Ok(_) => Err(anyhow::anyhow!("Токен gh CLI пустой")),
                        Err(e) => Err(e),
                    },
                    Err(e) => Err(e),
                };
                let st_ui = st_inner.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok((prof, save_err)) => {
                                let lang = st_ui.lock().unwrap().lang();
                                w.set_gh_authenticated(true);
                                w.set_gh_login(prof.login.clone().into());
                                update_accounts_summary_ui(&w, lang);
                                w.set_rate_limit_text(
                                    format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit)
                                        .into(),
                                );
                                if let Some(err) = save_err {
                                    tracing::warn!("Failed saving GitHub CLI token: {err}");
                                    w.set_toast_message(format!("{err}").into());
                                } else {
                                    w.set_toast_message(format!("GitHub: @{}", prof.login).into());
                                }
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
                .map(|w| w.get_set_gh_token().to_string().trim().to_string())
                .unwrap_or_default();
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = gh_inner.verify_token(&token).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(prof) if prof.authenticated => {
                                gh_inner.set_token(Some(token.clone()));
                                let (lang, save_err) = {
                                    let mut s = st_inner.lock().unwrap();
                                    s.config.github_token = token;
                                    s.feed.load_error = None;
                                    let err = s.config.save().err();
                                    (s.lang(), err)
                                };
                                w.set_gh_authenticated(true);
                                w.set_gh_login(prof.login.clone().into());
                                update_accounts_summary_ui(&w, lang);
                                w.set_rate_limit_text(
                                    format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit)
                                        .into(),
                                );
                                if let Some(err) = save_err {
                                    tracing::warn!("Failed saving GitHub token: {err}");
                                    w.set_toast_message(format!("{err}").into());
                                } else {
                                    w.set_toast_message(format!("GitHub: @{}", prof.login).into());
                                }
                            }
                            Ok(_) => w.set_toast_message("Token is empty".into()),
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
            let (client_id, save_err) = {
                let mut s = st.lock().unwrap();
                let mut err = None;
                if let Some(w) = w_weak.upgrade() {
                    s.config.github_client_id = w.get_set_gh_client_id().to_string();
                    err = s.config.save().err();
                }
                (s.config.effective_client_id(), err)
            };
            if let Some(err) = save_err
                && let Some(w) = w_weak.upgrade()
            {
                tracing::warn!("Failed saving GitHub Client ID: {err}");
                w.set_toast_message(format!("{err}").into());
            }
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
                                        let (lang, save_err) = {
                                            let mut s = st_inner.lock().unwrap();
                                            s.config.github_token = tok;
                                            let err = s.config.save().err();
                                            (s.lang(), err)
                                        };
                                        let w2 = w_inner.clone();
                                        let _ = slint::invoke_from_event_loop(move || {
                                            if let Some(w) = w2.upgrade() {
                                                w.set_gh_authenticated(true);
                                                w.set_gh_login(prof.login.clone().into());
                                                update_accounts_summary_ui(&w, lang);
                                                w.set_set_device_code("".into());
                                                if let Some(err) = save_err {
                                                    tracing::warn!(
                                                        "Failed saving Device Flow token: {err}"
                                                    );
                                                    w.set_toast_message(format!("{err}").into());
                                                } else {
                                                    w.set_toast_message(
                                                        format!(
                                                            "GitHub Device Flow: @{}",
                                                            prof.login
                                                        )
                                                        .into(),
                                                    );
                                                }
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
            let (lang, save_err) = {
                let mut s = st.lock().unwrap();
                s.config.github_token.clear();
                let err = s.config.save().err();
                (s.lang(), err)
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_gh_authenticated(false);
                w.set_gh_login("".into());
                w.set_set_gh_token("".into());
                update_accounts_summary_ui(&w, lang);
                w.set_rate_limit_text("GH API 60/60".into());
                if let Some(err) = save_err {
                    tracing::warn!("Failed saving GitHub logout: {err}");
                    w.set_toast_message(format!("{err}").into());
                } else {
                    w.set_toast_message(format!("GitHub: {}", lang.ui().settings_logout).into());
                }
            }
        });
    }

    // Clear SQLite + image disk cache
    {
        let st = state.clone();
        let db_c = db.clone();
        let img_c = image_cache.clone();
        let ic_c = icon_loader.clone();
        let rm_c = readme_images.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_clear_cache(move || {
            ic_c.clear_memory();
            rm_c.clear_memory();
            let lang = st.lock().unwrap().lang();
            let db_inner = db_c.clone();
            let img_inner = img_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn_blocking(move || {
                let _ = db_inner.clear_caches();
                let _ = img_inner.clear_disk_cache();
                let size_text = total_cache_size_text(&db_inner, Some(&img_inner), lang);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        w.set_set_cache_size(size_text.into());
                        w.set_toast_message(lang.ui().toast_cache_cleared.into());
                    }
                });
            });
        });
    }

    // Dismiss toast
    {
        let toast_c = toast.clone();
        let w_weak = win.as_weak();
        win.on_dismiss_toast(move || {
            if let Some(w) = w_weak.upgrade() {
                toast_c.dismiss(&w);
            }
        });
    }

    win.run()?;
    Ok(())
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use app::icons::{IconMemCache, MAX_MEM_ICONS};
    use gitshelf::image_cache::DecodedRgba;

    #[test]
    fn install_state_isolates_progress_when_switching_cards() {
        let mut st = AppState::new(AppConfig::default(), Vec::new(), false);
        let app_a = st.seed_apps[0].clone();
        let app_b = st.seed_apps[1].clone();
        let full_a = app_a.full_name();
        let full_b = app_b.full_name();

        st.current_app = Some(app_a.clone());
        let (op_id, cancel) = st.start_install(full_a.clone()).expect("starts install A");

        // Concurrent install blocked while A is active
        assert!(st.start_install(full_b.clone()).is_none());

        // While viewing A, progress updates apply to active card
        assert!(st.update_install_progress(op_id, 0.35, "СКАЧИВАНИЕ…"));
        assert!(st.active_install_for(&full_a).is_some());
        assert!(st.active_install_for(&full_b).is_none());

        // Switch to card B: progress for A is stored in state, NOT applied to card B UI
        st.current_app = Some(app_b);
        assert!(!st.update_install_progress(op_id, 0.70, "УСТАНОВКА…"));
        assert!(st.active_install_for(&full_b).is_none());

        // Switch back to card A: latest progress (0.70) is intact and visible again
        st.current_app = Some(app_a);
        let restored = st.active_install_for(&full_a).expect("A still active");
        assert!((restored.progress - 0.70).abs() < 0.001);
        assert_eq!(restored.stage, "УСТАНОВКА…");
        assert!(!cancel.is_cancelled());

        // Stale op_id does not clear active install
        st.finish_install(op_id + 99);
        assert!(st.active_install.is_some());

        // Matching op_id clears active install cleanly
        st.finish_install(op_id);
        assert!(st.active_install.is_none());
    }

    #[test]
    fn icon_mem_cache_evicts_oldest_at_cap() {
        let mut cache = IconMemCache::new();
        let dummy = DecodedRgba {
            width: 1,
            height: 1,
            bytes: vec![255, 255, 255, 255],
        };
        for i in 0..(MAX_MEM_ICONS + 25) {
            cache.insert(format!("owner/app-{i}"), dummy.clone());
        }
        assert_eq!(cache.map.len(), MAX_MEM_ICONS);
        assert!(!cache.map.contains_key("owner/app-0"));
        assert!(
            cache
                .map
                .contains_key(&format!("owner/app-{}", MAX_MEM_ICONS + 24))
        );
    }

    #[test]
    fn switching_sources_resets_results_and_cursor() {
        let mut state = AppState::new(AppConfig::default(), vec![], false);
        state.filter.platform = "linux".into();
        state.filter.nav_section = "flathub".into();
        state.reset_feed(false);
        assert!(state.visible_apps().is_empty());
        assert!(state.feed.cursor.has_more);
        let generation = state.feed.generation;
        state.feed.cursor.next_page = 5;
        state.filter.nav_section = "discover".into();
        state.reset_feed(false);
        assert_ne!(generation, state.feed.generation);
        assert_eq!(state.feed.cursor.next_page, 1);
        assert!(!state.visible_apps().is_empty());
    }

    #[test]
    fn news_badge_survives_restart_and_only_counts_unseen_apps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("news.db");
        let start = |db: &StoreDb| {
            let mut s = AppState::new(AppConfig::default(), vec![], false);
            db.record_news(&s.seed_apps, NewsBatch::Seed).unwrap();
            s.sync_news(db, false).unwrap();
            s
        };
        let visit = |s: &mut AppState, db: &StoreDb| {
            s.filter.nav_section = "new".into();
            s.reset_feed(false);
            s.sync_news(db, true).unwrap();
            assert_eq!(snapshot_catalog_ui(s, None).notifications.new_count, 0);
        };
        let db = StoreDb::open(&path).unwrap();
        let mut state = start(&db);
        // Static seed catalog establishes baseline without fake unread badges
        assert_eq!(snapshot_catalog_ui(&state, None).notifications.new_count, 0);
        visit(&mut state, &db);
        assert!(!state.visible_apps().is_empty());
        db.clear_caches().unwrap();
        drop(db);

        let db = StoreDb::open(&path).unwrap();
        let mut state = start(&db);
        assert_eq!(state.unread_new, 0);
        let mut app = state.seed_apps[0].clone();
        app.owner = "example".into();
        app.repo = "baseline".into();
        app.platforms = vec![state.host.platform_id().into()];
        app.is_new = true;
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        state.sync_news(&db, false).unwrap();
        assert_eq!(state.unread_new, 0);

        app.repo = "fresh".into();
        db.record_news(&[app.clone(), app.clone()], NewsBatch::Refresh)
            .unwrap();
        app.owner = "EXAMPLE".into();
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        let mut state = start(&db);
        assert_eq!(snapshot_catalog_ui(&state, None).notifications.new_count, 1);
        visit(&mut state, &db);
        assert!(state.find_app("example/fresh").is_some());
        app.pushed_at = chrono::Utc::now().to_rfc3339();
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        assert_eq!(start(&db).unread_new, 0);

        app.repo = "viewed-on-page-two".into();
        db.record_news(&[app.clone()], NewsBatch::ViewedPage)
            .unwrap();
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        assert_eq!(start(&db).unread_new, 0);
        app.repo = "arrived-while-open".into();
        db.record_news(&[app], NewsBatch::Refresh).unwrap();
        state.sync_news(&db, true).unwrap();
        assert!(state.find_app("example/arrived-while-open").is_some());
        assert_eq!(start(&db).unread_new, 0);
    }

    #[test]
    fn notification_items_list_updates_and_unread_news() {
        let dir = tempfile::tempdir().unwrap();
        let db = StoreDb::open(&dir.path().join("store.db")).unwrap();
        let installed = gitshelf::models::InstalledApp {
            full_name: "acme/tool".into(),
            name: "Tool".into(),
            version: "v1.0.0".into(),
            asset_id: 1,
            asset_name: "tool.AppImage".into(),
            install_kind: "appimage".into(),
            exec_path: "/tmp/tool".into(),
            desktop_path: String::new(),
            files: Vec::new(),
            installed_at: "2026-01-01T00:00:00Z".into(),
            latest_available: "v1.2.0".into(),
            description: String::new(),
            avatar_url: String::new(),
        };
        let mut state = AppState::new(AppConfig::default(), vec![installed], false);
        db.record_news(&[], NewsBatch::Refresh).unwrap();
        let fresh = gitshelf::models::AppSummary {
            owner: "acme".into(),
            repo: "fresh-app".into(),
            name: "Fresh App".into(),
            description: "Fresh release".into(),
            category: "dev".into(),
            platforms: vec!["linux".into()],
            stars: 10,
            forks: 1,
            open_issues: 0,
            downloads: 0,
            latest_version: "v0.5.0".into(),
            best_format: "AppImage".into(),
            license: "MIT".into(),
            pushed_at: "2026-01-01T00:00:00Z".into(),
            default_branch: "main".into(),
            is_new: true,
            avatar_url: String::new(),
        };
        db.record_news(&[fresh], NewsBatch::Refresh).unwrap();
        state.sync_news(&db, false).unwrap();

        let snap = snapshot_catalog_ui(&state, None);
        assert_eq!(snap.notifications.updates_count, 1);
        assert_eq!(snap.notifications.new_count, 1);
        assert_eq!(snap.notifications.items.len(), 2);
        assert_eq!(snap.notifications.items[0].kind.as_str(), "update");
        assert_eq!(snap.notifications.items[0].title.as_str(), "Tool");
        assert_eq!(
            snap.notifications.items[0].subtitle.as_str(),
            "v1.0.0 → v1.2.0"
        );
        assert_eq!(snap.notifications.items[1].kind.as_str(), "new");
        assert_eq!(snap.notifications.items[1].title.as_str(), "Fresh App");
        assert_eq!(snap.notifications.items[1].subtitle.as_str(), "v0.5.0");

        // Marking news as viewed clears unread news notifications while keeping updates
        state.sync_news(&db, true).unwrap();
        let after = snapshot_catalog_ui(&state, None);
        assert_eq!(after.notifications.items.len(), 1);
        assert_eq!(after.notifications.items[0].kind.as_str(), "update");

        // Fast-path notification snapshot stays in sync across 0 -> 1 -> 0 lifecycle:
        // update applied (version catches up) -> 0, new update discovered -> 1, uninstalled -> 0
        if let Some(app) = state.installed_map.get_mut("acme/tool") {
            app.version = "v1.2.0".into();
        }
        let synced = crate::app::state::snapshot_notifications(&state);
        assert_eq!(synced.updates_count, 0);
        assert!(synced.items.is_empty());

        if let Some(app) = state.installed_map.get_mut("acme/tool") {
            app.latest_available = "v1.3.0".into();
        }
        let discovered = crate::app::state::snapshot_notifications(&state);
        assert_eq!(discovered.updates_count, 1);
        assert_eq!(discovered.items.len(), 1);
        assert_eq!(discovered.items[0].subtitle.as_str(), "v1.2.0 → v1.3.0");

        state.installed_map.remove("acme/tool");
        let uninstalled = crate::app::state::snapshot_notifications(&state);
        assert_eq!(uninstalled.updates_count, 0);
        assert!(uninstalled.items.is_empty());
    }

    #[test]
    fn notification_click_finds_app_and_marks_only_selected_news_read() {
        let dir = tempfile::tempdir().unwrap();
        let db = StoreDb::open(&dir.path().join("store.db")).unwrap();
        db.record_news(&[], NewsBatch::Refresh).unwrap();
        let make_news = |repo: &str, name: &str| gitshelf::models::AppSummary {
            owner: "acme".into(),
            repo: repo.into(),
            name: name.into(),
            description: "Desc".into(),
            category: "dev".into(),
            platforms: vec!["linux".into()],
            stars: 5,
            forks: 0,
            open_issues: 0,
            downloads: 0,
            latest_version: "v1.0.0".into(),
            best_format: "AppImage".into(),
            license: "MIT".into(),
            pushed_at: "2026-01-01T00:00:00Z".into(),
            default_branch: "main".into(),
            is_new: true,
            avatar_url: String::new(),
        };
        db.record_news(
            &[
                make_news("first", "First App"),
                make_news("second", "Second App"),
            ],
            NewsBatch::Refresh,
        )
        .unwrap();
        let mut state = AppState::new(AppConfig::default(), Vec::new(), false);
        state.filter.query = "unrelated-search".into();
        state.sync_news(&db, false).unwrap();

        // Even with an active search query, clicking a notification finds the app by full_name
        assert!(state.find_app("acme/first").is_some());
        assert_eq!(state.unread_new, 2);

        // Marking only the clicked news item read leaves the other unread in state and DB
        assert!(state.mark_news_item_read(&db, "acme/first").unwrap());
        let notifs = crate::app::state::snapshot_notifications(&state);
        assert_eq!(notifs.new_count, 1);
        assert_eq!(notifs.items.len(), 1);
        assert_eq!(notifs.items[0].full_name.as_str(), "acme/second");
        assert_eq!(db.unread_news(false).unwrap().len(), 1);
    }

    #[test]
    fn pagination_appends_new_pages_below_existing_items_without_reordering() {
        let mut state = AppState::new(AppConfig::default(), Vec::new(), false);
        state.reset_feed(false);
        let initial_keys: Vec<String> = state
            .visible_apps()
            .iter()
            .map(gitshelf::models::AppSummary::full_name)
            .collect();
        assert!(!initial_keys.is_empty());

        let make_app = |repo: &str, stars: u64| gitshelf::models::AppSummary {
            owner: "page-test".into(),
            repo: repo.into(),
            name: repo.into(),
            description: "App".into(),
            category: "dev".into(),
            platforms: vec!["linux".into()],
            stars,
            forks: 0,
            open_issues: 0,
            downloads: 0,
            latest_version: "v1.0.0".into(),
            best_format: "AppImage".into(),
            license: "MIT".into(),
            pushed_at: "2026-12-25T00:00:00Z".into(),
            default_branch: "main".into(),
            is_new: false,
            avatar_url: String::new(),
        };

        // Page 1 appended after seed items
        let mut page1 = vec![make_app("p1-low", 100), make_app("p1-high", 500)];
        gitshelf::catalog::sort_catalog(&mut page1, &state.filter.sort_by);
        let mut seen = std::mem::take(&mut state.feed.seen_keys);
        merge_unique_apps(&mut seen, &mut state.feed.remote_apps, page1);
        state.feed.seen_keys = seen;
        let after_p1: Vec<String> = state
            .visible_apps()
            .iter()
            .map(gitshelf::models::AppSummary::full_name)
            .collect();
        assert_eq!(&after_p1[..initial_keys.len()], initial_keys.as_slice());
        assert_eq!(
            &after_p1[initial_keys.len()..],
            &["page-test/p1-high", "page-test/p1-low"]
        );

        // Page 2 has a much higher star count, yet must append strictly below page 1
        let mut page2 = vec![make_app("p2-huge", 999_999), make_app("p2-mid", 250)];
        gitshelf::catalog::sort_catalog(&mut page2, &state.filter.sort_by);
        let mut seen = std::mem::take(&mut state.feed.seen_keys);
        merge_unique_apps(&mut seen, &mut state.feed.remote_apps, page2);
        state.feed.seen_keys = seen;
        let after_p2: Vec<String> = state
            .visible_apps()
            .iter()
            .map(gitshelf::models::AppSummary::full_name)
            .collect();
        assert_eq!(&after_p2[..after_p1.len()], after_p1.as_slice());
        assert_eq!(
            &after_p2[after_p1.len()..],
            &["page-test/p2-huge", "page-test/p2-mid"]
        );
    }

    #[test]
    fn uninstall_guard_blocks_duplicate_uninstall_and_conflicting_install() {
        let mut state = AppState::new(AppConfig::default(), Vec::new(), false);
        assert!(state.start_uninstall("acme/app"));
        // Second click on uninstall is rejected
        assert!(!state.start_uninstall("ACME/APP"));
        // Installing the same app while uninstalling is rejected
        assert!(state.start_install("acme/app".into()).is_none());
        // After finishing uninstall, both actions are allowed again
        state.finish_uninstall("acme/app");
        let (op_id, _) = state.start_install("acme/app".into()).unwrap();
        // Cannot uninstall while installing the same app
        assert!(!state.start_uninstall("acme/app"));
        state.finish_install(op_id);
        assert!(state.start_uninstall("acme/app"));
    }

    #[test]
    fn installed_section_filters_locally_by_query_preserving_update_priority() {
        let mk = |repo: &str, name: &str, latest: &str| gitshelf::models::InstalledApp {
            full_name: format!("acme/{repo}"),
            name: name.into(),
            version: "v1.0.0".into(),
            asset_id: 1,
            asset_name: "a.AppImage".into(),
            install_kind: "AppImage".into(),
            exec_path: format!("/tmp/{repo}"),
            desktop_path: String::new(),
            files: Vec::new(),
            installed_at: "2026-01-01T00:00:00Z".into(),
            latest_available: latest.into(),
            description: format!("Desc for {name}"),
            avatar_url: String::new(),
        };
        let mut state = AppState::new(
            AppConfig::default(),
            vec![
                mk("blue", "Blue", "v1.0.0"),
                mk("green", "Green", "v1.0.0"),
                mk("green-upd", "Green Upd", "v2.0.0"),
            ],
            false,
        );
        state.filter.nav_section = "installed".into();
        state.filter.query = "green".into();
        let visible = state.visible_apps();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].name, "Green Upd");
        assert_eq!(visible[1].name, "Green");
    }

    #[test]
    fn preferred_release_matches_update_tag_skipping_empty_newer_release() {
        use gitshelf::asset_ranker::{HostEnv, LinuxDistro};
        use gitshelf::models::{InstalledApp, ReleaseAsset, ReleaseInfo};

        let host = HostEnv::linux(LinuxDistro::Arch, "x86_64");
        let mk_rel = |tag: &str, assets: Vec<ReleaseAsset>| ReleaseInfo {
            id: 1,
            tag_name: tag.into(),
            name: tag.into(),
            body: String::new(),
            prerelease: false,
            draft: false,
            published_at: String::new(),
            html_url: String::new(),
            assets,
        };
        let appimage = ReleaseAsset {
            id: 10,
            name: "app-2.0-x86_64.AppImage".into(),
            size: 1024,
            download_count: 1,
            browser_download_url: "https://example.invalid/app-2.0.AppImage".into(),
            content_type: "application/octet-stream".into(),
            digest: None,
        };
        let releases = vec![
            mk_rel("v3.0.0", vec![]),
            mk_rel("v2.0.0", vec![appimage.clone()]),
            mk_rel("v1.0.0", vec![appimage]),
        ];
        let installed = InstalledApp {
            full_name: "acme/app".into(),
            name: "app".into(),
            version: "v1.0.0".into(),
            asset_id: 1,
            asset_name: "app-1.0.AppImage".into(),
            install_kind: "AppImage".into(),
            exec_path: "/tmp/app".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: String::new(),
            latest_available: "v2.0.0".into(),
            description: String::new(),
            avatar_url: String::new(),
        };

        // Must pick v2.0.0 (index 1) instead of empty v3.0.0 (index 0)
        assert_eq!(
            crate::app::state::select_preferred_release_idx(
                &releases,
                Some(&installed),
                &host,
                true
            ),
            1
        );
        // Even without an installed entry, picks first compatible release (v2.0.0)
        assert_eq!(
            crate::app::state::select_preferred_release_idx(&releases, None, &host, true),
            1
        );
    }

    #[test]
    fn readme_chunk_pagination_handles_theme_hidden_images_and_enforces_global_image_cap() {
        use crate::app::icons::MAX_INLINE_IMAGES_PER_VIEW;
        use gitshelf::models::{ReadmeBlock, ReadmeBlockKind};

        // 210 blocks: blocks 101..180 are #gh-light-mode-only images (dark_url = ""),
        // plus 30 visible images scattered across the whole document to test global cap.
        let mut blocks = Vec::with_capacity(210);
        for i in 0..210usize {
            if (101..=180).contains(&i) {
                blocks.push(ReadmeBlock {
                    kind: ReadmeBlockKind::Image,
                    level: 0,
                    text: format!("light-only-{i}"),
                    secondary: String::new(),
                    url: format!("https://example.invalid/light-{i}.png"),
                    dark_url: String::new(),
                    checked: 0,
                    translatable: false,
                });
            } else if i % 6 == 0 {
                blocks.push(ReadmeBlock {
                    kind: ReadmeBlockKind::Image,
                    level: 0,
                    text: format!("img-{i}"),
                    secondary: String::new(),
                    url: format!("https://example.invalid/img-{i}.png"),
                    dark_url: format!("https://example.invalid/img-{i}.png"),
                    checked: 0,
                    translatable: false,
                });
            } else {
                blocks.push(ReadmeBlock {
                    kind: ReadmeBlockKind::Paragraph,
                    level: 0,
                    text: format!("para-{i}"),
                    secondary: String::new(),
                    url: String::new(),
                    dark_url: String::new(),
                    checked: 0,
                    translatable: true,
                });
            }
        }

        let mut state = AppState::new(AppConfig::default(), Vec::new(), false);
        state.readme_doc.overview_blocks = blocks;

        let mut collected = Vec::new();
        let mut fetched_urls = std::collections::HashSet::new();
        let first = state.prepare_readme_initial_chunk(None);
        for u in &first.urls_to_fetch {
            fetched_urls.insert(u.clone());
        }
        for item in &first.items {
            collected.push(item.text.to_string());
        }
        assert_eq!(collected.len(), 100);
        assert_eq!(first.remaining_visible, 30);

        let second = state.prepare_readme_expand_chunk(None);
        for u in &second.urls_to_fetch {
            fetched_urls.insert(u.clone());
        }
        for item in &second.items {
            collected.push(item.text.to_string());
        }
        // All 130 visible blocks yielded uniquely with zero duplicates and tail intact
        assert_eq!(second.remaining_visible, 0);
        assert!(state.readme_expanded_all);
        assert_eq!(collected.len(), 130);
        let unique: std::collections::HashSet<&String> = collected.iter().collect();
        assert_eq!(unique.len(), 130);
        assert_eq!(collected.last().map(String::as_str), Some("para-209"));
        // Global inline image fetch cap MUST hold across chunks (<= 16 total)
        assert!(
            fetched_urls.len() <= MAX_INLINE_IMAGES_PER_VIEW,
            "fetched {} > cap {}",
            fetched_urls.len(),
            MAX_INLINE_IMAGES_PER_VIEW
        );
    }

    #[test]
    fn find_app_recovers_open_read_news_and_close_detail_cancels_token() {
        let mut state = AppState::new(AppConfig::default(), Vec::new(), false);
        let news_app = gitshelf::models::AppSummary {
            owner: "only-news".into(),
            repo: "fresh".into(),
            name: "Fresh".into(),
            description: "Brand new release".into(),
            category: "utils".into(),
            platforms: vec!["linux".into()],
            stars: 42,
            forks: 1,
            open_issues: 0,
            downloads: 0,
            latest_version: "v1.0.0".into(),
            best_format: "AppImage".into(),
            license: "MIT".into(),
            pushed_at: String::new(),
            default_branch: "main".into(),
            is_new: true,
            avatar_url: String::new(),
        };
        state.unread_news_items.push(news_app.clone());
        state.unread_new = 1;
        state.current_app = Some(news_app);
        let token = CancellationToken::new();
        state.detail_cancel = Some(token.clone());
        let gen_before = state.detail_generation;

        // Marking the news item read removes it from unread_news_items,
        // yet find_app must still resolve it via current_app for refresh!
        state.apply_news_item_read("only-news/fresh");
        assert!(state.unread_news_items.is_empty());
        assert!(state.find_app("only-news/fresh").is_some());

        // Closing detail must cancel the active detail token, advance generation, and clear current_app
        state.close_detail();
        assert!(token.is_cancelled());
        assert_eq!(state.detail_generation, gen_before.wrapping_add(1));
        assert!(state.current_app.is_none());
    }

    #[test]
    fn readme_image_negative_cache_expires_and_clears_on_refresh() {
        use crate::app::icons::{NEGATIVE_IMAGE_CACHE_TTL, ReadmeImageMemCache};
        use gitshelf::image_cache::DecodedRgba;
        use std::time::{Duration, Instant};

        let mut cache = ReadmeImageMemCache::new();
        let ok_url = "https://example.invalid/ok.png".to_string();
        let fresh_fail = "https://example.invalid/fresh-fail.png".to_string();
        let stale_fail = "https://example.invalid/stale-fail.png".to_string();

        cache.insert(
            ok_url.clone(),
            Some(DecodedRgba {
                width: 1,
                height: 1,
                bytes: vec![255, 255, 255, 255],
            }),
        );
        cache.insert(fresh_fail.clone(), None);
        let expired_at = Instant::now()
            .checked_sub(NEGATIVE_IMAGE_CACHE_TTL + Duration::from_secs(1))
            .unwrap();
        cache.insert_failed_at(stale_fail.clone(), expired_at);

        // Fresh negative entry is cached, expired negative entry is evicted on read
        assert!(matches!(cache.get(&fresh_fail), Some(None)));
        assert!(cache.get(&stale_fail).is_none());
        assert!(!cache.contains_valid(&stale_fail));

        // Manual refresh clears remaining negative entries while preserving valid loaded images
        cache.clear_failed();
        assert!(cache.get(&fresh_fail).is_none());
        assert!(matches!(cache.get(&ok_url), Some(Some(_))));
    }
}
