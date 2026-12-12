use crate::config::InstallConfig;
use crate::db::StoreDb;
use crate::models::{AppSummary, AssetKind, InstalledApp, RankedAsset};
use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use reqwest::Client;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct InstallPaths {
    pub apps_root: PathBuf,
    pub bin_dir: PathBuf,
    pub applications_dir: PathBuf,
    pub icons_dir: PathBuf,
}

impl InstallPaths {
    pub fn default_user() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        let data = dirs::data_local_dir().unwrap_or_else(|| home.join(".local/share"));
        Self {
            apps_root: data.join("omastore").join("apps"),
            bin_dir: home.join(".local/bin"),
            applications_dir: data.join("applications"),
            icons_dir: data.join("omastore").join("icons"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallProgress {
    pub downloaded: u64,
    pub total: u64,
    pub stage: String,
}

#[derive(Clone)]
pub struct AppInstaller {
    http: Client,
    db: StoreDb,
    paths: InstallPaths,
}

impl AppInstaller {
    pub fn new(db: StoreDb, paths: InstallPaths) -> Result<Self> {
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(300))
            .build()?;
        Ok(Self { http, db, paths })
    }

    pub async fn install_asset<F>(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        cfg: &InstallConfig,
        cancel: CancellationToken,
        on_progress: F,
    ) -> Result<InstalledApp>
    where
        F: Fn(InstallProgress) + Send + Sync + 'static,
    {
        fs::create_dir_all(&self.paths.apps_root)?;
        fs::create_dir_all(&self.paths.bin_dir)?;
        fs::create_dir_all(&self.paths.applications_dir)?;
        fs::create_dir_all(&self.paths.icons_dir)?;

        let slug = sanitize_slug(&format!("{}__{}", app.owner, app.repo));
        let app_dir = self.paths.apps_root.join(&slug);
        fs::create_dir_all(&app_dir)?;

        let download_path = app_dir.join(format!("{}.part", sanitize_filename(&ranked.asset.name)));
        let final_download = app_dir.join(sanitize_filename(&ranked.asset.name));

        on_progress(InstallProgress {
            downloaded: 0,
            total: ranked.asset.size,
            stage: "Скачивание…".into(),
        });

        self.download_file(
            &ranked.asset.browser_download_url,
            &download_path,
            ranked.asset.size,
            cancel.clone(),
            &on_progress,
        )
        .await?;

        if cancel.is_cancelled() {
            let _ = fs::remove_file(&download_path);
            return Err(anyhow!("Установка отменена пользователем"));
        }

        fs::rename(&download_path, &final_download)?;

        on_progress(InstallProgress {
            downloaded: ranked.asset.size,
            total: ranked.asset.size,
            stage: "Установка…".into(),
        });

        // Clean up previous version files if updating
        if let Ok(Some(old)) = self.db.get_installed(&app.full_name()) {
            for f in &old.files {
                let p = Path::new(f);
                if p != final_download {
                    remove_path_best_effort(p);
                }
            }
        }

        let installed = self.install_downloaded_file(
            app,
            version,
            ranked,
            &final_download,
            &app_dir,
            cfg,
        )?;

        self.db.upsert_installed(&installed)?;
        refresh_desktop_db(&self.paths.applications_dir);

        Ok(installed)
    }

    async fn download_file<F>(
        &self,
        url: &str,
        dest: &Path,
        expected_size: u64,
        cancel: CancellationToken,
        on_progress: &F,
    ) -> Result<()>
    where
        F: Fn(InstallProgress),
    {
        let resp = self
            .http
            .get(url)
            .header("User-Agent", "omastore/0.1.0")
            .send()
            .await
            .context("ошибка загрузки файла релиза")?;
        if !resp.status().is_success() {
            return Err(anyhow!("Сервер вернул HTTP {} при скачивании", resp.status()));
        }
        let total = resp.content_length().unwrap_or(expected_size);
        let mut file = tokio::fs::File::create(dest).await?;
        let mut stream = resp.bytes_stream();
        let mut downloaded = 0u64;
        let mut last_reported = 0u64;

        while let Some(chunk) = stream.next().await {
            if cancel.is_cancelled() {
                drop(file);
                let _ = tokio::fs::remove_file(dest).await;
                return Err(anyhow!("Загрузка отменена"));
            }
            let bytes = chunk?;
            file.write_all(&bytes).await?;
            downloaded += bytes.len() as u64;
            if downloaded.saturating_sub(last_reported) >= 65_536 || downloaded == total {
                last_reported = downloaded;
                on_progress(InstallProgress {
                    downloaded,
                    total,
                    stage: "Скачивание…".into(),
                });
            }
        }
        file.flush().await?;
        Ok(())
    }

    /// Synchronous installation stage separated for deterministic unit testing without HTTP.
    pub fn install_downloaded_file(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
    ) -> Result<InstalledApp> {
        let mut tracked_files: Vec<String> = Vec::new();
        let exec_path;
        let mut desktop_path = String::new();
        let slug = sanitize_slug(&format!("{}-{}", app.owner, app.repo));

        match ranked.kind {
            AssetKind::AppImage => {
                fs::set_permissions(downloaded_file, fs::Permissions::from_mode(0o755))?;
                exec_path = downloaded_file.to_string_lossy().to_string();
                tracked_files.push(exec_path.clone());

                if cfg.create_desktop_entry {
                    let desk = self
                        .paths
                        .applications_dir
                        .join(format!("omastore-{slug}.desktop"));
                    let content = build_desktop_entry(
                        &app.name,
                        &app.description,
                        &exec_path,
                        "omastore",
                        &app.category,
                    );
                    write_file_atomic(&desk, content.as_bytes())?;
                    desktop_path = desk.to_string_lossy().to_string();
                    tracked_files.push(desktop_path.clone());
                }
            }
            AssetKind::Archive => {
                let unpack_dir = app_dir.join(format!("unpacked-{}", sanitize_slug(version)));
                if unpack_dir.exists() {
                    let _ = fs::remove_dir_all(&unpack_dir);
                }
                fs::create_dir_all(&unpack_dir)?;
                extract_archive_safe(downloaded_file, &unpack_dir)?;
                let _ = fs::remove_file(downloaded_file);
                tracked_files.push(unpack_dir.to_string_lossy().to_string());

                let bins = find_elf_executables(&unpack_dir);
                if let Some(primary) = select_primary_binary(&bins, &app.repo) {
                    let _ = fs::set_permissions(&primary, fs::Permissions::from_mode(0o755));
                    exec_path = primary.to_string_lossy().to_string();

                    if cfg.symlink_cli_binaries {
                        let bin_name = primary
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| app.repo.clone());
                        let link_path = self.paths.bin_dir.join(sanitize_filename(&bin_name));
                        if link_path.exists() || link_path.is_symlink() {
                            let _ = fs::remove_file(&link_path);
                        }
                        symlink(&primary, &link_path)?;
                        tracked_files.push(link_path.to_string_lossy().to_string());
                    }

                    // If archive ships a .desktop file, register it for GUI launcher
                    if cfg.create_desktop_entry && has_desktop_in_dir(&unpack_dir) {
                        let desk = self
                            .paths
                            .applications_dir
                            .join(format!("omastore-{slug}.desktop"));
                        let content = build_desktop_entry(
                            &app.name,
                            &app.description,
                            &exec_path,
                            "omastore",
                            &app.category,
                        );
                        write_file_atomic(&desk, content.as_bytes())?;
                        desktop_path = desk.to_string_lossy().to_string();
                        tracked_files.push(desktop_path.clone());
                    }
                } else {
                    return Err(anyhow!(
                        "В архиве {} не найден исполняемый Linux-бинарник",
                        ranked.asset.name
                    ));
                }
            }
            AssetKind::Binary => {
                fs::set_permissions(downloaded_file, fs::Permissions::from_mode(0o755))?;
                exec_path = downloaded_file.to_string_lossy().to_string();
                tracked_files.push(exec_path.clone());

                if cfg.symlink_cli_binaries {
                    let clean_name = clean_binary_name(&app.repo);
                    let link_path = self.paths.bin_dir.join(clean_name);
                    if link_path.exists() || link_path.is_symlink() {
                        let _ = fs::remove_file(&link_path);
                    }
                    symlink(downloaded_file, &link_path)?;
                    tracked_files.push(link_path.to_string_lossy().to_string());
                }
            }
            AssetKind::ArchPackage => {
                exec_path = downloaded_file.to_string_lossy().to_string();
                tracked_files.push(exec_path.clone());
                // Launch terminal helper for interactive `sudo pacman -U`
                let _ = launch_arch_pkg_terminal(downloaded_file);
            }
            AssetKind::Flatpak => {
                exec_path = downloaded_file.to_string_lossy().to_string();
                tracked_files.push(exec_path.clone());
                let status = std::process::Command::new("flatpak")
                    .args(["install", "--user", "-y", &exec_path])
                    .status();
                if let Ok(st) = status
                    && !st.success()
                {
                    return Err(anyhow!("flatpak install завершился с ошибкой"));
                }
            }
            _ => {
                return Err(anyhow!(
                    "Формат '{}' не поддерживается для автоматической установки на Arch/Omarchy",
                    ranked.asset.name
                ));
            }
        }

        Ok(InstalledApp {
            full_name: app.full_name(),
            name: app.name.clone(),
            version: version.to_string(),
            asset_id: ranked.asset.id,
            asset_name: ranked.asset.name.clone(),
            install_kind: ranked.kind.label().to_string(),
            exec_path,
            desktop_path,
            files: tracked_files,
            installed_at: chrono::Utc::now().to_rfc3339(),
            latest_available: version.to_string(),
        })
    }

    pub fn uninstall(&self, full_name: &str) -> Result<()> {
        let Some(app) = self.db.get_installed(full_name)? else {
            return Ok(());
        };
        for f in &app.files {
            remove_path_best_effort(Path::new(f));
        }
        // Clean parent directory if empty
        if let Some((owner, repo)) = full_name.split_once('/') {
            let slug = sanitize_slug(&format!("{owner}__{repo}"));
            let dir = self.paths.apps_root.join(slug);
            if dir.exists() {
                let _ = fs::remove_dir_all(&dir);
            }
        }
        self.db.remove_installed(full_name)?;
        refresh_desktop_db(&self.paths.applications_dir);
        Ok(())
    }

    pub fn launch_installed(&self, full_name: &str) -> Result<()> {
        let app = self
            .db
            .get_installed(full_name)?
            .ok_or_else(|| anyhow!("Приложение не установлено"))?;
        if app.exec_path.is_empty() || !Path::new(&app.exec_path).exists() {
            return Err(anyhow!("Исполняемый файл не найден: {}", app.exec_path));
        }
        std::process::Command::new(&app.exec_path)
            .spawn()
            .with_context(|| format!("не удалось запустить {}", app.exec_path))?;
        Ok(())
    }
}

pub fn extract_archive_safe(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    let lower = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    if lower.ends_with(".zip") {
        let file = File::open(archive_path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let rel = sanitize_rel_path(Path::new(entry.name()))?;
            let out_path = dest_dir.join(rel);
            if entry.is_dir() {
                fs::create_dir_all(&out_path)?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_file = File::create(&out_path)?;
                io::copy(&mut entry, &mut out_file)?;
                if let Some(mode) = entry.unix_mode() {
                    let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
                }
            }
        }
        return Ok(());
    }

    let file = File::open(archive_path)?;
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let dec = flate2::read::GzDecoder::new(file);
        unpack_tar_safe(tar::Archive::new(dec), dest_dir)
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        let dec = xz2::read::XzDecoder::new(file);
        unpack_tar_safe(tar::Archive::new(dec), dest_dir)
    } else if lower.ends_with(".tar.zst") {
        let dec = zstd::stream::read::Decoder::new(file)?;
        unpack_tar_safe(tar::Archive::new(dec), dest_dir)
    } else {
        Err(anyhow!("Неподдерживаемый формат архива: {lower}"))
    }
}

