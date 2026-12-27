use super::{
    parse_macos_apple_languages, sanitize_single_line_paste, set_executable_mode,
    set_owner_only_mode, validate_external_url,
};
use anyhow::{Context, Result, bail};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct DmgMountGuard {
    mount_point: PathBuf,
}

impl DmgMountGuard {
    pub fn mount_point(&self) -> &Path {
        &self.mount_point
    }
}

impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        let _ = Command::new("hdiutil")
            .args(["detach", "-force"])
            .arg(&self.mount_point)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub fn open_external_url(url: &str) {
    let Some(safe_url) = validate_external_url(url) else {
        return;
    };
    let _ = Command::new("open").arg(safe_url).spawn();
}

pub fn reveal_in_file_manager(path: &Path) {
    let _ = Command::new("open").arg("-R").arg(path).spawn();
}

pub fn copy_to_clipboard(text: &str) {
    if let Ok(mut child) = Command::new("pbcopy")
        .env("LANG", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .spawn()
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(text.as_bytes());
    }
}

pub fn read_from_clipboard() -> String {
    if let Ok(out) = Command::new("pbpaste").env("LANG", "en_US.UTF-8").output()
        && out.status.success()
    {
        return sanitize_single_line_paste(&String::from_utf8_lossy(&out.stdout));
    }
    String::new()
}

pub fn detect_os_locale() -> Option<String> {
    let out = Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_macos_apple_languages(&String::from_utf8_lossy(&out.stdout))
}

pub fn launch_app_bundle(app_path: &Path) -> Result<Child> {
    Command::new("open")
        .arg("-a")
        .arg(app_path)
        .spawn()
        .with_context(|| format!("Не удалось запустить приложение {}", app_path.display()))
}

pub fn mount_dmg_readonly(dmg_path: &Path, mount_point: &Path) -> Result<DmgMountGuard> {
    std::fs::create_dir_all(mount_point)?;
    let mut child = Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noverify",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(mount_point)
        .arg(dmg_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("Не удалось запустить hdiutil для {}", dmg_path.display()))?;
    // Auto-accept standard DMG EULA prompts without hanging.
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(b"Y\n");
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "hdiutil не смог смонтировать {}: {}",
            dmg_path.display(),
            stderr.trim()
        );
    }
    Ok(DmgMountGuard {
        mount_point: mount_point.to_path_buf(),
    })
}

pub fn copy_app_bundle_ditto(src_app: &Path, dst_app: &Path) -> Result<()> {
    let status = Command::new("/usr/bin/ditto")
        .arg(src_app)
        .arg(dst_app)
        .status()
        .with_context(|| {
            format!(
                "Не удалось скопировать {} в {}",
                src_app.display(),
                dst_app.display()
            )
        })?;
    if !status.success() {
        bail!(
            "ditto завершился с ошибкой при копировании {} -> {}",
            src_app.display(),
            dst_app.display()
        );
    }
    Ok(())
}

pub fn launch_in_macos_terminal_app(exec_path: &Path, hold: bool) -> Result<Child> {
    static SCRIPT_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SCRIPT_SEQ.fetch_add(1, Ordering::Relaxed);
    let script_path =
        std::env::temp_dir().join(format!("gitshelf-run-{}-{seq}.command", std::process::id()));
    let escaped = exec_path.to_string_lossy().replace('\'', "'\\''");
    let mut script = format!("#!/bin/bash\ntrap 'rm -f -- \"$0\"' EXIT\n'{escaped}'\n");
    if hold {
        script.push_str("printf '\\n'\nread -n 1 -s -r -p 'Press any key to close...'\n");
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    set_owner_only_mode(&mut opts);
    let mut f = opts.open(&script_path)?;
    f.write_all(script.as_bytes())?;
    drop(f);
    set_executable_mode(&script_path, 0o700)?;
    Command::new("open")
        .args(["-a", "Terminal"])
        .arg(&script_path)
        .spawn()
        .with_context(|| format!("Не удалось открыть {} в Terminal.app", exec_path.display()))
}
