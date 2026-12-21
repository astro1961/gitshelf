pub mod icons;
#[cfg(feature = "screenshots")]
pub mod screenshot;
pub mod state;

use crate::{MainWindow, Palette};
use gitshelf::config::{AppConfig, TranslateProviderKind};
use gitshelf::db::StoreDb;
use gitshelf::image_cache::ImageCache;
use gitshelf::models::format_bytes;
use gitshelf::theme::OmarchyTheme;
use slint::ComponentHandle;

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

pub fn total_cache_size_text(db: &StoreDb, images: Option<&ImageCache>) -> String {
    let db_bytes = db.cache_size_bytes();
    let img_bytes = images.map(ImageCache::disk_size_bytes).unwrap_or(0);
    format!(
        "{} (БД {} + картинки {})",
        format_bytes(db_bytes.saturating_add(img_bytes)),
        format_bytes(db_bytes),
        format_bytes(img_bytes)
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
    win.set_set_tr_auto(cfg.translation.auto_translate);
    win.set_set_tr_protect_code(cfg.translation.protect_code_blocks);

    win.set_set_gh_token(cfg.github_token.clone().into());
    win.set_touchpad_speed(cfg.ui.touchpad_speed.clamp(40, 300));
    win.set_forge_host(cfg.forge_host.clone().into());
    win.set_set_gh_client_id(cfg.github_client_id.clone().into());
    win.set_set_cache_size(total_cache_size_text(db, images).into());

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

pub fn open_external_url(url: &str) {
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

pub fn copy_to_clipboard(text: &str) {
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
