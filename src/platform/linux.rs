use super::{sanitize_single_line_paste, validate_external_url};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn open_external_url(url: &str) {
    let Some(safe_url) = validate_external_url(url) else {
        return;
    };
    let _ = Command::new("xdg-open").arg(safe_url).spawn();
}

pub fn reveal_in_file_manager(_path: &Path) {
    // On Linux, toast notifications + copied CLI commands already direct the user.
}

pub fn copy_to_clipboard(text: &str) {
    for (cmd, args) in [
        ("wl-copy", &[][..]),
        ("xclip", &["-selection", "clipboard"][..]),
    ] {
        if let Ok(mut child) = Command::new(cmd).args(args).stdin(Stdio::piped()).spawn() {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            return;
        }
    }
}

pub fn read_from_clipboard() -> String {
    for (cmd, args) in [
        ("wl-paste", &["--no-newline"][..]),
        ("wl-paste", &[][..]),
        ("xclip", &["-o", "-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--output"][..]),
    ] {
        if let Ok(out) = Command::new(cmd).args(args).output()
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

pub fn detect_os_locale() -> Option<String> {
    // POSIX env vars (GITSHELF_LANG, LC_ALL, LC_MESSAGES, LANG) are read in i18n.rs.
    None
}
