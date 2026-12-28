use super::{
    PeSubsystem, inspect_pe_executable, is_gitshelf_cmd_shim, is_windows_helper_binary,
    sanitize_single_line_paste, validate_external_url,
};
use crate::asset_ranker::SystemArch;
use anyhow::{Result, anyhow, bail};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(target_os = "windows")]
pub(crate) fn configure_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn configure_no_window(_cmd: &mut Command) {}

pub fn open_external_url(url: &str) {
    let Some(safe_url) = validate_external_url(url) else {
        return;
    };
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "Start-Process -FilePath $env:GITSHELF_OPEN_TARGET",
    ])
    .env("GITSHELF_OPEN_TARGET", safe_url);
    configure_no_window(&mut cmd);
    let _ = cmd.spawn();
}

pub fn format_windows_explorer_select_arg(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let stripped = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        local.to_string()
    } else {
        raw
    };
    let normalized = stripped.replace('"', "");
    format!("/select,\"{normalized}\"")
}

pub fn reveal_in_file_manager(path: &Path) {
    let arg = format_windows_explorer_select_arg(path);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("explorer.exe").raw_arg(&arg).spawn();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = arg;
    }
}

pub fn copy_to_clipboard(text: &str) {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-STA",
        "-Command",
        "[Console]::InputEncoding = [Text.UTF8Encoding]::new($false); $t = [Console]::In.ReadToEnd(); if ($t.Length -gt 0) { Set-Clipboard -Value $t } else { Set-Clipboard -Value $null }",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    configure_no_window(&mut cmd);
    if let Ok(mut child) = cmd.spawn()
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(text.as_bytes());
    }
}

pub fn read_from_clipboard() -> String {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-STA",
        "-Command",
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; Get-Clipboard -Raw",
    ]);
    configure_no_window(&mut cmd);
    if let Ok(out) = cmd.output()
        && out.status.success()
    {
        return sanitize_single_line_paste(&String::from_utf8_lossy(&out.stdout));
    }
    String::new()
}

pub fn detect_os_locale() -> Option<String> {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "(Get-UICulture).Name",
    ]);
    configure_no_window(&mut cmd);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!val.is_empty()).then_some(val)
}

pub fn create_start_menu_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    description: &str,
) -> Result<()> {
    if let Some(parent) = lnk_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        "$ErrorActionPreference = 'Stop'; \
         $ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut($env:GITSHELF_LNK_PATH); \
         $s.TargetPath = $env:GITSHELF_LNK_TARGET; \
         $s.WorkingDirectory = Split-Path -Parent $env:GITSHELF_LNK_TARGET; \
         $s.Description = $env:GITSHELF_LNK_DESC; \
         $s.Save()",
    ])
    .env("GITSHELF_LNK_PATH", lnk_path)
    .env("GITSHELF_LNK_TARGET", target_exe)
    .env("GITSHELF_LNK_DESC", description);
    configure_no_window(&mut cmd);
    let status = cmd.status()?;
    if !status.success() || !lnk_path.is_file() {
        bail!(
            "Не удалось создать ярлык Start Menu: {}",
            lnk_path.display()
        );
    }
    Ok(())
}

pub fn find_pe_executables(dir: &Path, host_arch: SystemArch) -> Vec<(PathBuf, PeSubsystem)> {
    fn walk(
        dir: &Path,
        host_arch: SystemArch,
        out: &mut Vec<(PathBuf, PeSubsystem)>,
        depth: usize,
    ) {
        if depth > 6 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if !matches!(
                    entry.file_name().to_str(),
                    Some("node_modules" | "prebuilds" | ".git")
                ) {
                    walk(&path, host_arch, out, depth + 1);
                }
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                && !is_windows_helper_binary(&path)
                && let Some(sub @ (PeSubsystem::Gui | PeSubsystem::Console)) =
                    inspect_pe_executable(&path, host_arch)
            {
                out.push((path, sub));
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, host_arch, &mut found, 0);
    found
}

/// Ensures `shim_path` is either absent or an existing GitShelf-owned `.cmd` shim.
pub fn ensure_safe_windows_shim_slot(
    shim_path: &Path,
    _old_files: &[String],
) -> Result<Option<String>> {
    match fs::symlink_metadata(shim_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(meta) => {
            if !meta.file_type().is_file() {
                return Err(anyhow!(
                    "Конфликт в {}: '{}' уже существует и не принадлежит GitShelf",
                    shim_path
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    shim_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                ));
            }
            let content = fs::read_to_string(shim_path).map_err(|_| {
                anyhow!(
                    "Конфликт: '{}' уже существует и не принадлежит GitShelf",
                    shim_path.display()
                )
            })?;
            if is_gitshelf_cmd_shim(&content) {
                Ok(Some(content))
            } else {
                Err(anyhow!(
                    "Конфликт: '{}' уже существует и не принадлежит GitShelf (отсутствует маркер {})",
                    shim_path.display(),
                    super::WINDOWS_SHIM_MARKER
                ))
            }
        }
    }
}

pub fn is_locked_file_error(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied || matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

pub fn format_windows_io_error(context_msg: &str, err: io::Error) -> anyhow::Error {
    if is_locked_file_error(&err) {
        anyhow!(
            "Файл приложения занят другим процессом — закройте приложение и повторите попытку ({context_msg}: {err})"
        )
    } else {
        anyhow!("{context_msg}: {err}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explorer_select_arg_quotes_spaces_and_normalizes_paths() {
        assert_eq!(
            format_windows_explorer_select_arg(Path::new(
                r"C:\Users\John Doe\Downloads\app (1).msi"
            )),
            r#"/select,"C:\Users\John Doe\Downloads\app (1).msi""#
        );
        assert_eq!(
            format_windows_explorer_select_arg(Path::new(
                r"\\?\C:/Users/John Doe/Downloads/app.exe"
            )),
            r#"/select,"C:\Users\John Doe\Downloads\app.exe""#
        );
        assert_eq!(
            format_windows_explorer_select_arg(Path::new(r"\\?\UNC\server\share\My App\setup.msi")),
            r#"/select,"\\server\share\My App\setup.msi""#
        );
        assert_eq!(
            format_windows_explorer_select_arg(Path::new(r#"C:\Users\Jane\bad"name.zip"#)),
            r#"/select,"C:\Users\Jane\badname.zip""#
        );
    }
}
