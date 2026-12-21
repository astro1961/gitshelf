pub mod icons;
#[cfg(feature = "screenshots")]
pub mod screenshot;
pub mod state;
pub mod sync;

use crate::{MainWindow, Palette};
use gitshelf::config::{AppConfig, TranslateProviderKind};
use gitshelf::db::StoreDb;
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

    win.set_touchpad_speed(cfg.ui.touchpad_speed.clamp(40, 300));
    win.set_set_cache_size(total_cache_size_text(db, images).into());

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

pub fn update_accounts_summary_ui(win: &MainWindow) {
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
        "Гость".to_string()
    };
    let initials: String = primary_login
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    win.set_profile_login(primary_login.into());
    win.set_profile_initials(
        if !any || initials.is_empty() {
            "GS".into()
        } else {
            initials.into()
        },
    );

    let summary = if any {
        format!(
            "● GH {} · GL {} · CB {}",
            if gh { "✓" } else { "○" },
            if gl { "✓" } else { "○" },
            if fg { "✓" } else { "○" }
        )
    } else {
        "○ Гость · Войти в сервисы".to_string()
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
        assert_eq!(sanitize_single_line_paste("rust cli tool\n"), "rust cli tool");
    }
}
