pub mod icons;
#[cfg(feature = "screenshots")]
pub mod screenshot;
pub mod state;
pub mod sync;

use crate::{MainWindow, Palette, Tr};
use gitshelf::config::{AppConfig, TranslateProviderKind};
use gitshelf::db::StoreDb;
use gitshelf::i18n::{Lang, LangPref};
use gitshelf::image_cache::ImageCache;
use gitshelf::models::format_bytes;
use gitshelf::theme::OmarchyTheme;
use slint::ComponentHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warn,
    Error,
}

impl ToastLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Success => "success",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// Manages short auto-dismissing in-app toast notifications (backed by Slint's Timer).
#[derive(Clone, Default)]
pub struct ToastManager {
    seq: Arc<AtomicU64>,
}

impl ToastManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn show(&self, win: &MainWindow, msg: impl Into<String>, level: ToastLevel) {
        let my_seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        win.set_toast_level(level.as_str().into());
        win.set_toast_message(msg.into().into());
        win.set_toast_seq(my_seq as i32);
    }

    pub fn dismiss(&self, win: &MainWindow) {
        self.seq.fetch_add(1, Ordering::SeqCst);
        win.set_toast_message("".into());
    }
}

pub fn apply_theme_to_window(win: &MainWindow, theme: &OmarchyTheme) {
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

pub fn apply_locale_to_window(win: &MainWindow, lang: Lang) {
    let tr = win.global::<Tr>();
    let s = lang.ui();

    // Sidebar navigation & filters
    tr.set_nav_header(s.nav_header.into());
    tr.set_nav_discover(s.nav_discover.into());
    tr.set_nav_new(s.nav_new.into());
    tr.set_nav_popular(s.nav_popular.into());
    tr.set_nav_starred(s.nav_starred.into());
    tr.set_nav_installed(s.nav_installed.into());
    tr.set_nav_settings(s.nav_settings.into());
    tr.set_filters_header(s.filters_header.into());
    tr.set_filter_platforms(s.filter_platforms.into());
    tr.set_filter_all_platforms(s.filter_all_platforms.into());
    tr.set_filter_categories(s.filter_categories.into());
    tr.set_cat_all(s.cat_all.into());
    tr.set_cat_ai(s.cat_ai.into());
    tr.set_cat_dev(s.cat_dev.into());
    tr.set_cat_privacy(s.cat_privacy.into());
    tr.set_cat_network(s.cat_network.into());
    tr.set_cat_media(s.cat_media.into());
    tr.set_cat_reading(s.cat_reading.into());
    tr.set_cat_social(s.cat_social.into());
    tr.set_cat_utils(s.cat_utils.into());
    tr.set_tooltip_collapse_sidebar(s.tooltip_collapse_sidebar.into());
    tr.set_tooltip_expand_sidebar(s.tooltip_expand_sidebar.into());
    tr.set_profile_accounts(s.profile_accounts.into());

    // Top bar & catalog
    tr.set_source_label(s.source_label.into());
    tr.set_custom_server_btn(s.custom_server_btn.into());
    tr.set_all_os_chip(s.all_os_chip.into());
    tr.set_search_placeholder(s.search_placeholder.into());
    tr.set_search_placeholder_aur(s.search_placeholder_aur.into());
    tr.set_search_placeholder_flathub(s.search_placeholder_flathub.into());
    tr.set_tooltip_refresh(s.tooltip_refresh.into());
    tr.set_view_grid(s.view_grid.into());
    tr.set_view_list(s.view_list.into());
    tr.set_votes_prefix(s.votes_prefix.into());
    tr.set_col_app(s.col_app.into());
    tr.set_col_description(s.col_description.into());
    tr.set_col_format(s.col_format.into());
    tr.set_col_version(s.col_version.into());
    tr.set_col_rating(s.col_rating.into());
    tr.set_col_action(s.col_action.into());
    tr.set_rail_header(s.rail_header.into());
    tr.set_feed_loading_compact(s.feed_loading_compact.into());
    tr.set_feed_loading_more(s.feed_loading_more.into());
    tr.set_feed_retry(s.feed_retry.into());
    tr.set_feed_load_more_compact(s.feed_load_more_compact.into());
    tr.set_feed_load_more_prefix(s.feed_load_more_prefix.into());
    tr.set_feed_all_compact_prefix(s.feed_all_compact_prefix.into());
    tr.set_feed_all_loaded_prefix(s.feed_all_loaded_prefix.into());
    tr.set_feed_empty(s.feed_empty.into());
    tr.set_feed_loading_apps(s.feed_loading_apps.into());
    tr.set_feed_load_failed(s.feed_load_failed.into());

    // Notifications popover & lightbox
    tr.set_notif_title(s.notif_title.into());
    tr.set_notif_updates_prefix(s.notif_updates_prefix.into());
    tr.set_notif_up_to_date(s.notif_up_to_date.into());
    tr.set_notif_open(s.notif_open.into());
    tr.set_notif_new_prefix(s.notif_new_prefix.into());
    tr.set_notif_no_new(s.notif_no_new.into());
    tr.set_notif_view(s.notif_view.into());
    tr.set_notif_check(s.notif_check.into());
    tr.set_lightbox_close(s.lightbox_close.into());

    // Detail view & README
    tr.set_detail_project_link(s.detail_project_link.into());
    tr.set_detail_updated_prefix(s.detail_updated_prefix.into());
    tr.set_detail_platforms_label(s.detail_platforms_label.into());
    tr.set_detail_aur_warning(s.detail_aur_warning.into());
    tr.set_detail_aur_check_version(s.detail_aur_check_version.into());
    tr.set_detail_channel_stable(s.detail_channel_stable.into());
    tr.set_detail_channel_all(s.detail_channel_all.into());
    tr.set_detail_installed_prefix(s.detail_installed_prefix.into());
    tr.set_detail_all_platforms_on(s.detail_all_platforms_on.into());
    tr.set_detail_all_platforms_off(s.detail_all_platforms_off.into());
    tr.set_detail_version_label(s.detail_version_label.into());
    tr.set_detail_action_label(s.detail_action_label.into());
    tr.set_detail_install_readme(s.detail_install_readme.into());
    tr.set_detail_update_btn(s.detail_update_btn.into());
    tr.set_detail_open_btn(s.detail_open_btn.into());
    tr.set_detail_uninstall_btn(s.detail_uninstall_btn.into());
    tr.set_detail_source_only_banner(s.detail_source_only_banner.into());
    tr.set_detail_open_install_section(s.detail_open_install_section.into());
    tr.set_detail_copy_btn(s.detail_copy_btn.into());
    tr.set_detail_stat_stars(s.detail_stat_stars.into());
    tr.set_detail_stat_forks(s.detail_stat_forks.into());
    tr.set_detail_stat_target(s.detail_stat_target.into());
    tr.set_detail_aur_info(s.detail_aur_info.into());
    tr.set_detail_tab_overview(s.detail_tab_overview.into());
    tr.set_detail_tab_install(s.detail_tab_install.into());
    tr.set_detail_tab_changelog(s.detail_tab_changelog.into());
    tr.set_detail_tab_full(s.detail_tab_full.into());
    tr.set_detail_translating(s.detail_translating.into());
    tr.set_detail_original_suffix(s.detail_original_suffix.into());
    tr.set_detail_translate_prefix(s.detail_translate_prefix.into());
    tr.set_readme_loading(s.readme_loading.into());
    tr.set_readme_empty(s.readme_empty.into());
    tr.set_readme_zoom(s.readme_zoom.into());
    tr.set_readme_loading_image(s.readme_loading_image.into());
    tr.set_readme_expand_prefix(s.readme_expand_prefix.into());
    tr.set_readme_expand_suffix(s.readme_expand_suffix.into());

    // Settings
    tr.set_settings_title(s.settings_title.into());
    tr.set_settings_tokens_hint(s.settings_tokens_hint.into());
    tr.set_settings_tab_accounts(s.settings_tab_accounts.into());
    tr.set_settings_tab_install(s.settings_tab_install.into());
    tr.set_settings_tab_translate(s.settings_tab_translate.into());
    tr.set_settings_tab_system(s.settings_tab_system.into());
    tr.set_settings_guest(s.settings_guest.into());
    tr.set_settings_verify(s.settings_verify.into());
    tr.set_settings_apply(s.settings_apply.into());
    tr.set_settings_logout(s.settings_logout.into());
    tr.set_settings_gh_desc(s.settings_gh_desc.into());
    tr.set_settings_gh_cli_btn(s.settings_gh_cli_btn.into());
    tr.set_settings_gh_pat_label(s.settings_gh_pat_label.into());
    tr.set_settings_gh_pat_ph(s.settings_gh_pat_ph.into());
    tr.set_settings_gh_cid_label(s.settings_gh_cid_label.into());
    tr.set_settings_device_code_label(s.settings_device_code_label.into());
    tr.set_settings_open_browser(s.settings_open_browser.into());
    tr.set_settings_gl_title(s.settings_gl_title.into());
    tr.set_settings_gl_desc(s.settings_gl_desc.into());
    tr.set_settings_gl_host_label(s.settings_gl_host_label.into());
    tr.set_settings_gl_pat_label(s.settings_gl_pat_label.into());
    tr.set_settings_gl_cli_btn(s.settings_gl_cli_btn.into());
    tr.set_settings_forge_desc(s.settings_forge_desc.into());
    tr.set_settings_forge_host_label(s.settings_forge_host_label.into());
    tr.set_settings_forge_pat_label(s.settings_forge_pat_label.into());
    tr.set_settings_forge_pat_ph(s.settings_forge_pat_ph.into());
    tr.set_settings_inst_title(s.settings_inst_title.into());
    tr.set_settings_inst_desc(s.settings_inst_desc.into());
    tr.set_settings_inst_desktop_title(s.settings_inst_desktop_title.into());
    tr.set_settings_inst_desktop_desc(s.settings_inst_desktop_desc.into());
    tr.set_settings_inst_symlink_title(s.settings_inst_symlink_title.into());
    tr.set_settings_inst_symlink_desc(s.settings_inst_symlink_desc.into());
    tr.set_settings_inst_hide_title(s.settings_inst_hide_title.into());
    tr.set_settings_inst_hide_desc(s.settings_inst_hide_desc.into());
    tr.set_settings_sync_title(s.settings_sync_title.into());
    tr.set_settings_sync_upd_label(s.settings_sync_upd_label.into());
    tr.set_settings_sync_news_label(s.settings_sync_news_label.into());
    tr.set_settings_sync_off(s.settings_sync_off.into());
    tr.set_settings_sync_15m(s.settings_sync_15m.into());
    tr.set_settings_sync_30m(s.settings_sync_30m.into());
    tr.set_settings_sync_60m(s.settings_sync_60m.into());
    tr.set_settings_sync_6h(s.settings_sync_6h.into());
    tr.set_settings_tr_title(s.settings_tr_title.into());
    tr.set_settings_tr_desc(s.settings_tr_desc.into());
    tr.set_settings_tr_deepl_sub(s.settings_tr_deepl_sub.into());
    tr.set_settings_tr_google_sub(s.settings_tr_google_sub.into());
    tr.set_settings_tr_libre_sub(s.settings_tr_libre_sub.into());
    tr.set_settings_tr_openai_title(s.settings_tr_openai_title.into());
    tr.set_settings_tr_disabled_title(s.settings_tr_disabled_title.into());
    tr.set_settings_tr_disabled_sub(s.settings_tr_disabled_sub.into());
    tr.set_settings_tr_apikey_label(s.settings_tr_apikey_label.into());
    tr.set_settings_tr_apikey_ph(s.settings_tr_apikey_ph.into());
    tr.set_settings_tr_lang_label(s.settings_tr_lang_label.into());
    tr.set_settings_tr_save(s.settings_tr_save.into());
    tr.set_settings_tr_test(s.settings_tr_test.into());
    tr.set_settings_tr_auto_title(s.settings_tr_auto_title.into());
    tr.set_settings_tr_auto_desc(s.settings_tr_auto_desc.into());
    tr.set_settings_tr_code_title(s.settings_tr_code_title.into());
    tr.set_settings_tr_code_desc(s.settings_tr_code_desc.into());
    tr.set_settings_ui_title(s.settings_ui_title.into());
    tr.set_settings_lang_title(s.settings_lang_title.into());
    tr.set_settings_lang_desc(s.settings_lang_desc.into());
    tr.set_settings_lang_auto(s.settings_lang_auto.into());
    tr.set_settings_scroll_title(s.settings_scroll_title.into());
    tr.set_settings_scroll_desc(s.settings_scroll_desc.into());
    tr.set_settings_scroll_reset(s.settings_scroll_reset.into());
    tr.set_settings_cache_title(s.settings_cache_title.into());
    tr.set_settings_cache_used_prefix(s.settings_cache_used_prefix.into());
    tr.set_settings_cache_desc(s.settings_cache_desc.into());
    tr.set_settings_cache_clear(s.settings_cache_clear.into());
}

pub fn total_cache_size_text(db: &StoreDb, images: Option<&ImageCache>, lang: Lang) -> String {
    let db_bytes = db.cache_size_bytes();
    let img_bytes = images.map(ImageCache::disk_size_bytes).unwrap_or(0);
    lang.format_cache_size(
        &format_bytes(db_bytes.saturating_add(img_bytes)),
        &format_bytes(db_bytes),
        &format_bytes(img_bytes),
    )
}

pub fn sync_settings_to_ui(
    win: &MainWindow,
    cfg: &AppConfig,
    db: &StoreDb,
    images: Option<&ImageCache>,
) {
    win.set_set_tr_provider(cfg.translation.provider.as_id().into());
    win.set_set_tr_api_key(cfg.translation.api_key.clone().into());
    win.set_set_tr_target_lang(cfg.translation.target_lang.clone().into());
    win.set_set_tr_endpoint(cfg.translation.endpoint.clone().into());
    win.set_set_tr_model(cfg.translation.model.clone().into());
    win.set_set_tr_folder_id(cfg.translation.folder_id.clone().into());
    win.set_set_tr_auto(cfg.translation.auto_translate);
    win.set_set_tr_protect_code(cfg.translation.protect_code_blocks);

    win.set_set_gh_token(cfg.github_token.clone().into());
    win.set_set_gh_client_id(cfg.github_client_id.clone().into());

    let gl_host = cfg.effective_gitlab_host();
    win.set_gitlab_host(cfg.gitlab_host.clone().into());
    win.set_set_gitlab_token(
        cfg.gitlab_tokens
            .get(&gl_host)
            .cloned()
            .unwrap_or_default()
            .into(),
    );

    let fg_host = cfg.effective_forge_host();
    win.set_forge_host(cfg.forge_host.clone().into());
    win.set_set_forge_token(
        cfg.forge_tokens
            .get(&fg_host)
            .cloned()
            .unwrap_or_default()
            .into(),
    );

    let lang = cfg.effective_lang();
    win.set_set_ui_language(LangPref::parse(&cfg.ui.language).as_config_str().into());
    win.set_touchpad_speed(cfg.ui.touchpad_speed.clamp(40, 300));
    win.set_set_cache_size(total_cache_size_text(db, images, lang).into());

    win.set_set_inst_desktop(cfg.install.create_desktop_entry);
    win.set_set_inst_symlink(cfg.install.symlink_cli_binaries);
    win.set_set_inst_hide_foreign(cfg.install.hide_foreign_linux_pkgs);
    win.set_set_sync_updates_mins(cfg.sync.updates_interval_mins as i32);
    win.set_set_sync_news_mins(cfg.sync.news_interval_mins as i32);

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

pub fn update_accounts_summary_ui(win: &MainWindow, lang: Lang) {
    let gh = win.get_gh_authenticated();
    let gl = win.get_gitlab_authenticated();
    let fg = win.get_forge_authenticated();
    let any = gh || gl || fg;
    win.set_authenticated(any);

    let primary_login = if gh {
        win.get_gh_login().to_string()
    } else if gl {
        win.get_gitlab_login().to_string()
    } else if fg {
        win.get_forge_login().to_string()
    } else {
        lang.ui().profile_guest.to_string()
    };
    let initials: String = primary_login
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    win.set_profile_login(primary_login.into());
    win.set_profile_initials(if !any || initials.is_empty() {
        "GS".into()
    } else {
        initials.into()
    });

    let summary = if any {
        format!(
            "● GH {} · GL {} · CB {}",
            if gh { "✓" } else { "○" },
            if gl { "✓" } else { "○" },
            if fg { "✓" } else { "○" }
        )
    } else {
        lang.ui().profile_guest_summary.to_string()
    };
    win.set_accounts_summary(summary.into());
}

pub fn update_waybar_provider_badge(win: &MainWindow, nav: &str, gh_rate: (u32, u32)) {
    let text = match nav {
        "gitlab" => {
            if win.get_gitlab_authenticated() {
                format!("GL @{}", win.get_gitlab_login())
            } else {
                "GL PUBLIC".to_string()
            }
        }
        "forge" => {
            if win.get_forge_authenticated() {
                format!("FORGE @{}", win.get_forge_login())
            } else {
                "FORGE PUBLIC".to_string()
            }
        }
        "flathub" => "FLATHUB API".to_string(),
        "aur" => "AUR RPC v5".to_string(),
        _ => format!("GH API {}/{}", gh_rate.0, gh_rate.1),
    };
    win.set_rate_limit_text(text.into());
}

pub fn open_external_url(url: &str) {
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

pub fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    for (cmd, args) in [
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
    ] {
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

pub fn sanitize_single_line_paste(raw: &str) -> String {
    raw.trim_matches(|c| matches!(c, '\r' | '\n'))
        .replace(['\r', '\n'], "")
}

pub fn read_from_clipboard() -> String {
    for (cmd, args) in [
        ("wl-paste", &["--no-newline"][..]),
        ("wl-paste", &[][..]),
        ("xclip", &["-o", "-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--output"][..]),
    ] {
        if let Ok(out) = std::process::Command::new(cmd).args(args).output()
            && out.status.success()
        {
            let text = sanitize_single_line_paste(&String::from_utf8_lossy(&out.stdout));
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

#[cfg(test)]
mod clipboard_tests {
    use super::sanitize_single_line_paste;

    #[test]
    fn sanitizes_newlines_from_clipboard_paste() {
        assert_eq!(sanitize_single_line_paste("glpat-abc123\n"), "glpat-abc123");
        assert_eq!(
            sanitize_single_line_paste("\r\ntoken-part1\ntoken-part2\r\n"),
            "token-part1token-part2"
        );
        assert_eq!(
            sanitize_single_line_paste("rust cli tool\n"),
            "rust cli tool"
        );
    }
}