fn unpack_tar_safe<R: Read>(mut archive: tar::Archive<R>, dest_dir: &Path) -> Result<()> {
    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let path = entry.path()?.into_owned();
        let rel = sanitize_rel_path(&path)?;
        let out_path = dest_dir.join(rel);

        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&out_path)?;
        } else if entry.header().entry_type().is_file() {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)?;
            io::copy(&mut entry, &mut out_file)?;
            if let Ok(mode) = entry.header().mode() {
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(mode));
            }
        }
    }
    Ok(())
}

/// Rejects absolute paths and `..` parent traversal (Zip-Slip protection).
pub fn sanitize_rel_path(path: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(p) => clean.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(anyhow!(
                    "Обнаружен небезопасный путь в архиве (Zip-Slip): {}",
                    path.display()
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(anyhow!("Пустой путь в архиве"));
    }
    Ok(clean)
}

pub fn find_elf_executables(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk_dir_elf(dir, &mut found, 0);
    found
}

fn walk_dir_elf(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_dir_elf(&path, out, depth + 1);
        } else if path.is_file() && is_elf_executable(&path) {
            out.push(path);
        }
    }
}

fn is_elf_executable(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if name.contains(".so.") || name.ends_with(".so") || name.ends_with(".a") || name.ends_with(".o") {
        return false;
    }
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_ok() && magic == [0x7f, b'E', b'L', b'F'] {
        return true;
    }
    // Also detect executable shell scripts (`#!/`)
    if magic[0] == b'#'
        && magic[1] == b'!'
        && let Ok(meta) = fs::metadata(path)
    {
        return meta.permissions().mode() & 0o111 != 0;
    }
    false
}

