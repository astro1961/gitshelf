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
            apps_root: data.join("gitshelf").join("apps"),
            bin_dir: home.join(".local/bin"),
            applications_dir: data.join("applications"),
            icons_dir: data.join("gitshelf").join("icons"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallProgress {
    pub downloaded: u64,
    pub total: u64,
    pub stage: String,
}

#[derive(Debug, Clone)]
pub enum InstallOutcome {
    /// Installed and tracked by GitShelf (`installed_apps`).
    Installed(Box<InstalledApp>),
    /// Downloaded to `~/Downloads` for manual system package installation (not saved in `installed_apps`).
    DownloadedWithHint { path: PathBuf, hint_cmd: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatpakRefSpec {
    pub name: String,
    pub branch: Option<String>,
}

/// Returns true when the asset is installed & tracked directly by GitShelf.
/// System packages (`.pkg.tar.zst`) and opaque `.flatpak` bundles without `libflatpak`
/// are downloaded safely to `~/Downloads` with an escaped shell command instead.
pub fn is_direct_managed_install(ranked: &RankedAsset) -> bool {
    if !ranked.compatible_linux {
        return false;
    }
    match ranked.kind {
        AssetKind::AppImage | AssetKind::Archive | AssetKind::Binary => true,
        AssetKind::Flatpak => ranked.asset.name.to_lowercase().ends_with(".flatpakref")
            || crate::flatpak::bundles_available(),
        AssetKind::ArchPackage => false,
        _ => false,
    }
}

pub fn shell_quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn parse_flatpakref(content: &str) -> Result<FlatpakRefSpec> {
    let mut in_section = false;
    let mut name: Option<String> = None;
    let mut branch: Option<String> = None;
    let mut is_runtime = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_section = line == "[Flatpak Ref]";
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            match key {
                "Name" => {
                    if !val.is_empty() {
                        name = Some(val.to_string());
                    }
                }
                "Branch" => {
                    if !val.is_empty() {
                        branch = Some(val.to_string());
                    }
                }
                "IsRuntime" => {
                    is_runtime = val.eq_ignore_ascii_case("true") || val == "1";
                }
                _ => {}
            }
        }
    }

    if is_runtime {
        return Err(anyhow!(
            "Файл .flatpakref описывает Flatpak runtime, а не приложение"
        ));
    }
    let app_name = name.ok_or_else(|| anyhow!("В .flatpakref не найдено поле Name"))?;
    if !is_safe_flatpak_token(&app_name) || !app_name.contains('.') {
        return Err(anyhow!("Некорректный идентификатор Flatpak Name: {app_name}"));
    }
    if let Some(ref b) = branch
        && !is_safe_flatpak_token(b)
    {
        return Err(anyhow!("Некорректный Branch в .flatpakref: {b}"));
    }

    Ok(FlatpakRefSpec {
        name: app_name,
        branch,
    })
}

fn is_safe_flatpak_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn unique_temp_tag() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

struct DirCleanupGuard(PathBuf);
impl Drop for DirCleanupGuard {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

#[derive(Clone)]
pub struct AppInstaller {
    http: Client,
    db: StoreDb,
    paths: InstallPaths,
}

fn run_flatpak_install(command: &mut std::process::Command) -> Result<()> {
    let out = command
        .output()
        .context("Flatpak не установлен или недоступен в PATH")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(anyhow!(
            "Flatpak завершился с ошибкой{}",
            if stderr.is_empty() {
                String::new()
            } else {
                format!(": {stderr}")
            }
        ));
    }

    Ok(())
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
    ) -> Result<InstallOutcome>
    where
        F: Fn(InstallProgress) + Send + Sync + 'static,
    {
        // System packages (.pkg.tar.zst) and opaque .flatpak bundles:
        // download cleanly to ~/Downloads and show an escaped command without writing to installed_apps.
        if ranked.kind == AssetKind::ArchPackage {
            let path = self
                .download_asset_to_downloads(ranked, cancel, on_progress)
                .await?;
            let hint_cmd = format!("sudo pacman -U {}", shell_quote(&path));
            return Ok(InstallOutcome::DownloadedWithHint { path, hint_cmd });
        }
        if ranked.kind == AssetKind::Flatpak
            && !is_direct_managed_install(ranked)
        {
            let path = self
                .download_asset_to_downloads(ranked, cancel, on_progress)
                .await?;
            let hint_cmd = format!("flatpak install --user {}", shell_quote(&path));
            return Ok(InstallOutcome::DownloadedWithHint { path, hint_cmd });
        }

        fs::create_dir_all(&self.paths.apps_root)?;
        fs::create_dir_all(&self.paths.bin_dir)?;
        fs::create_dir_all(&self.paths.applications_dir)?;
        fs::create_dir_all(&self.paths.icons_dir)?;

        let slug = app_slug(&app.owner, &app.repo, "__");
        let app_dir = self.paths.apps_root.join(&slug);
        let staging_dir = self
            .paths
            .apps_root
            .join(format!(".dl-staging-{slug}-{}", unique_temp_tag()));
        fs::create_dir_all(&staging_dir)?;
        let _staging_guard = DirCleanupGuard(staging_dir.clone());

        let clean_name = sanitize_filename(&ranked.asset.name);
        let download_path = staging_dir.join(format!("{clean_name}.part"));
        let final_download = staging_dir.join(&clean_name);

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

        let installed = self.install_downloaded_file(
            app,
            version,
            ranked,
            &final_download,
            &app_dir,
            cfg,
        )?;

        Ok(InstallOutcome::Installed(Box::new(installed)))
    }

    /// Downloads any release asset directly into `~/Downloads/<filename>` (for Windows/macOS/Android/non-native files).
    pub async fn download_asset_to_downloads<F>(
        &self,
        ranked: &RankedAsset,
        cancel: CancellationToken,
        on_progress: F,
    ) -> Result<PathBuf>
    where
        F: Fn(InstallProgress) + Send + Sync + 'static,
    {
        let downloads_dir = dirs::download_dir().unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads")
        });
        fs::create_dir_all(&downloads_dir)?;

        let clean_name = sanitize_filename(&ranked.asset.name);
        let part_path = downloads_dir.join(format!("{clean_name}.{}.part", unique_temp_tag()));
        let final_path = downloads_dir.join(&clean_name);

        on_progress(InstallProgress {
            downloaded: 0,
            total: ranked.asset.size,
            stage: "Скачивание…".into(),
        });

        self.download_file(
            &ranked.asset.browser_download_url,
            &part_path,
            ranked.asset.size,
            cancel.clone(),
            &on_progress,
        )
        .await?;

        if cancel.is_cancelled() {
            let _ = fs::remove_file(&part_path);
            return Err(anyhow!("Скачивание отменено пользователем"));
        }

        fs::rename(&part_path, &final_path)?;
        Ok(final_path)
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
        let mut created = false;
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(anyhow!("Загрузка отменена")),
            result = async {
                let resp = self
                    .http
                    .get(url)
                    .header("User-Agent", "gitshelf/0.1.0")
                    .send()
                    .await
                    .context("ошибка загрузки файла релиза")?;
                if !resp.status().is_success() {
                    return Err(anyhow!("Сервер вернул HTTP {} при скачивании", resp.status()));
                }
                let total = resp.content_length().unwrap_or(expected_size);
                // Keep exclusive creation and ownership tracking in one poll.
                let mut file = tokio::fs::File::from_std(fs::File::create_new(dest)?);
                created = true;
                let mut stream = resp.bytes_stream();
                let mut downloaded = 0u64;
                let mut last_reported = 0u64;

                while let Some(chunk) = stream.next().await {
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
                if cancel.is_cancelled() {
                    return Err(anyhow!("Загрузка отменена"));
                }
                Ok(())
            } => result,
        };
        if created && result.is_err() {
            let _ = tokio::fs::remove_file(dest).await;
        }
        result
    }

    /// Transactional synchronous installation stage:
    /// 1. Prepares & validates the new payload inside a staging directory (old version untouched).
    /// 2. Verifies symlink ownership in `~/.local/bin` before modifying anything.
    /// 3. Swaps `app_dir` with backup + rollback on any failure, commits to SQLite, then cleans old files.
    pub fn install_downloaded_file(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
    ) -> Result<InstalledApp> {
        fs::create_dir_all(&self.paths.apps_root)?;
        fs::create_dir_all(&self.paths.bin_dir)?;
        fs::create_dir_all(&self.paths.applications_dir)?;

        let old = self.db.get_installed(&app.full_name()).ok().flatten();
        let old_files: Vec<String> = old.as_ref().map(|o| o.files.clone()).unwrap_or_default();

        // Flatpak (.flatpakref) is installed via user flatpak CLI and tracked by exact confirmed app ref.
        if ranked.kind == AssetKind::Flatpak {
            return self.install_flatpak_file(app, version, ranked, downloaded_file);
        }

        let slug = app_slug(&app.owner, &app.repo, "-");
        let tag = unique_temp_tag();
        let stage_root = self
            .paths
            .apps_root
            .join(format!(".tx-stage-{slug}-{tag}"));
        fs::create_dir_all(&stage_root)?;
        let _stage_guard = DirCleanupGuard(stage_root.clone());

        // Phase 1: Prepare & validate new version inside `stage_root` (old installation untouched)
        let mut tracked_files: Vec<String> = Vec::new();
        let final_exec_path: PathBuf;
        let mut symlink_spec: Option<(PathBuf, PathBuf)> = None; // (link_path, final_target)
        let mut desktop_spec: Option<(PathBuf, String)> = None;

        match ranked.kind {
            AssetKind::AppImage => {
                let clean_name = sanitize_filename(&ranked.asset.name);
                let staged_file = stage_root.join(&clean_name);
                fs::copy(downloaded_file, &staged_file)?;
                fs::set_permissions(&staged_file, fs::Permissions::from_mode(0o755))?;
                final_exec_path = app_dir.join(&clean_name);
                tracked_files.push(final_exec_path.to_string_lossy().to_string());

                if cfg.create_desktop_entry {
                    let desk = self
                        .paths
                        .applications_dir
                        .join(format!("gitshelf-{slug}.desktop"));
                    let content = build_desktop_entry(
                        &app.name,
                        &app.description,
                        &final_exec_path.to_string_lossy(),
                        "gitshelf",
                        &app.category,
                        terminal_mode(&app.full_name()).is_some(),
                    );
                    desktop_spec = Some((desk, content));
                }
            }
            AssetKind::Archive => {
                let unpack_rel = format!("unpacked-{}", sanitize_slug(version));
                let staged_unpack = stage_root.join(&unpack_rel);
                fs::create_dir_all(&staged_unpack)?;
                extract_archive_safe(downloaded_file, &staged_unpack)?;

                let bins = find_elf_executables(&staged_unpack);
                let Some(staged_primary) = select_primary_binary(&bins, &app.repo) else {
                    return Err(anyhow!(
                        "В архиве {} нет однозначно определяемой программы Linux для этой архитектуры. Выберите готовую Linux-сборку",
                        ranked.asset.name
                    ));
                };
                fs::set_permissions(&staged_primary, fs::Permissions::from_mode(0o755))?;
                let rel_primary = staged_primary
                    .strip_prefix(&stage_root)
                    .context("ошибка вычисления относительного пути бинарника")?;
                final_exec_path = app_dir.join(rel_primary);
                tracked_files.push(app_dir.join(&unpack_rel).to_string_lossy().to_string());

                if cfg.symlink_cli_binaries {
                    let bin_name = final_exec_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| app.repo.clone());
                    let link_path = self.paths.bin_dir.join(sanitize_filename(&bin_name));
                    symlink_spec = Some((link_path, final_exec_path.clone()));
                }

                if cfg.create_desktop_entry && has_desktop_in_dir(&staged_unpack) {
                    let desk = self
                        .paths
                        .applications_dir
                        .join(format!("gitshelf-{slug}.desktop"));
                    let content = build_desktop_entry(
                        &app.name,
                        &app.description,
                        &final_exec_path.to_string_lossy(),
                        "gitshelf",
                        &app.category,
                        terminal_mode(&app.full_name()).is_some(),
                    );
                    desktop_spec = Some((desk, content));
                }
            }
            AssetKind::Binary => {
                let clean_name = sanitize_filename(&ranked.asset.name);
                let staged_file = stage_root.join(&clean_name);
                fs::copy(downloaded_file, &staged_file)?;
                fs::set_permissions(&staged_file, fs::Permissions::from_mode(0o755))?;
                final_exec_path = app_dir.join(&clean_name);
                tracked_files.push(final_exec_path.to_string_lossy().to_string());

                if cfg.symlink_cli_binaries {
                    let link_name = clean_binary_name(&app.repo);
                    let link_path = self.paths.bin_dir.join(link_name);
                    symlink_spec = Some((link_path, final_exec_path.clone()));
                }
            }
            AssetKind::ArchPackage => {
                return Err(anyhow!(
                    "Пакеты Arch (.pkg.tar.zst) устанавливаются вручную через sudo pacman -U"
                ));
            }
            _ => {
                return Err(anyhow!(
                    "Формат '{}' не поддерживается для автоматической установки на Arch/Omarchy",
                    ranked.asset.name
                ));
            }
        }

        // Phase 2: Pre-flight symlink ownership check BEFORE touching anything on disk
        let prev_symlink_target = if let Some((ref link_path, _)) = symlink_spec {
            ensure_safe_symlink_slot(link_path, &self.paths.apps_root, &old_files)?
        } else {
            None
        };

        let prev_desktop_bytes = if let Some((ref desk_path, _)) = desktop_spec {
            fs::read(desk_path).ok()
        } else {
            None
        };

        if let Some((ref link_path, _)) = symlink_spec {
            tracked_files.push(link_path.to_string_lossy().to_string());
        }
        let desktop_path = if let Some((ref desk_path, _)) = desktop_spec {
            let s = desk_path.to_string_lossy().to_string();
            tracked_files.push(s.clone());
            s
        } else {
            String::new()
        };

        // Phase 3: Atomic swap with backup & full rollback on any commit failure
        let backup_dir = self
            .paths
            .apps_root
            .join(format!(".tx-backup-{slug}-{tag}"));
        let had_existing_app_dir = app_dir.exists();
        if had_existing_app_dir {
            fs::rename(app_dir, &backup_dir).context("не удалось создать бэкап предыдущей версии")?;
        }

        let commit_res: Result<InstalledApp> = (|| {
            fs::rename(&stage_root, app_dir)
                .context("не удалось перенести подготовленные файлы приложения")?;

            if let Some((ref link_path, ref target_path)) = symlink_spec {
                replace_symlink_atomic(target_path, link_path)?;
            }
            if let Some((ref desk_path, ref content)) = desktop_spec {
                write_file_atomic(desk_path, content.as_bytes())?;
            }

            let installed = InstalledApp {
                full_name: app.full_name(),
                name: app.name.clone(),
                version: version.to_string(),
                asset_id: ranked.asset.id,
                asset_name: ranked.asset.name.clone(),
                install_kind: ranked.kind.label().to_string(),
                exec_path: final_exec_path.to_string_lossy().to_string(),
                desktop_path: desktop_path.clone(),
                files: tracked_files.clone(),
                installed_at: chrono::Utc::now().to_rfc3339(),
                latest_available: version.to_string(),
                description: app.description.clone(),
                avatar_url: app.effective_avatar_url(),
            };
            self.db.upsert_installed(&installed)?;
            Ok(installed)
        })();

        match commit_res {
            Ok(installed) => {
                // Phase 4: Commit succeeded — clean up backup and any obsolete GitShelf-owned files
                if backup_dir.exists() {
                    let _ = fs::remove_dir_all(&backup_dir);
                }
                for old_file in &old_files {
                    if !installed.files.iter().any(|nf| nf == old_file) {
                        remove_owned_path_safe(
                            Path::new(old_file),
                            &self.paths.apps_root,
                            &self.paths.applications_dir,
                        );
                    }
                }
                refresh_desktop_db(&self.paths.applications_dir);
                Ok(installed)
            }
            Err(err) => {
                // Rollback everything so the previously working version stays intact
                if app_dir.exists() {
                    let _ = fs::remove_dir_all(app_dir);
                }
                if had_existing_app_dir && backup_dir.exists() {
                    let _ = fs::rename(&backup_dir, app_dir);
                }
                if let Some((ref link_path, _)) = symlink_spec {
                    if let Some(ref prev_target) = prev_symlink_target {
                        let _ = replace_symlink_atomic(prev_target, link_path);
                    } else if link_path.is_symlink() {
                        let _ = fs::remove_file(link_path);
                    }
                }
                if let Some((ref desk_path, _)) = desktop_spec {
                    if let Some(ref prev_bytes) = prev_desktop_bytes {
                        let _ = write_file_atomic(desk_path, prev_bytes);
                    } else if desk_path.exists() {
                        let _ = fs::remove_file(desk_path);
                    }
                }
                Err(err)
            }
        }
    }

    fn install_flatpak_file(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
    ) -> Result<InstalledApp> {
        let bundle = ranked.asset.name.to_lowercase().ends_with(".flatpak");
        let query_ref = if bundle {
            crate::flatpak::bundle_ref(downloaded_file)?
        } else {
            let spec = parse_flatpakref(&fs::read_to_string(downloaded_file)?)?;
            if app.owner == crate::sources::FLATHUB && (spec.name != app.repo || spec.branch.as_deref() != Some("stable")) {
                return Err(anyhow!("Идентификатор или ветка Flatpak не совпадает с карточкой Flathub"));
            }
            match spec.branch {
                Some(b) => format!("{}//{b}", spec.name),
                None => spec.name,
            }
        };

        if app.owner == crate::sources::FLATHUB && self.db.get_installed(&app.full_name())?.is_some() {
            run_flatpak_install(
                std::process::Command::new("flatpak")
                    .args(["update", "--user", "-y", &query_ref]),
            )?;
        } else {
            run_flatpak_install(
                std::process::Command::new("flatpak")
                    .args(["install", "--user", "-y"])
                    .arg(downloaded_file),
            )?;
        }

        let info_out = std::process::Command::new("flatpak")
            .args(["info", "--user", "--show-ref", &query_ref])
            .output()
            .context("не удалось подтвердить установку через flatpak info")?;
        if !info_out.status.success() {
            let stderr = String::from_utf8_lossy(&info_out.stderr).trim().to_string();
            return Err(anyhow!(
                "Flatpak не подтвердил установленное приложение '{query_ref}': {stderr}"
            ));
        }
        let confirmed_ref = String::from_utf8_lossy(&info_out.stdout)
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_string();
        if !confirmed_ref.starts_with("app/") || (bundle && confirmed_ref != query_ref) {
            return Err(anyhow!(
                "Неожиданный Flatpak ref (ожидался app/...): '{confirmed_ref}'"
            ));
        }

        let installed = InstalledApp {
            full_name: app.full_name(),
            name: app.name.clone(),
            version: version.to_string(),
            asset_id: ranked.asset.id,
            asset_name: ranked.asset.name.clone(),
            install_kind: "Flatpak".into(),
            exec_path: format!("flatpak:{confirmed_ref}"),
            desktop_path: String::new(),
            files: Vec::new(),
            installed_at: chrono::Utc::now().to_rfc3339(),
            latest_available: version.to_string(),
            description: app.description.clone(),
            avatar_url: app.effective_avatar_url(),
        };
        self.db.upsert_installed(&installed)?;
        Ok(installed)
    }

    pub fn uninstall(&self, full_name: &str) -> Result<()> {
        let Some(app) = self.db.get_installed(full_name)? else {
            return Ok(());
        };

        if let Some(fp_ref) = app.exec_path.strip_prefix("flatpak:") {
            let out = std::process::Command::new("flatpak")
                .args(["uninstall", "--user", "-y", fp_ref])
                .output()
                .context("Flatpak не установлен или недоступен для удаления")?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(anyhow!(
                    "flatpak uninstall завершился с ошибкой{}",
                    if stderr.is_empty() {
                        String::new()
                    } else {
                        format!(": {stderr}")
                    }
                ));
            }
            self.db.remove_installed(full_name)?;
            return Ok(());
        }

        for f in &app.files {
            remove_owned_path_safe(
                Path::new(f),
                &self.paths.apps_root,
                &self.paths.applications_dir,
            );
        }
        if let Some((owner, repo)) = full_name.rsplit_once('/') {
            let slug = app_slug(owner, repo, "__");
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
        if let Some(fp_ref) = app.exec_path.strip_prefix("flatpak:") {
            std::process::Command::new("flatpak")
                .args(["run", fp_ref])
                .spawn()
                .with_context(|| format!("не удалось запустить Flatpak {fp_ref}"))?;
            return Ok(());
        }
        if app.exec_path.is_empty() || !Path::new(&app.exec_path).exists() {
            return Err(anyhow!("Исполняемый файл не найден: {}", app.exec_path));
        }
        if app.install_kind == AssetKind::Archive.label() && !is_elf_executable(Path::new(&app.exec_path)) {
            return Err(anyhow!("Несовместимый файл. Переустановите приложение из Linux-сборки для {}", std::env::consts::ARCH));
        }
        let mut command = if let Some(hold) = terminal_mode(&app.full_name) {
            let mut cmd = crate::terminal::command(crate::terminal::find()?, hold)?;
            cmd.arg(&app.exec_path);
            cmd
        } else {
            std::process::Command::new(&app.exec_path)
        };
        let mut child = command.spawn()
            .with_context(|| format!("не удалось запустить {}", app.exec_path))?;
        std::thread::spawn(move || { let _ = child.wait(); });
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
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            if !matches!(entry.file_name().to_str(), Some("node_modules" | "prebuilds" | ".git")) {
                walk_dir_elf(&path, out, depth + 1);
            }
        } else if kind.is_file() && is_elf_executable(&path) {
            out.push(path);
        }
    }
}

