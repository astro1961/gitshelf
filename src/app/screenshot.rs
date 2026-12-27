use crate::app::icons::{IconLoader, compute_inline_image_height};
use crate::app::state::{
    AppState, apply_catalog_snapshot_ui, snapshot_catalog_ui, to_ui_readme_blocks,
};
use crate::app::{
    apply_locale_to_window, apply_theme_to_window, sync_settings_to_ui, update_accounts_summary_ui,
};
use crate::{MainWindow, UiAppItem, UiReadmeBlock};
use anyhow::Result;
use gitshelf::aur::AUR;
use gitshelf::config::AppConfig;
use gitshelf::db::StoreDb;
use gitshelf::i18n::{Lang, LangPref};
use gitshelf::image_cache::{DecodedRgba, ImageCache};
use gitshelf::models::InstalledApp;
use gitshelf::readme_parser::{RepoContext, parse_readme};
use gitshelf::theme::OmarchyTheme;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::rc::Rc;
use tokio::runtime::Runtime;

fn make_sample_readme_banner() -> DecodedRgba {
    let w = 720u32;
    let h = 210u32;
    let mut bytes = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let border = x < 2 || x >= w - 2 || y < 2 || y >= h - 2;
            let header = (2..28).contains(&y);
            let bar1 = (54..74).contains(&y) && (32..540).contains(&x);
            let bar2 = (92..112).contains(&y) && (32..210).contains(&x);
            let bar3 = (134..154).contains(&y) && (32..620).contains(&x);
            let bar4 = (166..182).contains(&y) && (32..160).contains(&x);
            let grid = !header && (x % 36 == 0 || y % 36 == 0);
            let (r, g, b) = if border {
                (0x89, 0xb4, 0xfa)
            } else if header {
                (0x1e, 0x1e, 0x2e)
            } else if bar1 {
                (0x45, 0x47, 0x5a)
            } else if bar2 {
                (0xa6, 0xe3, 0xa1)
            } else if bar3 {
                (0x45, 0x47, 0x5a)
            } else if bar4 {
                (0x94, 0xe2, 0xd5)
            } else if grid {
                (0x1b, 0x1b, 0x29)
            } else {
                (0x11, 0x11, 0x1b)
            };
            bytes[idx] = r;
            bytes[idx + 1] = g;
            bytes[idx + 2] = b;
            bytes[idx + 3] = 255;
        }
    }
    DecodedRgba {
        width: w,
        height: h,
        bytes,
    }
}

