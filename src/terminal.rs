use anyhow::{Context, Result};
use std::{os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

pub(crate) fn executable(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| {
            path.is_file()
                && path
                    .metadata()
                    .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        })
}

pub(crate) fn find() -> Result<PathBuf> {
    ["xdg-terminal-exec", "alacritty", "kitty"]
        .into_iter()
        .find_map(executable)
        .context("Нужен xdg-terminal-exec, Alacritty или Kitty")
}
pub(crate) fn command(terminal: PathBuf, hold: bool) -> Result<Command> {
    let mut cmd = Command::new(&terminal);
    match terminal.file_name().and_then(|s| s.to_str()) {
        Some("xdg-terminal-exec") => {
            if hold {
                cmd.arg("--hold");
            }
            cmd.arg("--");
        }
        Some("alacritty") => {
            if hold {
                cmd.arg("--hold");
            }
            cmd.arg("-e");
        }
        Some("kitty") if hold => {
            cmd.arg("--hold");
        }
        Some("kitty") => {}
        _ => anyhow::bail!("Неизвестный терминал"),
    }
    Ok(cmd)
}