fn select_primary_binary(bins: &[PathBuf], repo_name: &str) -> Option<PathBuf> {
    if bins.is_empty() {
        return None;
    }
    let target = repo_name.to_lowercase();
    if let Some(exact) = bins.iter().find(|b| {
        b.file_name()
            .map(|n| n.to_string_lossy().to_lowercase() == target)
            .unwrap_or(false)
    }) {
        return Some(exact.clone());
    }
    // Common alias: ripgrep -> rg
    if target == "ripgrep"
        && let Some(rg) = bins
            .iter()
            .find(|b| b.file_name().map(|n| n == "rg").unwrap_or(false))
    {
        return Some(rg.clone());
    }
    bins.first().cloned()
}

fn has_desktop_in_dir(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().map(|e| e == "desktop").unwrap_or(false) {
            return true;
        }
        if p.is_dir() && has_desktop_in_dir(&p) {
            return true;
        }
    }
    false
}

fn build_desktop_entry(
    name: &str,
    comment: &str,
    exec: &str,
    icon: &str,
    category: &str,
) -> String {
    let xdg_cat = match category {
        "dev" => "Development;",
        "media" => "AudioVideo;Graphics;",
        "network" => "Network;",
        "reading" => "Office;",
        "social" => "Network;Chat;",
        "privacy" => "System;Security;",
        _ => "Utility;",
    };
    let clean_comment = comment.replace('\n', " ");
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment={clean_comment}\nExec=\"{exec}\"\nIcon={icon}\nTerminal=false\nCategories={xdg_cat}\n"
    )
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn remove_path_best_effort(path: &Path) {
    if path.is_symlink() || path.is_file() {
        let _ = fs::remove_file(path);
    } else if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    }
}