fn is_elf_executable(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    if name.contains(".so.") || [".node", ".so", ".a", ".o", ".dll", ".exe"].iter().any(|ext| name.ends_with(ext)) {
        return false;
    }
    let Ok(mut file) = File::open(path) else { return false };
    let mut header = [0u8; 32];
    if file.read_exact(&mut header).is_err() || !header.starts_with(b"\x7fELF") {
        return false;
    }
    // Compare class, byte order and e_machine with the running Linux binary.
    static HOST: std::sync::OnceLock<Option<[u8; 20]>> = std::sync::OnceLock::new();
    let Some(host) = HOST.get_or_init(|| {
        let mut bytes = [0; 20];
        File::open("/proc/self/exe").ok()?.read_exact(&mut bytes).ok()?;
        Some(bytes)
    }) else { return false };
    let entry_end = if header[4] == 2 { 32 } else { 28 };
    header[4..7] == host[4..7] && header[18..20] == host[18..20]
        && matches!(header[7], 0 | 3)
        && matches!(u16::from_ne_bytes([header[16], header[17]]), 2 | 3)
        && header[24..entry_end].iter().any(|b| *b != 0)
}

fn select_primary_binary(bins: &[PathBuf], repo_name: &str) -> Option<PathBuf> {
    let target = match repo_name {
        "ripgrep" => "rg",
        "neovim" => "nvim",
        name => name,
    };
    let mut matching = bins.iter().filter(|path| {
        path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(target))
    });
    if let Some(first) = matching.next() {
        return matching.next().is_none().then(|| first.clone());
    }
    // Never pick a random helper or a build script from a source tree.
    match bins {
        [only] => Some(only.clone()),
        _ => None,
    }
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

