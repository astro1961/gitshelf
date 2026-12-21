use anyhow::{Context, Result};
use std::{os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

pub(crate) fn executable(name: &str) -> Option<PathBuf> {
    let candidate = PathBuf::from(name);
    if candidate.is_absolute() {
        return is_executable_file(&candidate).then_some(candidate);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| is_executable_file(path))
}

fn is_executable_file(path: &std::path::Path) -> bool {
    path.is_file()
        && path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

pub(crate) fn find() -> Result<PathBuf> {
    if let Ok(env_term) = std::env::var("TERMINAL") {
        let trimmed = env_term.trim();
        if !trimmed.is_empty()
            && let Some(path) = executable(trimmed)
        {
            return Ok(path);
        }
    }
    [
        "xdg-terminal-exec",
        "ghostty",
        "kitty",
        "alacritty",
        "foot",
        "wezterm",
        "konsole",
        "gnome-terminal",
        "xfce4-terminal",
    ]
    .into_iter()
    .find_map(executable)
    .context("Не найден поддерживаемый терминал (xdg-terminal-exec, ghostty, kitty, alacritty, foot, wezterm, konsole)")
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
        Some("ghostty") => {
            if hold {
                cmd.arg("--wait-after-command=true");
            }
            cmd.arg("-e");
        }
        Some("alacritty") => {
            if hold {
                cmd.arg("--hold");
            }
            cmd.arg("-e");
        }
        Some("kitty") => {
            if hold {
                cmd.arg("--hold");
            }
        }
        Some("foot") => {
            if hold {
                cmd.arg("--hold");
            }
        }
        Some("wezterm") => {
            cmd.args(["start", "--"]);
        }
        Some("konsole") => {
            if hold {
                cmd.arg("--hold");
            }
            cmd.arg("-e");
        }
        Some("gnome-terminal") => {
            cmd.arg("--");
        }
        Some("xfce4-terminal") => {
            if hold {
                cmd.arg("--hold");
            }
            cmd.arg("-x");
        }
        _ => {
            cmd.arg("-e");
        }
    }
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_command_args_for_modern_linux_terminals() {
        let ghostty = command(PathBuf::from("ghostty"), true).unwrap();
        assert_eq!(
            ghostty.get_args().collect::<Vec<_>>(),
            ["--wait-after-command=true", "-e"]
        );

        let foot = command(PathBuf::from("foot"), true).unwrap();
        assert_eq!(foot.get_args().collect::<Vec<_>>(), ["--hold"]);

        let wezterm = command(PathBuf::from("wezterm"), false).unwrap();
        assert_eq!(wezterm.get_args().collect::<Vec<_>>(), ["start", "--"]);
    }
}