pub fn run_headless_screenshot(out_path: &str, view: &str, lang_code: &str) -> Result<()> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};

    struct HeadlessPlatform {
        window: Rc<MinimalSoftwareWindow>,
    }
    impl Platform for HeadlessPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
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

    let lang = LangPref::parse(lang_code).resolve();

    let mut cfg = AppConfig::default();
    cfg.ui.language = lang.code().into();
    cfg.translation.target_lang = lang.translation_target_code().into();
    let dir = std::env::temp_dir().join("gitshelf_headless_check.db");
    let db = StoreDb::open(&dir)?;
    let mut state = AppState::new(cfg.clone(), Vec::new(), theme.is_light);
    apply_locale_to_window(&main_win, lang, &state.host);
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
            description: String::new(),
            avatar_url: String::new(),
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
            exec_path: "~/.local/share/gitshelf/apps/localsend".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-12-01T10:00:00Z".into(),
            latest_available: "v1.17.0".into(),
            description: String::new(),
            avatar_url: String::new(),
        },
    );

    main_win.set_host_label(state.host.label().into());
    main_win.set_is_linux_host(state.host.is_linux());
    main_win.set_host_os_id(state.host.platform_id().into());
    main_win.set_host_os_chip(state.host.os_chip_label().into());
    main_win.set_selected_platform(state.host.platform_id().into());
    main_win.set_app_version(env!("CARGO_PKG_VERSION").into());
    main_win.set_gh_authenticated(true);
    main_win.set_gh_login("astro1961".into());
    update_accounts_summary_ui(&main_win, lang);
    main_win.set_rate_limit_text("GH API 4980/5000".into());
    main_win.set_last_sync_text(lang.format_synced_at("14:30", true).into());
    sync_settings_to_ui(&main_win, &cfg, &db, None);
    let headless_icons = ImageCache::new().ok().map(IconLoader::new);
    if let Some(ref ic) = headless_icons
        && let Ok(rt_h) = Runtime::new()
    {
        let visible = state.visible_apps();
        rt_h.block_on(async {
            let mut tasks = Vec::new();
            for app in visible.into_iter().take(15) {
                let key = app.full_name().to_lowercase();
                let url = app.effective_avatar_url();
                let cache_c = ic.cache.clone();
                let mem_c = ic.mem.clone();
                tasks.push(tokio::spawn(async move {
                    if let Ok(Ok(rgba)) = tokio::time::timeout(
                        std::time::Duration::from_secs(4),
                        cache_c.fetch_rgba(&url, 96),
                    )
                    .await
                    {
                        mem_c.lock().unwrap().insert(key, rgba);
                    }
                }));
            }
            for t in tasks {
                let _ = t.await;
            }
        });
    }
    apply_catalog_snapshot_ui(
        &main_win,
        snapshot_catalog_ui(&state, headless_icons.as_ref()),
        None,
    );
    if view == "detail"
        && let Some(ref ic) = headless_icons
        && let Some(img) = ic.get_image("rtk-ai/rtk")
    {
        main_win.set_detail_icon(img);
        main_win.set_detail_has_icon(true);
    }

    match view {
        "list" => {
            main_win.set_sidebar_collapsed(true);
            main_win.set_view_mode("list".into());
            main_win.set_status_text("LIST VIEW".into());
        }
        "aur" => {
            let rows = [("paru", "2.1.0-1"), ("yay", "13.1.0-1")]
                .into_iter()
                .map(|(name, version)| UiAppItem {
                    full_name: format!("{AUR}/{name}").into(),
                    owner: AUR.into(),
                    name: name.into(),
                    version: version.into(),
                    initials: name[..2].to_uppercase().into(),
                    format_tag: "AUR".into(),
                    stars_text: "—".into(),
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            main_win.set_catalog_items(ModelRc::from(Rc::new(VecModel::from(rows))));
            main_win.set_active_nav("aur".into());
            main_win.set_page_title("AUR".into());
            main_win.set_sidebar_collapsed(true);
            main_win.set_detail_open(true);
            main_win.set_selected_full_name(format!("{AUR}/paru").into());
            main_win.set_detail_name("paru".into());
            main_win.set_detail_owner(AUR.into());
            main_win.set_detail_initials("PA".into());
            main_win.set_detail_description("Feature packed AUR helper".into());
            main_win.set_detail_license("GPL-3.0-or-later".into());
            main_win.set_detail_asset_badge("AUR".into());
            main_win.set_detail_install_target(
                match lang {
                    Lang::En => "AUR  2.1.0-1    ·    Not installed",
                    Lang::Ru => "AUR  2.1.0-1    ·    Не установлен",
                    Lang::Ua => "AUR  2.1.0-1    ·    Не встановлено",
                    Lang::Zh => "AUR  2.1.0-1    ·    未安装",
                }
                .into(),
            );
            main_win.set_detail_install_label(format!("{} · yay", lang.ui().action_install).into());
            main_win.set_aur_enabled(true);
            let doc = parse_readme(
                "## AUR Package\n\n- Package base: `paru`\n- License: GPL-3.0-or-later\n\n## Dependencies\n\n`pacman`, `git`",
                &RepoContext::new(AUR, "paru", ""),
            );
            let (model, _) = to_ui_readme_blocks(&doc.overview_blocks, theme.is_light, None);
            main_win.set_detail_readme_blocks(model);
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
            main_win.set_detail_supported_platforms(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("LINUX"),
                SharedString::from("WINDOWS"),
                SharedString::from("MACOS"),
            ]))));
            main_win.set_detail_asset_header(
                lang.format_asset_header_for_host(&state.host.label())
                    .into(),
            );
            main_win.set_detail_license("MIT".into());
            main_win.set_detail_pushed(
                match lang {
                    Lang::En => "2d ago",
                    Lang::Ru => "2 дн. назад",
                    Lang::Ua => "2 дн. тому",
                    Lang::Zh => "2天前",
                }
                .into(),
            );
            main_win.set_detail_stars("90k".into());
            main_win.set_detail_forks("5.1k".into());
            main_win.set_detail_issues("142".into());
            main_win.set_detail_starred(true);
            main_win.set_detail_asset_badge("v1.3.0 · ARCH MATCH".into());
            main_win.set_detail_install_label(
                format!("{} v1.3.0 · 4.8 MB", lang.ui().action_install).into(),
            );
            main_win.set_detail_install_target("~/.local/bin/rtk".into());
            main_win.set_detail_versions(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("v1.3.0"),
                SharedString::from("v1.2.4"),
            ]))));
            main_win.set_detail_assets(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("rtk-x86_64-unknown-linux-gnu.tar.gz  [BEST] · 4.8 MB"),
                SharedString::from("rtk-x86_64-unknown-linux-musl.tar.gz  [TAR.GZ] · 4.9 MB"),
            ]))));

            let sample_md = match lang {
                Lang::Ru => {
                    r#"
# rtk — Rust Token Killer

> [!NOTE]
> Нативный Storefront-рендер README (`comrak` + `scraper`): бейджи shields.io не ломают ширину, скриншоты встроены прямо в текст, а код защищён от искажений при переводе.

![rtk Terminal Dashboard — 84% экономии токенов](https://gitshelf.local/rtk-preview.png)

```bash
rtk init --global && rtk gain
```
"#
                }
                Lang::Ua => {
                    r#"
# rtk — Rust Token Killer

> [!NOTE]
> Нативний Storefront-рендер README (`comrak` + `scraper`): бейджі shields.io не ламають ширину, скриншоти вбудовані в текст, а код захищений під час перекладу.

![rtk Terminal Dashboard — 84% економії токенів](https://gitshelf.local/rtk-preview.png)

```bash
rtk init --global && rtk gain
```
"#
                }
                _ => {
                    r#"
# rtk — Rust Token Killer

> [!NOTE]
> Native storefront README renderer (`comrak` + `scraper`): shields.io badges wrap cleanly, inline screenshots load asynchronously, and code blocks stay untouched during translation.

![rtk Terminal Dashboard — 84% token savings](https://gitshelf.local/rtk-preview.png)

```bash
rtk init --global && rtk gain
```
"#
                }
            };
            let doc = parse_readme(sample_md, &RepoContext::new("rtk-ai", "rtk", "main"));
            let (model, _) = to_ui_readme_blocks(&doc.overview_blocks, theme.is_light, None);
            if let Some(vec_model) = model.as_any().downcast_ref::<VecModel<UiReadmeBlock>>() {
                let sample_banner = make_sample_readme_banner();
                let banner_h =
                    compute_inline_image_height(sample_banner.width, sample_banner.height);
                for idx in 0..vec_model.row_count() {
                    if let Some(mut row) = vec_model.row_data(idx)
                        && row.kind == "image"
                    {
                        row.img = sample_banner.to_slint_image();
                        row.img_state = 1;
                        row.img_height = banner_h;
                        vec_model.set_row_data(idx, row);
                    }
                }
            }
            main_win.set_detail_readme_blocks(model);
            main_win.set_status_text("DETAIL VIEW".into());
        }
        "settings" => {
            main_win.set_active_nav("settings".into());
            main_win.set_set_tr_provider("deepl".into());
            main_win.set_set_tr_endpoint("https://api-free.deepl.com/v2/translate".into());
            main_win.set_set_tr_test_result(
                match lang {
                    Lang::En => "✓ DeepL is ready",
                    Lang::Ru => "✓ DeepL готов к работе",
                    Lang::Ua => "✓ DeepL готовий до роботи",
                    Lang::Zh => "✓ DeepL 已就绪",
                }
                .into(),
            );
            main_win.set_status_text("SETTINGS".into());
        }
        "settings-system" => {
            main_win.set_active_nav("settings".into());
            main_win.set_settings_tab("system".into());
            main_win.set_status_text("SETTINGS · INTERFACE".into());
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