fn refresh_desktop_db(applications_dir: &Path) {
    let _ = std::process::Command::new("update-desktop-database")
        .arg(applications_dir)
        .output();
}

fn launch_arch_pkg_terminal(pkg_path: &Path) -> Result<()> {
    let cmd = format!(
        "sudo pacman -U '{}'; echo 'Press Enter to close'; read",
        pkg_path.display()
    );
    for term in ["ghostty", "alacritty", "kitty", "foot", "xdg-terminal-exec"] {
        if std::process::Command::new("which")
            .arg(term)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            let _ = std::process::Command::new(term)
                .args(["-e", "bash", "-lc", &cmd])
                .spawn();
            return Ok(());
        }
    }
    Ok(())
}

fn sanitize_slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn sanitize_filename(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn clean_binary_name(repo: &str) -> String {
    sanitize_filename(&repo.to_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::ReleaseAsset;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tempfile::TempDir;

    fn sample_app() -> AppSummary {
        AppSummary {
            owner: "rtk-ai".into(),
            repo: "rtk".into(),
            name: "rtk".into(),
            description: "Token saver".into(),
            category: "dev".into(),
            platforms: vec!["linux".into()],
            stars: 90000,
            forks: 5000,
            open_issues: 100,
            downloads: 1000,
            latest_version: "v1.3.0".into(),
            best_format: "tar.gz".into(),
            license: "MIT".into(),
            pushed_at: String::new(),
            default_branch: "main".into(),
            is_new: false,
            avatar_url: String::new(),
        }
    }

    #[test]
    fn rejects_zip_slip_traversal() {
        assert!(sanitize_rel_path(Path::new("../../etc/passwd")).is_err());
        assert!(sanitize_rel_path(Path::new("/abs/evil")).is_err());
        assert_eq!(
            sanitize_rel_path(Path::new("bin/rtk")).unwrap(),
            PathBuf::from("bin/rtk")
        );
    }

    #[test]
    fn installs_tar_gz_elf_creates_symlink_and_cleanly_uninstalls() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        fs::create_dir_all(&paths.apps_root).unwrap();
        fs::create_dir_all(&paths.bin_dir).unwrap();
        fs::create_dir_all(&paths.applications_dir).unwrap();
        fs::create_dir_all(&paths.icons_dir).unwrap();

        // Build a real .tar.gz containing a fake ELF executable `rtk`
        let tar_path = dir.path().join("rtk-linux-x86_64.tar.gz");
        {
            let f = File::create(&tar_path).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let elf_bytes = b"\x7fELF\x02\x01\x01\x00fake-binary-body";
            let mut header = tar::Header::new_gnu();
            header.set_size(elf_bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "rtk-1.3.0/rtk", &elf_bytes[..])
                .unwrap();
            builder.finish().unwrap();
        }

        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 99,
                name: "rtk-linux-x86_64.tar.gz".into(),
                size: 128,
                download_count: 10,
                browser_download_url: String::new(),
                content_type: String::new(),
            },
            kind: AssetKind::Archive,
            score: 140,
            arch_tag: "x86_64".into(),
            badge: "TAR.GZ".into(),
            recommended: true,
            compatible_linux: true,
        };
        let app_dir = paths.apps_root.join("rtk-ai__rtk");
        fs::create_dir_all(&app_dir).unwrap();

        let installed = installer
            .install_downloaded_file(
                &sample_app(),
                "v1.3.0",
                &ranked,
                &tar_path,
                &app_dir,
                &InstallConfig::default(),
            )
            .unwrap();
        db.upsert_installed(&installed).unwrap();

        let symlink_path = paths.bin_dir.join("rtk");
        assert!(symlink_path.is_symlink());
        assert!(Path::new(&installed.exec_path).exists());

        // Uninstall must remove symlink, unpacked dir, and DB record cleanly
        installer.uninstall("rtk-ai/rtk").unwrap();
        assert!(!symlink_path.exists());
        assert!(!symlink_path.is_symlink());
        assert!(db.get_installed("rtk-ai/rtk").unwrap().is_none());
    }
}
