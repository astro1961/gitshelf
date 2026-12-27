use super::{sanitize_single_line_paste, validate_external_url};
use anyhow::{Result, bail};
use std::io::Write;
use std::path::Path;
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

pub fn reveal_in_file_manager(path: &Path) {
    let _ = Command::new("explorer.exe")
        .arg(format!("/select,{}", path.display()))
        .spawn();
}

pub fn copy_to_clipboard(text: &str) {
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-STA",
        "-Command",
        "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; $t = [Console]::In.ReadToEnd(); Set-Clipboard -Value $t",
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