// Keep one-shot CLI output visible. Interactive editors close their own terminal.
fn terminal_mode(full_name: &str) -> Option<bool> {
    match full_name.to_ascii_lowercase().as_str() {
        "neovim/neovim" | "junegunn/fzf" => Some(false),
        "rtk-ai/rtk" | "burntsushi/ripgrep" | "yt-dlp/yt-dlp" | "ollama/ollama" => Some(true),
        _ => None,
    }
}

fn build_desktop_entry(
    name: &str,
    comment: &str,
    exec: &str,
    icon: &str,
    category: &str,
    terminal: bool,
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
        "[Desktop Entry]\nType=Application\nName={name}\nComment={clean_comment}\nExec=\"{exec}\"\nIcon={icon}\nTerminal={terminal}\nCategories={xdg_cat}\n"
    )
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn ensure_safe_symlink_slot(
    link_path: &Path,
    apps_root: &Path,
    old_files: &[String],
) -> Result<Option<PathBuf>> {
    match fs::symlink_metadata(link_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(meta) => {
            if !meta.file_type().is_symlink() {
                return Err(anyhow!(
                    "Конфликт в {}: '{}' уже существует и не принадлежит GitShelf (переименуйте файл или отключите симлинки в настройках)",
                    link_path
                        .parent()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    link_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                ));
            }
            let target = fs::read_link(link_path)?;
            let owned_by_apps_root = target.starts_with(apps_root)
                || fs::canonicalize(apps_root)
                    .ok()
                    .map(|canon_root| target.starts_with(&canon_root))
                    .unwrap_or(false);
            let tracked_in_old = old_files.iter().any(|f| Path::new(f) == link_path);
            if owned_by_apps_root || tracked_in_old {
                Ok(Some(target))
            } else {
                Err(anyhow!(
                    "Конфликт: симлинк '{}' указывает на сторонний файл ({}) и не принадлежит GitShelf",
                    link_path.display(),
                    target.display(),
                ))
            }
        }
    }
}

