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
    for dir in std::env::split_paths(&std::env::var_os("PATH")?).filter(|dir| dir.is_absolute()) {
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
    // Also accept WindowsApps reparse-point App Execution Aliases such as wt.exe.
    path.is_file() || std::fs::symlink_metadata(path).is_ok_and(|m| !m.is_dir())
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
        Ok(["ghostty", "kitty", "alacritty", "wezterm"]
            .into_iter()
            .find_map(executable)
            .unwrap_or_else(|| PathBuf::from("Terminal.app")))
    }
    #[cfg(target_os = "windows")]
    {
        ["wt.exe", "pwsh.exe", "powershell.exe", "cmd.exe"]
            .into_iter()
            .find_map(executable)
            .context(
                "Не найден поддерживаемый терминал (wt.exe, pwsh.exe, powershell.exe, cmd.exe)",
            )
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
        Some("wt.exe" | "pwsh.exe" | "powershell.exe" | "cmd.exe") => {
            anyhow::bail!("Терминалы Windows должны запускаться через terminal::spawn_in_terminal");
        }
        _ => {
            cmd.arg("-e");
        }
    }
    Ok(cmd)
}

/// Encodes a PowerShell invocation `& '<path>'` as UTF-16LE Base64 for `-EncodedCommand`.
///
/// Using `-EncodedCommand` avoids both `cmd`/PowerShell quoting hazards and environment-variable
/// loss when `wt.exe` delegates execution over IPC to an existing Windows Terminal server.
pub fn powershell_encoded_run_command(exec_path: &Path) -> String {
    let escaped = exec_path.to_string_lossy().replace('\'', "''");
    let script = format!("& '{escaped}'");
    let mut utf16le = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    base64_encode(&utf16le)
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn spawn_in_terminal(exec_path: &Path, hold: bool) -> Result<Child> {
    #[cfg(target_os = "macos")]
    {
        let term = find()?;
        if term == Path::new("Terminal.app") {
            crate::platform::macos::launch_in_macos_terminal_app(exec_path, hold)
        } else {
            let mut cmd = command(term, hold)?;
            cmd.arg(exec_path);
            cmd.spawn().with_context(|| {
                format!("Не удалось запустить {} в терминале", exec_path.display())
            })
        }
    }
    #[cfg(target_os = "windows")]
    {
        let term = find()?;
        let lower = term
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mut cmd = if lower == "wt.exe" {
            let mut c = Command::new(&term);
            if let Some(parent) = exec_path.parent() {
                c.arg("-d").arg(parent);
            }
            let shell = executable("pwsh.exe")
                .or_else(|| executable("powershell.exe"))
                .unwrap_or_else(|| PathBuf::from("powershell.exe"));
            c.arg("--");
            c.arg(shell);
            c
        } else if matches!(lower.as_str(), "pwsh.exe" | "powershell.exe") {
            Command::new(&term)
        } else {
            Command::new(
                executable("pwsh.exe")
                    .or_else(|| executable("powershell.exe"))
                    .unwrap_or_else(|| PathBuf::from("powershell.exe")),
            )
        };
        if lower != "wt.exe"
            && let Some(parent) = exec_path.parent()
        {
            cmd.current_dir(parent);
        }
        cmd.arg("-NoProfile");
        if hold {
            cmd.arg("-NoExit");
        }
        cmd.args([
            "-EncodedCommand",
            &powershell_encoded_run_command(exec_path),
        ]);
        cmd.spawn()
            .with_context(|| format!("Не удалось запустить {} в терминале", exec_path.display()))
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

    #[test]
    fn refuses_unsafe_windows_command_args_helper() {
        for term in ["wt.exe", "pwsh.exe", "powershell.exe", "cmd.exe"] {
            assert!(command(PathBuf::from(term), true).is_err());
        }
    }

    #[test]
    fn encodes_powershell_command_as_utf16le_base64() {
        fn decode_base64(input: &str) -> Vec<u8> {
            fn val(b: u8) -> u32 {
                match b {
                    b'A'..=b'Z' => u32::from(b - b'A'),
                    b'a'..=b'z' => u32::from(b - b'a' + 26),
                    b'0'..=b'9' => u32::from(b - b'0' + 52),
                    b'+' => 62,
                    b'/' => 63,
                    _ => panic!("unexpected base64 byte: {b}"),
                }
            }
            let bytes = input.as_bytes();
            assert_eq!(bytes.len() % 4, 0);
            let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
            for chunk in bytes.as_chunks::<4>().0 {
                let n = (val(chunk[0]) << 18)
                    | (val(chunk[1]) << 12)
                    | (if chunk[2] == b'=' { 0 } else { val(chunk[2]) } << 6)
                    | (if chunk[3] == b'=' { 0 } else { val(chunk[3]) });
                out.push((n >> 16) as u8);
                if chunk[2] != b'=' {
                    out.push((n >> 8) as u8);
                }
                if chunk[3] != b'=' {
                    out.push(n as u8);
                }
            }
            out
        }

        let tricky = Path::new(r"C:\My Apps\O'Brien; $env:PATH\tool-привет.exe");
        let encoded = powershell_encoded_run_command(tricky);
        assert!(
            encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
        );
        let raw = decode_base64(&encoded);
        assert_eq!(raw.len() % 2, 0);
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        let decoded = String::from_utf16(&units).unwrap();
        assert_eq!(
            decoded,
            r"& 'C:\My Apps\O''Brien; $env:PATH\tool-привет.exe'"
        );
    }
}
