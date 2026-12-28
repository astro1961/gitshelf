use super::{
    is_macho_executable, is_macos_helper_binary, parse_macos_apple_languages,
    sanitize_single_line_paste, set_executable_mode, set_owner_only_mode, validate_external_url,
};
use crate::asset_ranker::SystemArch;
use anyhow::{Context, Result, bail};
use std::fs::{self, OpenOptions};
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
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(text.as_bytes());
        }
        let _ = child.wait();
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

fn unescape_xml_entities(raw: &str) -> String {
    raw.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Extracts `CFBundleExecutable` from an XML `Info.plist`, rejecting unsafe path components.
pub fn parse_info_plist_executable(xml: &str) -> Option<String> {
    const KEY_TAG: &str = "<key>CFBundleExecutable</key>";
    let mut rest = xml;
    while let Some(pos) = rest.find(KEY_TAG) {
        let after_key = rest[pos + KEY_TAG.len()..].trim_start();
        if let Some(after_open) = after_key.strip_prefix("<string>")
            && let Some(end) = after_open.find("</string>")
        {
            let value = unescape_xml_entities(after_open[..end].trim());
            let valid = !value.is_empty()
                && !matches!(value.as_str(), "." | "..")
                && !value.contains(['/', '\\', '\0']);
            return valid.then_some(value);
        }
        rest = &rest[pos + KEY_TAG.len()..];
    }
    None
}

fn normalize_bundle_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn walk_app_bundles(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if matches!(name.as_str(), ".git" | "node_modules" | "__MACOSX") {
            continue;
        }
        let path = entry.path();
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".app") {
            if !lower.ends_with(".helper.app") {
                out.push(path);
            }
            continue;
        }
        walk_app_bundles(&path, out, depth + 1);
    }
}

/// Locates the primary `.app` bundle inside `dir`, skipping symlinks such as `/Applications`.
pub fn find_app_bundle(dir: &Path, repo_name: &str) -> Option<PathBuf> {
    let mut found = Vec::new();
    walk_app_bundles(dir, &mut found, 0);
    if found.is_empty() {
        return None;
    }
    let with_macos: Vec<PathBuf> = found
        .iter()
        .filter(|p| {
            fs::symlink_metadata(p.join("Contents/MacOS")).is_ok_and(|m| m.file_type().is_dir())
        })
        .cloned()
        .collect();
    let candidates = if with_macos.is_empty() {
        found
    } else {
        with_macos
    };
    let stem = |p: &Path| {
        p.file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    };
    let exact: Vec<&PathBuf> = candidates
        .iter()
        .filter(|p| stem(p).eq_ignore_ascii_case(repo_name))
        .collect();
    if exact.len() == 1 {
        return Some(exact[0].clone());
    }
    let target_key = normalize_bundle_key(repo_name);
    if !target_key.is_empty() {
        let fuzzy: Vec<&PathBuf> = candidates
            .iter()
            .filter(|p| normalize_bundle_key(&stem(p)) == target_key)
            .collect();
        if fuzzy.len() == 1 {
            return Some(fuzzy[0].clone());
        }
    }
    (candidates.len() == 1).then(|| candidates[0].clone())
}

pub fn find_pkg_in_dir(dir: &Path) -> Option<PathBuf> {
    fn walk(cur: &Path, depth: usize) -> Option<PathBuf> {
        if depth > 2 {
            return None;
        }
        let entries = fs::read_dir(cur).ok()?;
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pkg"))
            {
                return Some(path);
            }
            if kind.is_dir()
                && !entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .ends_with(".app")
                && let Some(found) = walk(&path, depth + 1)
            {
                return Some(found);
            }
        }
        None
    }
    walk(dir, 0)
}

pub fn app_bundle_executable(app_bundle: &Path, host_arch: SystemArch) -> Option<PathBuf> {
    let macos_dir = app_bundle.join("Contents/MacOS");
    if let Ok(xml) = fs::read_to_string(app_bundle.join("Contents/Info.plist"))
        && let Some(exec_name) = parse_info_plist_executable(&xml)
    {
        let candidate = macos_dir.join(exec_name);
        if let Ok(meta) = fs::symlink_metadata(&candidate) {
            let contained = if meta.file_type().is_symlink() {
                fs::canonicalize(app_bundle).ok().is_some_and(|root| {
                    fs::canonicalize(&candidate)
                        .ok()
                        .is_some_and(|resolved| resolved.starts_with(&root))
                })
            } else {
                meta.file_type().is_file()
            };
            if contained && is_macho_executable(&candidate, host_arch) {
                return Some(candidate);
            }
        }
    }
    let entries = fs::read_dir(&macos_dir).ok()?;
    let mut bins = Vec::new();
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_file() && !is_macos_helper_binary(&path) && is_macho_executable(&path, host_arch)
        {
            bins.push(path);
        }
    }
    let bundle_stem = app_bundle
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let matching: Vec<&PathBuf> = bins
        .iter()
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(&bundle_stem))
        })
        .collect();
    if matching.len() == 1 {
        return Some(matching[0].clone());
    }
    (bins.len() == 1).then(|| bins[0].clone())
}

pub fn find_macho_executables(dir: &Path, host_arch: SystemArch) -> Vec<PathBuf> {
    fn walk(dir: &Path, host_arch: SystemArch, out: &mut Vec<PathBuf>, depth: usize) {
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
                    Some("node_modules" | "prebuilds" | ".git" | "__MACOSX")
                ) {
                    walk(&path, host_arch, out, depth + 1);
                }
            } else if kind.is_file() {
                let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if [".dylib", ".so", ".a", ".o", ".node"]
                    .iter()
                    .any(|ext| lower.ends_with(ext))
                    || is_macos_helper_binary(&path)
                {
                    continue;
                }
                if is_macho_executable(&path, host_arch) {
                    out.push(path);
                }
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, host_arch, &mut found, 0);
    found
}