fn replace_symlink_atomic(target: &Path, link_path: &Path) -> Result<()> {
    let parent = link_path
        .parent()
        .ok_or_else(|| anyhow!("некорректный путь симлинка"))?;
    let name = link_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "link".into());
    let tmp_link = parent.join(format!(".{name}.gitshelf-{}.tmp", unique_temp_tag()));
    if tmp_link.is_symlink() || tmp_link.exists() {
        let _ = fs::remove_file(&tmp_link);
    }
    symlink(target, &tmp_link)?;
    if let Err(e) = fs::rename(&tmp_link, link_path) {
        let _ = fs::remove_file(&tmp_link);
        return Err(e.into());
    }
    Ok(())
}

fn remove_owned_path_safe(path: &Path, apps_root: &Path, applications_dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        let owned = fs::read_link(path)
            .map(|t| {
                t.starts_with(apps_root)
                    || fs::canonicalize(apps_root)
                        .ok()
                        .map(|cr| t.starts_with(&cr))
                        .unwrap_or(false)
            })
            .unwrap_or(false);
        if owned {
            let _ = fs::remove_file(path);
        }
        return;
    }
    if path.starts_with(apps_root) {
        if meta.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
        return;
    }
    if path.starts_with(applications_dir)
        && path
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("gitshelf-"))
            .unwrap_or(false)
    {
        let _ = fs::remove_file(path);
    }
}

