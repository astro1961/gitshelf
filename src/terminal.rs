use anyhow::{Context, Result};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

#[cfg(unix)]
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

#[cfg(windows)]
pub(crate) fn executable(name: &str) -> Option<PathBuf> {
    let candidate = PathBuf::from(name);
    let has_ext = candidate.extension().is_some();
    let exts: Vec<String> = if has_ext {
        vec![String::new()]
    } else {
        let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string());
        raw.split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    };
    if candidate.is_absolute() {
        for ext in &exts {
            let p = if ext.is_empty() {
                candidate.clone()
            } else {
                PathBuf::from(format!("{}{ext}", candidate.display()))
            };
            if is_executable_file(&p) {
                return Some(p);
            }
        }
        return None;
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        for ext in &exts {
            let p = dir.join(format!("{name}{ext}"));
            if is_executable_file(&p) {
                return Some(p);
            }
        }
    }
    None
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
        && path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(windows)]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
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
    #[cfg(target_os = "macos")]
    {
        if let Some(found) = ["ghostty", "kitty", "alacritty", "wezterm"]
            .into_iter()
            .find_map(executable)
        {
            return Ok(found);
        }
        return Ok(PathBuf::from("Terminal.app"));
    }
    #[cfg(target_os = "windows")]
    {
        return ["wt.exe", "pwsh.exe", "powershell.exe", "cmd.exe"]
            .into_iter()
            .find_map(executable)
            .context(
                "Не найден поддерживаемый терминал (wt.exe, pwsh.exe, powershell.exe, cmd.exe)",
            );
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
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
}

pub(crate) fn command(terminal: PathBuf, hold: bool) -> Result<Command> {
    let mut cmd = Command::new(&terminal);
    let name = terminal
        .file_name()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    match name.as_deref() {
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
        Some("kitty") | Some("foot") => {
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
        Some("wt.exe") => {
            cmd.args(["cmd", if hold { "/K" } else { "/C" }]);
        }
        Some("pwsh.exe") | Some("powershell.exe") => {
            if hold {
                cmd.arg("-NoExit");
            }
            cmd.args(["-Command", "&"]);
        }
        Some("cmd.exe") => {
            cmd.args([if hold { "/K" } else { "/C" }]);
        }
        _ => {
            cmd.arg("-e");
        }
    }
    Ok(cmd)
}

pub fn spawn_in_terminal(exec_path: &Path, hold: bool) -> Result<Child> {
    #[cfg(target_os = "macos")]
    {
        let term = find()?;
        if term == Path::new("Terminal.app") {
            return crate::platform::macos::launch_in_macos_terminal_app(exec_path, hold);
        }
        let mut cmd = command(term, hold)?;
        cmd.arg(exec_path);
        return cmd
            .spawn()
            .with_context(|| format!("Не удалось запустить {} в терминале", exec_path.display()));
    }
    #[cfg(target_os = "windows")]
    {
        let term = find()?;
        let lower = term
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mut cmd = Command::new(&term);
        match lower.as_str() {
            "wt.exe" => {
                if let Some(parent) = exec_path.parent() {
                    cmd.arg("-d").arg(parent);
                }
                cmd.args(["cmd", if hold { "/K" } else { "/C" }])
                    .arg(exec_path);
            }
            "pwsh.exe" | "powershell.exe" => {
                if hold {
                    cmd.arg("-NoExit");
                }
                cmd.args(["-Command", "& $env:GITSHELF_RUN_TARGET"])
                    .env("GITSHELF_RUN_TARGET", exec_path);
            }
            _ => {
                cmd.args(["/C", "start", "", "cmd", if hold { "/K" } else { "/C" }])
                    .arg(exec_path);
            }
        }
        return cmd
            .spawn()
            .with_context(|| format!("Не удалось запустить {} в терминале", exec_path.display()));
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let mut cmd = command(find()?, hold)?;
        cmd.arg(exec_path);
        cmd.spawn()
            .with_context(|| format!("Не удалось запустить {} в терминале", exec_path.display()))
    }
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