fn refresh_desktop_db(applications_dir: &Path) {
    let _ = std::process::Command::new("update-desktop-database")
        .arg(applications_dir)
        .output();
}

fn app_slug(owner: &str, repo: &str, separator: &str) -> String {
    if owner.contains('/') {
        // A dot cannot occur in legacy sanitized names. Keep separate forges distinct.
        let key = format!("{owner}/{repo}").to_ascii_lowercase();
        let mut hash = 0xcbf29ce484222325_u64;
        for byte in key.bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
        return format!("forge.{hash:016x}-{}", sanitize_slug(repo));
    }
    sanitize_slug(&format!("{owner}{separator}{repo}"))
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

    #[test]
    fn reject_foreign_modules_helpers_and_source_scripts() {
        let dir = TempDir::new().unwrap();
        let mut bytes = fs::read("/bin/true").unwrap();
        let write = |name: &str, data: &[u8]| fs::write(dir.path().join(name), data).unwrap();
        write("linux-arm64.node", &bytes);
        write("build.sh", b"#!/bin/sh\n");
        fs::set_permissions(dir.path().join("build.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        bytes[18] ^= 1;
        write("foreign", &bytes);
        bytes[18] ^= 1;
        bytes[24..32].fill(0);
        write("library", &bytes);
        assert!(find_elf_executables(dir.path()).is_empty());
        let bins = vec![PathBuf::from("helper"), PathBuf::from("bin/nvim")];
        assert_eq!(select_primary_binary(&bins, "neovim"), Some(bins[1].clone()));
        assert!(select_primary_binary(&bins, "other").is_none());
    }

    #[test]
    fn cli_launch_modes() {
        assert_eq!(terminal_mode("neovim/neovim"), Some(false));
        assert_eq!(terminal_mode("rtk-ai/rtk"), Some(true));
        assert_eq!(terminal_mode("other/neovim"), None);
        assert!(build_desktop_entry("nvim", "", "/bin/nvim", "", "dev", true).contains("Terminal=true"));
    }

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

        // Build a real .tar.gz containing a native ELF executable `rtk`
        let tar_path = dir.path().join("rtk-linux-x86_64.tar.gz");
        {
            let f = File::create(&tar_path).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let elf_bytes = &fs::read("/bin/true").unwrap();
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

        let symlink_path = paths.bin_dir.join("rtk");
        assert!(symlink_path.is_symlink());
        assert!(Path::new(&installed.exec_path).exists());
        assert_eq!(
            db.get_installed("rtk-ai/rtk").unwrap().unwrap().version,
            "v1.3.0"
        );

        // Uninstall must remove symlink, unpacked dir, and DB record cleanly
        installer.uninstall("rtk-ai/rtk").unwrap();
        assert!(!symlink_path.exists());
        assert!(!symlink_path.is_symlink());
        assert!(db.get_installed("rtk-ai/rtk").unwrap().is_none());
    }

    fn build_tar_gz(path: &Path, entry_path: &str, bytes: &[u8]) {
        let f = File::create(path).unwrap();
        let enc = GzEncoder::new(f, Compression::default());
        let mut builder = tar::Builder::new(enc);
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, entry_path, bytes).unwrap();
        builder.finish().unwrap();
    }

    #[test]
    fn failed_update_preserves_working_previous_version_and_db_record() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();
        let app_dir = paths.apps_root.join("rtk-ai__rtk");

        let v1_tar = dir.path().join("rtk-v1.tar.gz");
        build_tar_gz(&v1_tar, "rtk-1.0/rtk", &fs::read("/bin/true").unwrap());
        let ranked_v1 = RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: "rtk-v1.tar.gz".into(),
                size: 64,
                download_count: 1,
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

        let v1 = installer
            .install_downloaded_file(
                &sample_app(),
                "v1.0.0",
                &ranked_v1,
                &v1_tar,
                &app_dir,
                &InstallConfig::default(),
            )
            .unwrap();
        let symlink_path = paths.bin_dir.join("rtk");
        assert!(Path::new(&v1.exec_path).exists());
        assert_eq!(fs::read_link(&symlink_path).unwrap(), PathBuf::from(&v1.exec_path));

        // Attempt 1: Corrupt archive update
        let bad_tar = dir.path().join("rtk-v2-corrupt.tar.gz");
        fs::write(&bad_tar, b"not-a-valid-gzip").unwrap();
        let ranked_bad = RankedAsset {
            asset: ReleaseAsset {
                id: 2,
                name: "rtk-v2-corrupt.tar.gz".into(),
                ..ranked_v1.asset.clone()
            },
            ..ranked_v1.clone()
        };
        assert!(
            installer
                .install_downloaded_file(
                    &sample_app(),
                    "v2.0.0",
                    &ranked_bad,
                    &bad_tar,
                    &app_dir,
                    &InstallConfig::default(),
                )
                .is_err()
        );
        // Previous working v1.0.0 must remain completely intact!
        assert!(Path::new(&v1.exec_path).exists());
        assert_eq!(fs::read_link(&symlink_path).unwrap(), PathBuf::from(&v1.exec_path));
        assert_eq!(
            db.get_installed("rtk-ai/rtk").unwrap().unwrap().version,
            "v1.0.0"
        );

        // Attempt 2: Valid archive with NO ELF executable
        let no_elf_tar = dir.path().join("rtk-v2-docs.tar.gz");
        build_tar_gz(&no_elf_tar, "README.md", b"just docs");
        let ranked_no_elf = RankedAsset {
            asset: ReleaseAsset {
                id: 3,
                name: "rtk-v2-docs.tar.gz".into(),
                ..ranked_v1.asset.clone()
            },
            ..ranked_v1
        };
        assert!(
            installer
                .install_downloaded_file(
                    &sample_app(),
                    "v2.0.1",
                    &ranked_no_elf,
                    &no_elf_tar,
                    &app_dir,
                    &InstallConfig::default(),
                )
                .is_err()
        );
        assert!(Path::new(&v1.exec_path).exists());
        assert_eq!(
            db.get_installed("rtk-ai/rtk").unwrap().unwrap().version,
            "v1.0.0"
        );
    }

    #[test]
    fn refuses_to_overwrite_user_script_or_foreign_symlink_in_bin_dir() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        fs::create_dir_all(&paths.bin_dir).unwrap();

        // Pre-existing user script in ~/.local/bin/rtk
        let user_script = paths.bin_dir.join("rtk");
        fs::write(&user_script, b"#!/bin/sh\necho my custom script\n").unwrap();

        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();
        let app_dir = paths.apps_root.join("rtk-ai__rtk");
        let v1_tar = dir.path().join("rtk-v1.tar.gz");
        build_tar_gz(&v1_tar, "rtk-1.0/rtk", &fs::read("/bin/true").unwrap());
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 10,
                name: "rtk-v1.tar.gz".into(),
                size: 64,
                download_count: 1,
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

        let err = installer
            .install_downloaded_file(
                &sample_app(),
                "v1.0.0",
                &ranked,
                &v1_tar,
                &app_dir,
                &InstallConfig::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("Конфликт"));
        assert_eq!(
            fs::read_to_string(&user_script).unwrap(),
            "#!/bin/sh\necho my custom script\n"
        );
        assert!(db.get_installed("rtk-ai/rtk").unwrap().is_none());

        // Replace user script with foreign symlink pointing outside apps_root
        fs::remove_file(&user_script).unwrap();
        let foreign_target = dir.path().join("external-tool");
        fs::write(&foreign_target, b"external").unwrap();
        symlink(&foreign_target, &user_script).unwrap();

        let err2 = installer
            .install_downloaded_file(
                &sample_app(),
                "v1.0.0",
                &ranked,
                &v1_tar,
                &app_dir,
                &InstallConfig::default(),
            )
            .unwrap_err();
        assert!(err2.to_string().contains("Конфликт"));
        assert_eq!(fs::read_link(&user_script).unwrap(), foreign_target);
    }

    #[test]
    fn parses_flatpakref_rejects_runtime_and_quotes_shell_paths() {
        let valid = r#"
[Flatpak Ref]
Title=Demo App
Name=org.example.DemoApp
Branch=stable
Url=https://dl.flathub.org/repo/
IsRuntime=false
"#;
        let spec = parse_flatpakref(valid).unwrap();
        assert_eq!(spec.name, "org.example.DemoApp");
        assert_eq!(spec.branch.as_deref(), Some("stable"));

        let runtime = r#"
[Flatpak Ref]
Name=org.freedesktop.Platform
IsRuntime=true
"#;
        assert!(parse_flatpakref(runtime).is_err());
        assert!(parse_flatpakref("[Other]\nName=org.example.App\n").is_err());

        assert_eq!(
            shell_quote(Path::new("/home/u/Downloads/my'app $(id).pkg.tar.zst")),
            "'/home/u/Downloads/my'\\''app $(id).pkg.tar.zst'"
        );

        let arch_pkg = RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: "app-1.0-x86_64.pkg.tar.zst".into(),
                size: 10,
                download_count: 0,
                browser_download_url: String::new(),
                content_type: String::new(),
            },
            kind: AssetKind::ArchPackage,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "PKG".into(),
            recommended: false,
            compatible_linux: true,
        };
        assert!(!is_direct_managed_install(&arch_pkg));

        let fp_bundle = RankedAsset {
            asset: ReleaseAsset {
                name: "app.flatpak".into(),
                ..arch_pkg.asset.clone()
            },
            kind: AssetKind::Flatpak,
            ..arch_pkg.clone()
        };
        assert_eq!(is_direct_managed_install(&fp_bundle), crate::flatpak::bundles_available());

        let fp_ref = RankedAsset {
            asset: ReleaseAsset {
                name: "app.flatpakref".into(),
                ..arch_pkg.asset
            },
            kind: AssetKind::Flatpak,
            ..arch_pkg
        };
        assert!(is_direct_managed_install(&fp_ref));
    }

    #[test]
    fn flatpak_command_failures() {
        use std::process::Command;
        assert!(run_flatpak_install(&mut Command::new("/missing/gitshelf-flatpak")).is_err());
        assert!(run_flatpak_install(&mut Command::new("/bin/false")).is_err());
    }

    #[tokio::test]
    async fn cancelled_download_removes_partial_file() {
        use wiremock::{MockServer, Mock, ResponseTemplate, matchers::method};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1u8; 131072]))
            .mount(&server).await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let installer = AppInstaller::new(db, InstallPaths::default_user()).unwrap();
        let path = dir.path().join("app.part");
        let token = CancellationToken::new();
        let result = installer.download_file(&server.uri(), &path, 131072, token.clone(),
            &|_| token.cancel()).await;
        assert!(token.is_cancelled());
        assert!(result.is_err());
        assert!(!path.exists());
    }
}
