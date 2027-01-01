use crate::config::InstallConfig;
use crate::db::StoreDb;
use crate::models::{AppSummary, AssetKind, InstalledApp, RankedAsset};
pub use crate::platform::macos::{find_app_bundle, parse_info_plist_executable};
pub use crate::platform::windows::ensure_safe_windows_shim_slot;
use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use reqwest::Client;
use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
use std::os::unix::fs::PermissionsExt;
#[cfg(unix)]
use std::os::unix::fs::symlink;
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
        #[cfg(target_os = "macos")]
        {
            Self {
                apps_root: data.join("gitshelf").join("apps"),
                bin_dir: home.join(".local/bin"),
                applications_dir: home.join("Applications").join("GitShelf"),
                icons_dir: data.join("gitshelf").join("icons"),
            }
        }
        #[cfg(target_os = "windows")]
        {
            Self {
                apps_root: data.join("gitshelf").join("apps"),
                bin_dir: data.join("gitshelf").join("bin"),
                applications_dir: dirs::config_dir()
                    .unwrap_or_else(|| data.clone())
                    .join("Microsoft")
                    .join("Windows")
                    .join("Start Menu")
                    .join("Programs")
                    .join("GitShelf"),
                icons_dir: data.join("gitshelf").join("icons"),
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            Self {
                apps_root: data.join("gitshelf").join("apps"),
                bin_dir: home.join(".local/bin"),
                applications_dir: data.join("applications"),
                icons_dir: data.join("gitshelf").join("icons"),
            }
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
pub struct DownloadAuth {
    pub header_name: String,
    pub header_value: String,
    pub allowed_origins: Vec<String>,
}

impl DownloadAuth {
    pub fn new(
        header_name: impl Into<String>,
        header_value: impl Into<String>,
        allowed_origins: Vec<String>,
    ) -> Self {
        Self {
            header_name: header_name.into(),
            header_value: header_value.into(),
            allowed_origins,
        }
    }

    pub fn github(token: &str) -> Self {
        Self::new(
            "Authorization",
            format!("Bearer {token}"),
            vec![
                "https://github.com".to_string(),
                "https://api.github.com".to_string(),
            ],
        )
    }

    pub fn gitlab(host: &str, token: &str) -> Self {
        Self::new(
            "Authorization",
            format!("Bearer {token}"),
            vec![format!("https://{host}")],
        )
    }

    pub fn forge(host: &str, token: &str) -> Self {
        Self::new(
            "Authorization",
            format!("token {token}"),
            vec![format!("https://{host}")],
        )
    }

    pub fn allows_url(&self, target: &url::Url) -> bool {
        if !target.username().is_empty() || target.password().is_some() {
            return false;
        }
        let Some(target_host) = target.host_str() else {
            return false;
        };
        let target_port = target.port_or_known_default();
        self.allowed_origins.iter().any(|origin| {
            let Ok(parsed) = url::Url::parse(origin) else {
                return false;
            };
            parsed.scheme().eq_ignore_ascii_case(target.scheme())
                && parsed
                    .host_str()
                    .is_some_and(|h| h.eq_ignore_ascii_case(target_host))
                && parsed.port_or_known_default() == target_port
        })
    }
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
/// System packages (`.pkg.tar.zst`, `.deb`, `.rpm`, `.pkg`, `.msi`, setup `.exe`) and opaque
/// `.flatpak` bundles without `libflatpak` are downloaded safely to Downloads with a hint command.
pub fn is_direct_managed_install(ranked: &RankedAsset) -> bool {
    if !ranked.compatible_host {
        return false;
    }
    match ranked.kind {
        AssetKind::AppImage | AssetKind::Archive | AssetKind::Binary | AssetKind::MacDmg => true,
        AssetKind::Flatpak => {
            ranked.asset.name.to_lowercase().ends_with(".flatpakref")
                || crate::flatpak::bundles_available()
        }
        AssetKind::ArchPackage
        | AssetKind::DebPackage
        | AssetKind::RpmPackage
        | AssetKind::MacPkg
        | AssetKind::WinInstaller => false,
        _ => false,
    }
}

pub fn shell_quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn hint_command_for_manual_package(kind: AssetKind, path: &Path) -> String {
    match kind {
        AssetKind::ArchPackage => format!("sudo pacman -U {}", shell_quote(path)),
        AssetKind::DebPackage => format!("sudo apt install {}", shell_quote(path)),
        AssetKind::RpmPackage => format!("sudo dnf install {}", shell_quote(path)),
        AssetKind::Flatpak => format!("flatpak install --user {}", shell_quote(path)),
        AssetKind::MacPkg | AssetKind::MacDmg => format!("open {}", shell_quote(path)),
        AssetKind::WinInstaller => {
            let raw = path.to_string_lossy().replace('"', "");
            let quoted = format!("\"{raw}\"");
            if raw.to_ascii_lowercase().ends_with(".msi") {
                format!("msiexec /i {quoted}")
            } else {
                quoted
            }
        }
        _ => shell_quote(path),
    }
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
        return Err(anyhow!(
            "Некорректный идентификатор Flatpak Name: {app_name}"
        ));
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

#[cfg(target_os = "macos")]
struct EmptyDirCleanupGuard(PathBuf);
#[cfg(target_os = "macos")]
impl Drop for EmptyDirCleanupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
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

async fn run_flatpak_command_async(
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<std::process::Output> {
    use tokio::io::AsyncReadExt;

    let mut child = tokio::process::Command::new("flatpak")
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("Flatpak не установлен или недоступен в PATH")?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stdout_pipe {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });
    let stderr_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stderr_pipe {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });

    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            stdout_task.abort();
            stderr_task.abort();
            return Err(anyhow!("Операция Flatpak отменена пользователем"));
        }
        res = child.wait() => res.context("Ошибка ожидания процесса Flatpak")?,
    };

    let stdout = stdout_task.await.unwrap_or_default();
    let stderr = stderr_task.await.unwrap_or_default();
    if !status.success() {
        let err_str = String::from_utf8_lossy(&stderr).trim().to_string();
        return Err(anyhow!(
            "Flatpak завершился с ошибкой{}",
            if err_str.is_empty() {
                String::new()
            } else {
                format!(": {err_str}")
            }
        ));
    }
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

impl AppInstaller {
    pub fn new(db: StoreDb, paths: InstallPaths) -> Result<Self> {
        let http = crate::http::download_client()?;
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
        self.install_asset_with_auth(app, version, ranked, cfg, None, None, cancel, on_progress)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn install_asset_with_auth<F>(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        cfg: &InstallConfig,
        auth_header: Option<DownloadAuth>,
        icon_bytes: Option<Vec<u8>>,
        cancel: CancellationToken,
        on_progress: F,
    ) -> Result<InstallOutcome>
    where
        F: Fn(InstallProgress) + Send + Sync + 'static,
    {
        // System packages (.pkg.tar.zst, .deb, .rpm, .pkg, .msi/setup .exe) and opaque .flatpak
        // bundles: download cleanly to Downloads and show an escaped command without writing to installed_apps.
        if matches!(
            ranked.kind,
            AssetKind::ArchPackage
                | AssetKind::DebPackage
                | AssetKind::RpmPackage
                | AssetKind::MacPkg
                | AssetKind::WinInstaller
        ) {
            let path = self
                .download_asset_with_auth(ranked, auth_header, cancel, on_progress)
                .await?;
            let hint_cmd = hint_command_for_manual_package(ranked.kind, &path);
            return Ok(InstallOutcome::DownloadedWithHint { path, hint_cmd });
        }
        if ranked.kind == AssetKind::Flatpak && !is_direct_managed_install(ranked) {
            let path = self
                .download_asset_with_auth(ranked, auth_header, cancel, on_progress)
                .await?;
            let hint_cmd = hint_command_for_manual_package(ranked.kind, &path);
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
            ranked.asset.digest.as_deref(),
            auth_header.as_ref(),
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
            stage: if ranked.kind == AssetKind::Flatpak {
                "Установка Flatpak…".into()
            } else {
                "Установка…".into()
            },
        });

        if ranked.kind == AssetKind::Flatpak {
            let installed = self
                .install_flatpak_async(app, version, ranked, &final_download, &cancel)
                .await?;
            return Ok(InstallOutcome::Installed(Box::new(installed)));
        }

        let me = self.clone();
        let app_c = app.clone();
        let ver_c = version.to_string();
        let ranked_c = ranked.clone();
        let final_c = final_download.clone();
        let app_dir_c = app_dir.clone();
        let cfg_c = cfg.clone();
        let cancel_c = cancel.clone();
        tokio::task::spawn_blocking(move || {
            me.install_downloaded_file_outcome(
                &app_c,
                &ver_c,
                &ranked_c,
                &final_c,
                &app_dir_c,
                &cfg_c,
                icon_bytes.as_deref(),
                Some(&cancel_c),
            )
        })
        .await
        .context("ошибка фоновой задачи установки")?
    }

    /// Downloads any release asset directly into `~/Downloads/<filename>` (for Windows/macOS/non-native files).
    pub async fn download_asset_to_downloads<F>(
        &self,
        ranked: &RankedAsset,
        cancel: CancellationToken,
        on_progress: F,
    ) -> Result<PathBuf>
    where
        F: Fn(InstallProgress) + Send + Sync + 'static,
    {
        self.download_asset_with_auth(ranked, None, cancel, on_progress)
            .await
    }

    pub async fn download_asset_with_auth<F>(
        &self,
        ranked: &RankedAsset,
        auth_header: Option<DownloadAuth>,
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
        self.download_asset_to_dir(&downloads_dir, ranked, auth_header, cancel, on_progress)
            .await
    }

    pub async fn download_asset_to_dir<F>(
        &self,
        target_dir: &Path,
        ranked: &RankedAsset,
        auth_header: Option<DownloadAuth>,
        cancel: CancellationToken,
        on_progress: F,
    ) -> Result<PathBuf>
    where
        F: Fn(InstallProgress) + Send + Sync + 'static,
    {
        fs::create_dir_all(target_dir)?;

        let clean_name = sanitize_filename(&ranked.asset.name);
        let part_path = target_dir.join(format!("{clean_name}.{}.part", unique_temp_tag()));

        on_progress(InstallProgress {
            downloaded: 0,
            total: ranked.asset.size,
            stage: "Скачивание…".into(),
        });

        self.download_file(
            &ranked.asset.browser_download_url,
            &part_path,
            ranked.asset.size,
            ranked.asset.digest.as_deref(),
            auth_header.as_ref(),
            cancel.clone(),
            &on_progress,
        )
        .await?;

        if cancel.is_cancelled() {
            let _ = fs::remove_file(&part_path);
            return Err(anyhow!("Скачивание отменено пользователем"));
        }

        commit_part_file_without_overwrite(&part_path, target_dir, &clean_name)
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_file<F>(
        &self,
        url: &str,
        dest: &Path,
        expected_size: u64,
        expected_digest: Option<&str>,
        auth_header: Option<&DownloadAuth>,
        cancel: CancellationToken,
        on_progress: &F,
    ) -> Result<()>
    where
        F: Fn(InstallProgress),
    {
        let expected_sha256: Option<String> = expected_digest.and_then(|d| {
            let trimmed = d.trim();
            let rest = trimmed
                .strip_prefix("sha256:")
                .or_else(|| trimmed.strip_prefix("SHA256:"))?;
            let hex = rest.trim();
            (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| hex.to_ascii_lowercase())
        });
        let mut created = false;
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(anyhow!("Загрузка отменена")),
            result = async {
                let mut current_url = url::Url::parse(url)
                    .with_context(|| format!("некорректный URL загрузки: {url}"))?;
                if !matches!(current_url.scheme(), "https" | "http") {
                    return Err(anyhow!(
                        "Неподдерживаемая схема URL загрузки: {}",
                        current_url.scheme()
                    ));
                }

                const MAX_REDIRECTS: usize = 10;
                let mut resp_opt = None;
                for _ in 0..=MAX_REDIRECTS {
                    let mut req = self.http.get(current_url.clone());
                    if let Some(auth) = auth_header
                        && auth.allows_url(&current_url)
                    {
                        req = req.header(auth.header_name.as_str(), auth.header_value.as_str());
                    }
                    let resp = req
                        .send()
                        .await
                        .context("ошибка загрузки файла релиза")?;
                    if resp.status().is_redirection()
                        && let Some(loc) = resp
                            .headers()
                            .get(reqwest::header::LOCATION)
                            .and_then(|v| v.to_str().ok())
                    {
                        let next_url = current_url
                            .join(loc)
                            .with_context(|| format!("некорректный redirect Location: {loc}"))?;
                        if !matches!(next_url.scheme(), "https" | "http") {
                            return Err(anyhow!(
                                "Запрещён редирект на схему {}",
                                next_url.scheme()
                            ));
                        }
                        if current_url.scheme() == "https" && next_url.scheme() != "https" {
                            return Err(anyhow!(
                                "Запрещено понижение протокола при редиректе (HTTPS → HTTP)"
                            ));
                        }
                        current_url = next_url;
                        continue;
                    }
                    resp_opt = Some(resp);
                    break;
                }
                let resp = resp_opt
                    .ok_or_else(|| anyhow!("Слишком много редиректов при скачивании (> {MAX_REDIRECTS})"))?;
                if !resp.status().is_success() {
                    return Err(anyhow!("Сервер вернул HTTP {} при скачивании", resp.status()));
                }
                let content_length = resp.content_length();
                let total = content_length.unwrap_or(expected_size);
                let mut file = tokio::fs::File::from_std(fs::File::create_new(dest)?);
                created = true;
                let mut stream = resp.bytes_stream();
                let mut downloaded = 0u64;
                let mut last_reported = 0u64;
                let mut last_report_at = std::time::Instant::now();
                let mut sha256 = expected_sha256.as_ref().map(|_| crate::http::Sha256::new());
                const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(40);

                while let Some(chunk) = stream.next().await {
                    let bytes = chunk?;
                    file.write_all(&bytes).await?;
                    if let Some(ref mut hasher) = sha256 {
                        hasher.update(&bytes);
                    }
                    downloaded += bytes.len() as u64;
                    let is_done = total > 0 && downloaded >= total;
                    let should_emit = is_done
                        || (downloaded.saturating_sub(last_reported) >= 65_536
                            && last_report_at.elapsed() >= PROGRESS_INTERVAL);
                    if should_emit {
                        last_reported = downloaded;
                        last_report_at = std::time::Instant::now();
                        on_progress(InstallProgress {
                            downloaded,
                            total,
                            stage: "Скачивание…".into(),
                        });
                    }
                }
                if downloaded != last_reported {
                    on_progress(InstallProgress {
                        downloaded,
                        total: if total > 0 { total } else { downloaded },
                        stage: "Скачивание…".into(),
                    });
                }
                file.flush().await?;
                if cancel.is_cancelled() {
                    return Err(anyhow!("Загрузка отменена"));
                }
                if let Some(cl) = content_length
                    && downloaded != cl
                {
                    return Err(anyhow!(
                        "Неполная загрузка: получено {downloaded} байт из {cl} (Content-Length)"
                    ));
                }
                if expected_size > 0 && downloaded != expected_size {
                    return Err(anyhow!(
                        "Размер загруженного файла ({downloaded} байт) не совпадает с ожидаемым ({expected_size} байт)"
                    ));
                }
                if let (Some(expected_hex), Some(hasher)) = (expected_sha256.as_deref(), sha256) {
                    let actual_hex = hasher.finalize_hex();
                    if actual_hex != expected_hex {
                        return Err(anyhow!(
                            "Контрольная сумма SHA-256 не совпадает (ожидалось {expected_hex}, получено {actual_hex})"
                        ));
                    }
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
        self.install_downloaded_file_with_icon(
            app,
            version,
            ranked,
            downloaded_file,
            app_dir,
            cfg,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn install_downloaded_file_with_icon(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
        icon_bytes: Option<&[u8]>,
    ) -> Result<InstalledApp> {
        self.install_downloaded_file_with_icon_and_cancel(
            app,
            version,
            ranked,
            downloaded_file,
            app_dir,
            cfg,
            icon_bytes,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn install_downloaded_file_with_icon_and_cancel(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
        icon_bytes: Option<&[u8]>,
        cancel: Option<&CancellationToken>,
    ) -> Result<InstalledApp> {
        match self.install_downloaded_file_outcome(
            app,
            version,
            ranked,
            downloaded_file,
            app_dir,
            cfg,
            icon_bytes,
            cancel,
        )? {
            InstallOutcome::Installed(installed) => Ok(*installed),
            InstallOutcome::DownloadedWithHint { path, hint_cmd } => Err(anyhow!(
                "Пакет скачан в {} для ручной установки: {hint_cmd}",
                path.display()
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn install_downloaded_file_outcome(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
        icon_bytes: Option<&[u8]>,
        cancel: Option<&CancellationToken>,
    ) -> Result<InstallOutcome> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = fs::remove_file(downloaded_file);
            return Err(anyhow!("Установка отменена пользователем"));
        }
        fs::create_dir_all(&self.paths.apps_root)?;
        fs::create_dir_all(&self.paths.bin_dir)?;
        fs::create_dir_all(&self.paths.applications_dir)?;
        fs::create_dir_all(&self.paths.icons_dir)?;

        let old = self.db.get_installed(&app.full_name()).ok().flatten();
        let old_files: Vec<String> = old.as_ref().map(|o| o.files.clone()).unwrap_or_default();

        // Flatpak (.flatpakref) is installed via user flatpak CLI and tracked by exact confirmed app ref.
        if ranked.kind == AssetKind::Flatpak {
            return self
                .install_flatpak_file(app, version, ranked, downloaded_file)
                .map(|inst| InstallOutcome::Installed(Box::new(inst)));
        }

        #[cfg(target_os = "macos")]
        {
            self.install_downloaded_file_macos(
                app,
                version,
                ranked,
                downloaded_file,
                app_dir,
                cfg,
                icon_bytes,
                cancel,
                old,
                old_files,
            )
        }
        #[cfg(target_os = "windows")]
        {
            self.install_downloaded_file_windows(
                app,
                version,
                ranked,
                downloaded_file,
                app_dir,
                cfg,
                icon_bytes,
                cancel,
                old,
                old_files,
            )
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            self.install_downloaded_file_linux(
                app,
                version,
                ranked,
                downloaded_file,
                app_dir,
                cfg,
                icon_bytes,
                cancel,
                old,
                old_files,
            )
            .map(|inst| InstallOutcome::Installed(Box::new(inst)))
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    #[allow(clippy::too_many_arguments)]
    fn install_downloaded_file_linux(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
        icon_bytes: Option<&[u8]>,
        cancel: Option<&CancellationToken>,
        old: Option<InstalledApp>,
        old_files: Vec<String>,
    ) -> Result<InstalledApp> {
        let slug = app_slug(&app.owner, &app.repo, "-");
        let tag = unique_temp_tag();
        let stage_root = self.paths.apps_root.join(format!(".tx-stage-{slug}-{tag}"));
        fs::create_dir_all(&stage_root)?;
        let _stage_guard = DirCleanupGuard(stage_root.clone());

        let icon_spec = prepare_app_icon_png(&self.paths.icons_dir, &slug, icon_bytes);
        let icon_name_or_path = icon_spec
            .as_ref()
            .map(|(p, _)| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "gitshelf".to_string());

        // Phase 1: Prepare & validate new version inside `stage_root` (old installation untouched)
        let mut tracked_files: Vec<String> = Vec::new();
        if icon_name_or_path != "gitshelf" {
            tracked_files.push(icon_name_or_path.clone());
        }
        let final_exec_path: PathBuf;
        let mut symlink_spec: Option<(PathBuf, PathBuf)> = None; // (link_path, final_target)
        let mut desktop_spec: Option<(PathBuf, String)> = None;

        match ranked.kind {
            AssetKind::AppImage => {
                if !is_elf_executable(downloaded_file) {
                    return Err(anyhow!(
                        "Скачанный AppImage '{}' не является валидным Linux-файлом (возможно, сервер вернул HTML-страницу или несовместимую архитектуру)",
                        ranked.asset.name
                    ));
                }
                let clean_name = sanitize_filename(&ranked.asset.name);
                let staged_file = stage_root.join(&clean_name);
                move_or_copy(downloaded_file, &staged_file)?;
                fs::set_permissions(&staged_file, fs::Permissions::from_mode(0o755))?;
                final_exec_path = app_dir.join(&clean_name);
                tracked_files.push(final_exec_path.to_string_lossy().to_string());

                if cfg.create_desktop_entry {
                    let desk = self
                        .paths
                        .applications_dir
                        .join(format!("gitshelf-{slug}.desktop"));
                    let exec_line = if has_fuse2() {
                        format!("\"{}\"", final_exec_path.to_string_lossy())
                    } else {
                        format!(
                            "env APPIMAGE_EXTRACT_AND_RUN=1 \"{}\"",
                            final_exec_path.to_string_lossy()
                        )
                    };
                    let content = build_desktop_entry_raw_exec(
                        &app.name,
                        &app.description,
                        &exec_line,
                        &icon_name_or_path,
                        &app.category,
                        false,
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
                let desktop_exec = find_desktop_exec_basename(&staged_unpack);
                let Some(staged_primary) =
                    select_primary_binary_smart(&bins, &app.repo, desktop_exec.as_deref())
                else {
                    return Err(anyhow!(
                        "В архиве {} нет готового исполняемого Linux-файла для этой архитектуры. Используйте AppImage/Flatpak или инструкцию из README",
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
                        &icon_name_or_path,
                        &app.category,
                        terminal_mode(&app.full_name()).is_some(),
                    );
                    desktop_spec = Some((desk, content));
                }
            }
            AssetKind::Binary => {
                if !is_elf_executable(downloaded_file) {
                    return Err(anyhow!(
                        "Файл '{}' не является валидным Linux ELF-бинарником для текущей архитектуры",
                        ranked.asset.name
                    ));
                }
                let clean_name = sanitize_filename(&ranked.asset.name);
                let staged_file = stage_root.join(&clean_name);
                move_or_copy(downloaded_file, &staged_file)?;
                fs::set_permissions(&staged_file, fs::Permissions::from_mode(0o755))?;
                final_exec_path = app_dir.join(&clean_name);
                tracked_files.push(final_exec_path.to_string_lossy().to_string());

                if cfg.symlink_cli_binaries {
                    let link_name = clean_binary_name(&app.repo);
                    let link_path = self.paths.bin_dir.join(link_name);
                    symlink_spec = Some((link_path, final_exec_path.clone()));
                }
            }
            AssetKind::ArchPackage | AssetKind::DebPackage | AssetKind::RpmPackage => {
                return Err(anyhow!(
                    "Системные пакеты устанавливаются через системный пакетный менеджер"
                ));
            }
            _ => {
                return Err(anyhow!(
                    "Формат '{}' не поддерживается для автоматической установки на Linux",
                    ranked.asset.name
                ));
            }
        }

        // Check cancellation before committing anything to disk or SQLite
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = fs::remove_file(downloaded_file);
            return Err(anyhow!("Установка отменена пользователем"));
        }

        // Phase 2: Pre-flight symlink ownership check BEFORE touching anything on disk
        let prev_symlink_target = if let Some((ref link_path, _)) = symlink_spec {
            ensure_safe_symlink_slot(link_path, &self.paths.apps_root, app_dir, &old_files)?
        } else {
            None
        };

        let prev_desktop_bytes = if let Some((ref desk_path, _)) = desktop_spec {
            fs::read(desk_path).ok()
        } else {
            None
        };
        let prev_icon_bytes = icon_spec
            .as_ref()
            .and_then(|(icon_path, _)| fs::read(icon_path).ok());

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
            fs::rename(app_dir, &backup_dir)
                .context("не удалось создать бэкап предыдущей версии")?;
        }

        let commit_res: Result<InstalledApp> = (|| {
            fs::rename(&stage_root, app_dir)
                .context("не удалось перенести подготовленные файлы приложения")?;

            if let Some((ref link_path, ref target_path)) = symlink_spec {
                replace_symlink_atomic(target_path, link_path)?;
            }
            if let Some((ref icon_path, ref png_bytes)) = icon_spec {
                write_file_atomic(icon_path, png_bytes)?;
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
                let mut installed = installed;
                if backup_dir.exists() {
                    let _ = fs::remove_dir_all(&backup_dir);
                }
                let mut pending_fp_refs: Vec<String> = Vec::new();
                for old_file in &old_files {
                    if let Some(fp_ref) = old_file.strip_prefix("flatpak-cleanup:") {
                        if !pending_fp_refs.iter().any(|r| r == fp_ref) {
                            pending_fp_refs.push(fp_ref.to_string());
                        }
                        continue;
                    }
                    if !installed.files.iter().any(|nf| nf == old_file)
                        && let Err(err) = remove_owned_path_safe(
                            Path::new(old_file),
                            &self.paths.apps_root,
                            &self.paths.applications_dir,
                            &self.paths.icons_dir,
                            &self.paths.bin_dir,
                        )
                    {
                        tracing::warn!("Не удалось удалить устаревший файл {old_file}: {err}");
                    }
                }
                // Clean up an empty legacy app directory or previous Flatpak after format switch
                if let Some(ref prev) = old {
                    if let Some(fp_ref) = prev.exec_path.strip_prefix("flatpak:") {
                        if !pending_fp_refs.iter().any(|r| r == fp_ref) {
                            pending_fp_refs.push(fp_ref.to_string());
                        }
                    } else if let Some(old_dir) =
                        app_dir_from_exec(&prev.exec_path, &self.paths.apps_root)
                        && old_dir != app_dir
                        && old_dir.exists()
                    {
                        let _ = fs::remove_dir(&old_dir);
                    }
                }
                let mut still_pending_fp = Vec::new();
                for fp_ref in pending_fp_refs {
                    match uninstall_flatpak_ref_sync(&fp_ref) {
                        Ok(()) => {}
                        Err(err) => {
                            tracing::warn!(
                                "Не удалось удалить прежний Flatpak {fp_ref} при смене формата: {err}"
                            );
                            still_pending_fp.push(format!("flatpak-cleanup:{fp_ref}"));
                        }
                    }
                }
                if !still_pending_fp.is_empty() {
                    installed.files.extend(still_pending_fp);
                    if let Err(err) = self.db.upsert_installed(&installed) {
                        tracing::warn!(
                            "Не удалось сохранить отложенный Flatpak-ref для повторного удаления: {err}"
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
                if let Some((ref icon_path, _)) = icon_spec {
                    if let Some(ref prev_bytes) = prev_icon_bytes {
                        let _ = write_file_atomic(icon_path, prev_bytes);
                    } else if icon_path.exists() {
                        let _ = fs::remove_file(icon_path);
                    }
                }
                Err(err)
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[allow(clippy::too_many_arguments)]
    fn install_downloaded_file_macos(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
        icon_bytes: Option<&[u8]>,
        cancel: Option<&CancellationToken>,
        old: Option<InstalledApp>,
        old_files: Vec<String>,
    ) -> Result<InstallOutcome> {
        let host_arch = crate::asset_ranker::SystemArch::from_str_arch(std::env::consts::ARCH);
        let slug = app_slug(&app.owner, &app.repo, "-");
        let tag = unique_temp_tag();
        let stage_root = self.paths.apps_root.join(format!(".tx-stage-{slug}-{tag}"));
        fs::create_dir_all(&stage_root)?;
        let _stage_guard = DirCleanupGuard(stage_root.clone());

        let icon_spec = prepare_app_icon_png(&self.paths.icons_dir, &slug, icon_bytes);
        let mut tracked_files: Vec<String> = Vec::new();
        if let Some((ref icon_path, _)) = icon_spec {
            tracked_files.push(icon_path.to_string_lossy().to_string());
        }

        let mut bundle_spec: Option<(PathBuf, String)> = None; // (staged_app, bundle_name)
        let mut cli_exec_rel: Option<(PathBuf, String)> = None; // (final_exec_path, unpack_or_file_tracked)
        let mut symlink_spec: Option<(PathBuf, PathBuf)> = None;

        match ranked.kind {
            AssetKind::MacDmg => {
                let mount_dir = self
                    .paths
                    .apps_root
                    .join(format!(".dmg-mount-{slug}-{tag}"));
                let _mount_dir_guard = EmptyDirCleanupGuard(mount_dir.clone());
                let mount_guard =
                    crate::platform::macos::mount_dmg_readonly(downloaded_file, &mount_dir)?;
                let Some(src_app) = crate::platform::macos::find_app_bundle(&mount_dir, &app.repo)
                else {
                    if crate::platform::macos::find_pkg_in_dir(&mount_dir).is_some() {
                        drop(mount_guard);
                        let downloads_dir = dirs::download_dir().unwrap_or_else(|| {
                            dirs::home_dir()
                                .unwrap_or_else(|| PathBuf::from("."))
                                .join("Downloads")
                        });
                        fs::create_dir_all(&downloads_dir)?;
                        let clean_name = sanitize_filename(&ranked.asset.name);
                        let part_path =
                            downloads_dir.join(format!("{clean_name}.{}.part", unique_temp_tag()));
                        if let Err(err) = fs::copy(downloaded_file, &part_path) {
                            let _ = fs::remove_file(&part_path);
                            return Err(err.into());
                        }
                        let saved_path = commit_part_file_without_overwrite(
                            &part_path,
                            &downloads_dir,
                            &clean_name,
                        )?;
                        let hint_cmd = format!("open {}", shell_quote(&saved_path));
                        return Ok(InstallOutcome::DownloadedWithHint {
                            path: saved_path,
                            hint_cmd,
                        });
                    }
                    return Err(anyhow!(
                        "В образе DMG '{}' не найден пакет .app или установщик .pkg",
                        ranked.asset.name
                    ));
                };
                let bundle_name = sanitize_app_bundle_name(
                    &src_app
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default(),
                    &app.repo,
                );
                let staged_app = stage_root.join(&bundle_name);
                if staged_app.exists() {
                    let _ = fs::remove_dir_all(&staged_app);
                }
                crate::platform::macos::copy_app_bundle_ditto(&src_app, &staged_app)?;
                drop(mount_guard);
                bundle_spec = Some((staged_app, bundle_name));
            }
            AssetKind::Archive => {
                let unpack_rel = format!("unpacked-{}", sanitize_slug(version));
                let staged_unpack = stage_root.join(&unpack_rel);
                fs::create_dir_all(&staged_unpack)?;
                extract_archive_safe(downloaded_file, &staged_unpack)?;

                if let Some(found_app) =
                    crate::platform::macos::find_app_bundle(&staged_unpack, &app.repo)
                {
                    let bundle_name = sanitize_app_bundle_name(
                        &found_app
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        &app.repo,
                    );
                    bundle_spec = Some((found_app, bundle_name));
                } else {
                    let bins =
                        crate::platform::macos::find_macho_executables(&staged_unpack, host_arch);
                    let Some(staged_primary) = select_primary_binary(&bins, &app.repo) else {
                        return Err(anyhow!(
                            "В архиве {} нет готового исполняемого файла macOS (.app или Mach-O) для этой архитектуры",
                            ranked.asset.name
                        ));
                    };
                    crate::platform::set_executable_mode(&staged_primary, 0o755)?;
                    let rel_primary = staged_primary
                        .strip_prefix(&stage_root)
                        .context("ошибка вычисления относительного пути бинарника")?;
                    let final_exec = app_dir.join(rel_primary);
                    if cfg.symlink_cli_binaries {
                        let bin_name = final_exec
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| app.repo.clone());
                        symlink_spec = Some((
                            self.paths.bin_dir.join(sanitize_filename(&bin_name)),
                            final_exec.clone(),
                        ));
                    }
                    cli_exec_rel = Some((
                        final_exec,
                        app_dir.join(&unpack_rel).to_string_lossy().to_string(),
                    ));
                }
            }
            AssetKind::Binary => {
                if !crate::platform::is_macho_executable(downloaded_file, host_arch) {
                    return Err(anyhow!(
                        "Файл '{}' не является валидным macOS Mach-O бинарником для текущей архитектуры",
                        ranked.asset.name
                    ));
                }
                let clean_name = sanitize_filename(&ranked.asset.name);
                let staged_file = stage_root.join(&clean_name);
                move_or_copy(downloaded_file, &staged_file)?;
                crate::platform::set_executable_mode(&staged_file, 0o755)?;
                let final_exec = app_dir.join(&clean_name);
                if cfg.symlink_cli_binaries {
                    let link_path = self.paths.bin_dir.join(clean_binary_name(&app.repo));
                    symlink_spec = Some((link_path, final_exec.clone()));
                }
                cli_exec_rel = Some((final_exec.clone(), final_exec.to_string_lossy().to_string()));
            }
            AssetKind::MacPkg
            | AssetKind::WinInstaller
            | AssetKind::ArchPackage
            | AssetKind::DebPackage
            | AssetKind::RpmPackage => {
                return Err(anyhow!(
                    "Пакет устанавливается вручную через системный установщик"
                ));
            }
            _ => {
                return Err(anyhow!(
                    "Формат '{}' не поддерживается для автоматической установки на macOS",
                    ranked.asset.name
                ));
            }
        }

        if let Some((ref staged_app, ref bundle_name)) = bundle_spec
            && crate::platform::macos::app_bundle_executable(staged_app, host_arch).is_none()
        {
            return Err(anyhow!(
                "В приложении '{bundle_name}' не найден совместимый исполняемый файл Mach-O для {}",
                std::env::consts::ARCH
            ));
        }

        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = fs::remove_file(downloaded_file);
            return Err(anyhow!("Установка отменена пользователем"));
        }

        let prev_icon_bytes = icon_spec
            .as_ref()
            .and_then(|(icon_path, _)| fs::read(icon_path).ok());

        if let Some((staged_app, bundle_name)) = bundle_spec {
            let (bundle_parent, stage_parent) = if cfg.create_desktop_entry {
                (
                    self.paths.applications_dir.as_path(),
                    self.paths.applications_dir.as_path(),
                )
            } else {
                (app_dir, self.paths.apps_root.as_path())
            };
            let final_app_path = bundle_parent.join(&bundle_name);
            let exists = fs::symlink_metadata(&final_app_path).is_ok();
            let owned_by_self = old_files
                .iter()
                .any(|f| paths_equal_host(Path::new(f), &final_app_path))
                || old
                    .as_ref()
                    .is_some_and(|o| paths_equal_host(Path::new(&o.exec_path), &final_app_path));
            let owned_by_other = self
                .db
                .list_installed()
                .context(
                    "не удалось прочитать список установленных приложений для проверки конфликта .app",
                )?
                .iter()
                .any(|other| {
                    !other.full_name.eq_ignore_ascii_case(&app.full_name())
                        && (paths_equal_host(Path::new(&other.exec_path), &final_app_path)
                            || other
                                .files
                                .iter()
                                .any(|f| paths_equal_host(Path::new(f), &final_app_path)))
                });
            if exists && (!owned_by_self || owned_by_other) {
                return Err(anyhow!(
                    "Конфликт: '{}' уже существует и не принадлежит этому приложению GitShelf",
                    final_app_path.display()
                ));
            }
            tracked_files.push(final_app_path.to_string_lossy().to_string());
            let desktop_path = if cfg.create_desktop_entry {
                final_app_path.to_string_lossy().to_string()
            } else {
                String::new()
            };

            let tmp_app = stage_parent.join(format!(".tx-app-stage-{slug}-{tag}"));
            let backup_app = stage_parent.join(format!(".tx-app-backup-{slug}-{tag}"));
            let _tmp_guard = DirCleanupGuard(tmp_app.clone());
            move_dir_to_applications_stage(&staged_app, &tmp_app)?;

            let created_app_dir = !cfg.create_desktop_entry && !app_dir.exists();
            if exists {
                fs::rename(&final_app_path, &backup_app)
                    .context("не удалось создать бэкап предыдущего .app")?;
            }

            let commit_res: Result<InstalledApp> = (|| {
                if !cfg.create_desktop_entry {
                    fs::create_dir_all(app_dir).context("не удалось создать каталог приложения")?;
                }
                fs::rename(&tmp_app, &final_app_path)
                    .context("не удалось перенести .app в каталог приложений")?;
                if let Some((ref icon_path, ref png_bytes)) = icon_spec {
                    write_file_atomic(icon_path, png_bytes)?;
                }
                let installed = InstalledApp {
                    full_name: app.full_name(),
                    name: app.name.clone(),
                    version: version.to_string(),
                    asset_id: ranked.asset.id,
                    asset_name: ranked.asset.name.clone(),
                    install_kind: ranked.kind.label().to_string(),
                    exec_path: final_app_path.to_string_lossy().to_string(),
                    desktop_path,
                    files: tracked_files.clone(),
                    installed_at: chrono::Utc::now().to_rfc3339(),
                    latest_available: version.to_string(),
                    description: app.description.clone(),
                    avatar_url: app.effective_avatar_url(),
                };
                self.db.upsert_installed(&installed)?;
                Ok(installed)
            })();

            return match commit_res {
                Ok(installed) => {
                    if backup_app.exists() {
                        let _ = fs::remove_dir_all(&backup_app);
                    }
                    self.cleanup_obsolete_files_after_commit(
                        &installed,
                        old.as_ref(),
                        &old_files,
                        app_dir,
                    );
                    Ok(InstallOutcome::Installed(Box::new(installed)))
                }
                Err(err) => {
                    if final_app_path.exists() {
                        let _ = fs::remove_dir_all(&final_app_path);
                    }
                    if exists && backup_app.exists() {
                        let _ = fs::rename(&backup_app, &final_app_path);
                    }
                    if created_app_dir {
                        let _ = fs::remove_dir(app_dir);
                    }
                    if let Some((ref icon_path, _)) = icon_spec {
                        if let Some(ref prev_bytes) = prev_icon_bytes {
                            let _ = write_file_atomic(icon_path, prev_bytes);
                        } else if icon_path.exists() {
                            let _ = fs::remove_file(icon_path);
                        }
                    }
                    Err(err)
                }
            };
        }

        let (final_exec_path, primary_tracked) =
            cli_exec_rel.ok_or_else(|| anyhow!("Не удалось определить исполняемый файл"))?;
        tracked_files.push(primary_tracked);

        let prev_symlink_target = if let Some((ref link_path, _)) = symlink_spec {
            ensure_safe_symlink_slot(link_path, &self.paths.apps_root, app_dir, &old_files)?
        } else {
            None
        };
        if let Some((ref link_path, _)) = symlink_spec {
            tracked_files.push(link_path.to_string_lossy().to_string());
        }

        let backup_dir = self
            .paths
            .apps_root
            .join(format!(".tx-backup-{slug}-{tag}"));
        let had_existing_app_dir = app_dir.exists();
        if had_existing_app_dir {
            fs::rename(app_dir, &backup_dir)
                .context("не удалось создать бэкап предыдущей версии")?;
        }

        let commit_res: Result<InstalledApp> = (|| {
            fs::rename(&stage_root, app_dir)
                .context("не удалось перенести подготовленные файлы приложения")?;
            if let Some((ref link_path, ref target_path)) = symlink_spec {
                replace_symlink_atomic(target_path, link_path)?;
            }
            if let Some((ref icon_path, ref png_bytes)) = icon_spec {
                write_file_atomic(icon_path, png_bytes)?;
            }
            let installed = InstalledApp {
                full_name: app.full_name(),
                name: app.name.clone(),
                version: version.to_string(),
                asset_id: ranked.asset.id,
                asset_name: ranked.asset.name.clone(),
                install_kind: ranked.kind.label().to_string(),
                exec_path: final_exec_path.to_string_lossy().to_string(),
                desktop_path: String::new(),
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
                if backup_dir.exists() {
                    let _ = fs::remove_dir_all(&backup_dir);
                }
                self.cleanup_obsolete_files_after_commit(
                    &installed,
                    old.as_ref(),
                    &old_files,
                    app_dir,
                );
                Ok(InstallOutcome::Installed(Box::new(installed)))
            }
            Err(err) => {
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
                if let Some((ref icon_path, _)) = icon_spec {
                    if let Some(ref prev_bytes) = prev_icon_bytes {
                        let _ = write_file_atomic(icon_path, prev_bytes);
                    } else if icon_path.exists() {
                        let _ = fs::remove_file(icon_path);
                    }
                }
                Err(err)
            }
        }
    }

    #[cfg(target_os = "windows")]
    #[allow(clippy::too_many_arguments)]
    fn install_downloaded_file_windows(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        app_dir: &Path,
        cfg: &InstallConfig,
        icon_bytes: Option<&[u8]>,
        cancel: Option<&CancellationToken>,
        old: Option<InstalledApp>,
        old_files: Vec<String>,
    ) -> Result<InstallOutcome> {
        use crate::platform::PeSubsystem;
        use crate::platform::windows::format_windows_io_error;

        let host_arch = crate::asset_ranker::SystemArch::from_str_arch(std::env::consts::ARCH);
        let slug = app_slug(&app.owner, &app.repo, "-");
        let tag = unique_temp_tag();
        let stage_root = self.paths.apps_root.join(format!(".tx-stage-{slug}-{tag}"));
        fs::create_dir_all(&stage_root)?;
        let _stage_guard = DirCleanupGuard(stage_root.clone());

        let icon_spec = prepare_app_icon_png(&self.paths.icons_dir, &slug, icon_bytes);
        let mut tracked_files: Vec<String> = Vec::new();
        if let Some((ref icon_path, _)) = icon_spec {
            tracked_files.push(icon_path.to_string_lossy().to_string());
        }

        let (final_exec_path, subsystem) = match ranked.kind {
            AssetKind::Archive => {
                let unpack_rel = format!("unpacked-{}", sanitize_slug(version));
                let staged_unpack = stage_root.join(&unpack_rel);
                fs::create_dir_all(&staged_unpack)?;
                extract_archive_safe(downloaded_file, &staged_unpack)?;

                let bins = crate::platform::windows::find_pe_executables(&staged_unpack, host_arch);
                let Some((staged_primary, sub)) = select_primary_pe_executable(&bins, &app.repo)
                else {
                    return Err(anyhow!(
                        "В архиве {} нет готового исполняемого Windows-файла (.exe) для этой архитектуры",
                        ranked.asset.name
                    ));
                };
                let rel_primary = staged_primary
                    .strip_prefix(&stage_root)
                    .context("ошибка вычисления относительного пути бинарника")?;
                tracked_files.push(app_dir.join(&unpack_rel).to_string_lossy().to_string());
                (app_dir.join(rel_primary), sub)
            }
            AssetKind::Binary => {
                let Some(sub @ (PeSubsystem::Gui | PeSubsystem::Console)) =
                    crate::platform::inspect_pe_executable(downloaded_file, host_arch)
                else {
                    return Err(anyhow!(
                        "Файл '{}' не является валидным Windows PE-исполняемым файлом для текущей архитектуры",
                        ranked.asset.name
                    ));
                };
                let mut clean_name = sanitize_filename(&ranked.asset.name);
                if !clean_name.to_ascii_lowercase().ends_with(".exe") {
                    clean_name.push_str(".exe");
                }
                let staged_file = stage_root.join(&clean_name);
                move_or_copy(downloaded_file, &staged_file)?;
                let final_exec = app_dir.join(&clean_name);
                tracked_files.push(final_exec.to_string_lossy().to_string());
                (final_exec, sub)
            }
            AssetKind::WinInstaller
            | AssetKind::MacPkg
            | AssetKind::ArchPackage
            | AssetKind::DebPackage
            | AssetKind::RpmPackage => {
                return Err(anyhow!(
                    "Пакет устанавливается вручную через системный установщик"
                ));
            }
            _ => {
                return Err(anyhow!(
                    "Формат '{}' не поддерживается для автоматической установки на Windows",
                    ranked.asset.name
                ));
            }
        };

        let mut shim_spec: Option<(PathBuf, String)> = None;
        let mut lnk_spec: Option<(PathBuf, String)> = None;
        match subsystem {
            PeSubsystem::Gui => {
                if cfg.create_desktop_entry {
                    let lnk_name = format!(
                        "{}.lnk",
                        sanitize_windows_shortcut_name(&app.name, &app.repo)
                    );
                    let lnk_path = self.paths.applications_dir.join(lnk_name);
                    let desc = app.description.replace(['\r', '\n'], " ");
                    lnk_spec = Some((lnk_path, desc));
                }
            }
            PeSubsystem::Console => {
                if cfg.symlink_cli_binaries {
                    let shim_path = self.paths.bin_dir.join(windows_shim_filename(
                        ranked.kind,
                        &final_exec_path,
                        &app.repo,
                    ));
                    let content = crate::platform::format_windows_cmd_shim(&final_exec_path);
                    shim_spec = Some((shim_path, content));
                }
            }
            PeSubsystem::Other => {}
        }

        if cancel.is_some_and(CancellationToken::is_cancelled) {
            let _ = fs::remove_file(downloaded_file);
            return Err(anyhow!("Установка отменена пользователем"));
        }

        let other_apps: Vec<InstalledApp> = self
            .db
            .list_installed()
            .context(
                "не удалось прочитать список установленных приложений для проверки конфликтов shim/ярлыков",
            )?
            .into_iter()
            .filter(|other| !other.full_name.eq_ignore_ascii_case(&app.full_name()))
            .collect();
        let prev_shim_content = if let Some((ref shim_path, _)) = shim_spec {
            let prev = ensure_safe_windows_shim_slot(shim_path, &old_files)?;
            if other_apps.iter().any(|o| {
                o.files
                    .iter()
                    .any(|f| paths_equal_host(Path::new(f), shim_path))
            }) {
                return Err(anyhow!(
                    "Конфликт: shim '{}' уже используется другим установленным приложением GitShelf",
                    shim_path.display()
                ));
            }
            prev
        } else {
            None
        };
        let prev_lnk_bytes = if let Some((ref lnk_path, _)) = lnk_spec {
            let exists = fs::symlink_metadata(lnk_path).is_ok();
            let owned_by_self = old_files
                .iter()
                .any(|f| paths_equal_host(Path::new(f), lnk_path))
                || old
                    .as_ref()
                    .is_some_and(|o| paths_equal_host(Path::new(&o.desktop_path), lnk_path));
            let owned_by_other = other_apps.iter().any(|o| {
                paths_equal_host(Path::new(&o.desktop_path), lnk_path)
                    || o.files
                        .iter()
                        .any(|f| paths_equal_host(Path::new(f), lnk_path))
            });
            if exists && (!owned_by_self || owned_by_other) {
                return Err(anyhow!(
                    "Конфликт: ярлык '{}' уже существует и не принадлежит этому приложению GitShelf",
                    lnk_path.display()
                ));
            }
            if exists {
                Some(fs::read(lnk_path).map_err(|e| {
                    format_windows_io_error("не удалось прочитать существующий ярлык", e)
                })?)
            } else {
                None
            }
        } else {
            None
        };
        let prev_icon_bytes = icon_spec
            .as_ref()
            .and_then(|(icon_path, _)| fs::read(icon_path).ok());

        if let Some((ref shim_path, _)) = shim_spec {
            tracked_files.push(shim_path.to_string_lossy().to_string());
        }
        let desktop_path = if let Some((ref lnk_path, _)) = lnk_spec {
            let s = lnk_path.to_string_lossy().to_string();
            tracked_files.push(s.clone());
            s
        } else {
            String::new()
        };

        let backup_dir = self
            .paths
            .apps_root
            .join(format!(".tx-backup-{slug}-{tag}"));
        let had_existing_app_dir = app_dir.exists();
        if had_existing_app_dir {
            fs::rename(app_dir, &backup_dir).map_err(|e| {
                format_windows_io_error("не удалось создать бэкап предыдущей версии", e)
            })?;
        }

        let commit_res: Result<InstalledApp> = (|| {
            fs::rename(&stage_root, app_dir).map_err(|e| {
                format_windows_io_error("не удалось перенести подготовленные файлы приложения", e)
            })?;
            if let Some((ref shim_path, ref content)) = shim_spec {
                write_file_atomic_io(shim_path, content.as_bytes())
                    .map_err(|e| format_windows_io_error("не удалось записать .cmd shim", e))?;
            }
            if let Some((ref lnk_path, ref desc)) = lnk_spec {
                crate::platform::windows::create_start_menu_shortcut(
                    lnk_path,
                    &final_exec_path,
                    desc,
                )?;
            }
            if let Some((ref icon_path, ref png_bytes)) = icon_spec {
                write_file_atomic_io(icon_path, png_bytes)
                    .map_err(|e| format_windows_io_error("не удалось записать иконку", e))?;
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
                if backup_dir.exists() {
                    let _ = fs::remove_dir_all(&backup_dir);
                }
                self.cleanup_obsolete_files_after_commit(
                    &installed,
                    old.as_ref(),
                    &old_files,
                    app_dir,
                );
                Ok(InstallOutcome::Installed(Box::new(installed)))
            }
            Err(err) => {
                if app_dir.exists() {
                    let _ = fs::remove_dir_all(app_dir);
                }
                if had_existing_app_dir && backup_dir.exists() {
                    let _ = fs::rename(&backup_dir, app_dir);
                }
                if let Some((ref shim_path, _)) = shim_spec {
                    if let Some(ref prev_content) = prev_shim_content {
                        let _ = write_file_atomic(shim_path, prev_content.as_bytes());
                    } else if shim_path.exists() {
                        let _ = fs::remove_file(shim_path);
                    }
                }
                if let Some((ref lnk_path, _)) = lnk_spec {
                    if let Some(ref prev_bytes) = prev_lnk_bytes {
                        let _ = write_file_atomic(lnk_path, prev_bytes);
                    } else if lnk_path.exists() {
                        let _ = fs::remove_file(lnk_path);
                    }
                }
                if let Some((ref icon_path, _)) = icon_spec {
                    if let Some(ref prev_bytes) = prev_icon_bytes {
                        let _ = write_file_atomic(icon_path, prev_bytes);
                    } else if icon_path.exists() {
                        let _ = fs::remove_file(icon_path);
                    }
                }
                Err(err)
            }
        }
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    fn cleanup_obsolete_files_after_commit(
        &self,
        installed: &InstalledApp,
        old: Option<&InstalledApp>,
        old_files: &[String],
        app_dir: &Path,
    ) {
        for old_file in old_files {
            if !installed
                .files
                .iter()
                .any(|nf| paths_equal_host(Path::new(nf), Path::new(old_file)))
                && let Err(err) = remove_owned_path_safe(
                    Path::new(old_file),
                    &self.paths.apps_root,
                    &self.paths.applications_dir,
                    &self.paths.icons_dir,
                    &self.paths.bin_dir,
                )
            {
                tracing::warn!("Не удалось удалить устаревший файл {old_file}: {err}");
            }
        }
        if let Some(prev) = old
            && let Some(old_dir) = app_dir_from_exec(&prev.exec_path, &self.paths.apps_root)
            && !paths_equal_host(&old_dir, app_dir)
            && old_dir.exists()
        {
            let _ = fs::remove_dir(&old_dir);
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
            if app.owner == crate::sources::FLATHUB
                && (spec.name != app.repo || spec.branch.as_deref() != Some("stable"))
            {
                return Err(anyhow!(
                    "Идентификатор или ветка Flatpak не совпадает с карточкой Flathub"
                ));
            }
            match spec.branch {
                Some(b) => format!("{}//{b}", spec.name),
                None => spec.name,
            }
        };

        if app.owner == crate::sources::FLATHUB
            && self.db.get_installed(&app.full_name())?.is_some()
        {
            run_flatpak_install(
                std::process::Command::new("flatpak").args(["update", "--user", "-y", &query_ref]),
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
        let prev = self.db.get_installed(&app.full_name()).ok().flatten();
        self.db.upsert_installed(&installed)?;
        if let Some(ref old) = prev
            && !old.exec_path.starts_with("flatpak:")
        {
            self.cleanup_managed_installation(old);
        }
        Ok(installed)
    }

    fn cleanup_managed_installation(&self, old: &InstalledApp) {
        let other_apps: Option<Vec<InstalledApp>> = self.db.list_installed().ok().map(|list| {
            list.into_iter()
                .filter(|a| !a.full_name.eq_ignore_ascii_case(&old.full_name))
                .collect()
        });
        let path_used_by_other = |p: &Path| -> bool {
            other_apps.as_ref().is_none_or(|others| {
                others.iter().any(|other| {
                    Path::new(&other.exec_path) == p
                        || other.files.iter().any(|f| Path::new(f) == p)
                })
            })
        };

        for old_file in &old.files {
            if let Some(fp_ref) = old_file.strip_prefix("flatpak-cleanup:") {
                if let Err(err) = uninstall_flatpak_ref_sync(fp_ref) {
                    tracing::warn!("Не удалось удалить прежний Flatpak {fp_ref}: {err}");
                }
                continue;
            }
            let p = Path::new(old_file);
            if path_used_by_other(p) {
                continue;
            }
            if let Err(err) = remove_owned_path_safe(
                p,
                &self.paths.apps_root,
                &self.paths.applications_dir,
                &self.paths.icons_dir,
                &self.paths.bin_dir,
            ) {
                tracing::warn!(
                    "Не удалось удалить прежний файл {old_file} при смене формата: {err}"
                );
            }
        }
        if let Some(old_dir) = app_dir_from_exec(&old.exec_path, &self.paths.apps_root)
            && old_dir.exists()
        {
            let shared_with_other = other_apps.as_ref().is_none_or(|others| {
                others.iter().any(|other| {
                    Path::new(&other.exec_path).starts_with(&old_dir)
                        || other
                            .files
                            .iter()
                            .any(|f| Path::new(f).starts_with(&old_dir))
                })
            });
            if shared_with_other {
                // Only remove the directory if it is completely empty so other apps
                // sharing a legacy directory never lose their files.
                let _ = fs::remove_dir(&old_dir);
            } else {
                let _ = fs::remove_dir_all(&old_dir);
            }
        }
        refresh_desktop_db(&self.paths.applications_dir);
    }

    async fn install_flatpak_async(
        &self,
        app: &AppSummary,
        version: &str,
        ranked: &RankedAsset,
        downloaded_file: &Path,
        cancel: &CancellationToken,
    ) -> Result<InstalledApp> {
        let bundle = ranked.asset.name.to_lowercase().ends_with(".flatpak");
        let dl_path = downloaded_file.to_path_buf();
        let owner = app.owner.clone();
        let repo = app.repo.clone();
        let query_ref = tokio::task::spawn_blocking(move || -> Result<String> {
            if bundle {
                crate::flatpak::bundle_ref(&dl_path)
            } else {
                let spec = parse_flatpakref(&fs::read_to_string(&dl_path)?)?;
                if owner == crate::sources::FLATHUB
                    && (spec.name != repo || spec.branch.as_deref() != Some("stable"))
                {
                    return Err(anyhow!(
                        "Идентификатор или ветка Flatpak не совпадает с карточкой Flathub"
                    ));
                }
                Ok(match spec.branch {
                    Some(b) => format!("{}//{b}", spec.name),
                    None => spec.name,
                })
            }
        })
        .await
        .context("ошибка разбора метаданных Flatpak")??;

        let already_installed = self.db.get_installed(&app.full_name())?.is_some();
        if app.owner == crate::sources::FLATHUB && already_installed {
            run_flatpak_command_async(&["update", "--user", "-y", &query_ref], cancel).await?;
        } else {
            let dl_str = downloaded_file.to_string_lossy().to_string();
            run_flatpak_command_async(&["install", "--user", "-y", &dl_str], cancel).await?;
        }

        let info_out =
            run_flatpak_command_async(&["info", "--user", "--show-ref", &query_ref], cancel)
                .await
                .context("не удалось подтвердить установку через flatpak info")?;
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
        let me = self.clone();
        let db = self.db.clone();
        let inst_c = installed.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let prev = db.get_installed(&inst_c.full_name).ok().flatten();
            db.upsert_installed(&inst_c)?;
            if let Some(ref old) = prev
                && !old.exec_path.starts_with("flatpak:")
            {
                me.cleanup_managed_installation(old);
            }
            Ok(())
        })
        .await
        .context("ошибка сохранения в БД")??;
        Ok(installed)
    }

    pub async fn uninstall_async(&self, full_name: String) -> Result<()> {
        let me = self.clone();
        let Some(app) = tokio::task::spawn_blocking({
            let db = self.db.clone();
            let f = full_name.clone();
            move || db.get_installed(&f)
        })
        .await
        .context("db join error")??
        else {
            return Ok(());
        };

        if let Some(fp_ref) = app.exec_path.strip_prefix("flatpak:") {
            let cancel = CancellationToken::new();
            run_flatpak_command_async(&["uninstall", "--user", "-y", fp_ref], &cancel).await?;
            let db = self.db.clone();
            tokio::task::spawn_blocking(move || db.remove_installed(&full_name))
                .await
                .context("db join error")??;
            return Ok(());
        }

        tokio::task::spawn_blocking(move || me.uninstall(&full_name))
            .await
            .context("uninstall task join error")?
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

        let mut remaining_files = Vec::new();
        let mut removal_errors = Vec::new();
        for f in &app.files {
            if let Some(fp_ref) = f.strip_prefix("flatpak-cleanup:") {
                if let Err(err) = uninstall_flatpak_ref_sync(fp_ref) {
                    remaining_files.push(f.clone());
                    removal_errors.push(format!("flatpak {fp_ref}: {err}"));
                }
                continue;
            }
            if let Err(err) = remove_owned_path_safe(
                Path::new(f),
                &self.paths.apps_root,
                &self.paths.applications_dir,
                &self.paths.icons_dir,
                &self.paths.bin_dir,
            ) {
                remaining_files.push(f.clone());
                removal_errors.push(format!("{f}: {err}"));
            }
        }
        let other_apps: Vec<InstalledApp> = self
            .db
            .list_installed()
            .context(
                "не удалось прочитать список установленных приложений для проверки общих каталогов",
            )?
            .into_iter()
            .filter(|a| !a.full_name.eq_ignore_ascii_case(full_name))
            .collect();
        let mut candidate_dirs: Vec<PathBuf> = Vec::new();
        if let Some(actual_dir) = app_dir_from_exec(&app.exec_path, &self.paths.apps_root) {
            candidate_dirs.push(actual_dir);
        }
        if let Some((owner, repo)) = full_name.rsplit_once('/') {
            let hashed_dir = self.paths.apps_root.join(app_slug(owner, repo, "__"));
            if !candidate_dirs.contains(&hashed_dir) {
                candidate_dirs.push(hashed_dir);
            }
        }
        for dir in candidate_dirs {
            if !dir.exists() {
                continue;
            }
            let shared_with_other = other_apps.iter().any(|other| {
                Path::new(&other.exec_path).starts_with(&dir)
                    || other.files.iter().any(|f| Path::new(f).starts_with(&dir))
            });
            if shared_with_other {
                match fs::remove_dir(&dir) {
                    Ok(()) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                        ) => {}
                    Err(e) => removal_errors.push(format!("{}: {e}", dir.display())),
                }
            } else {
                match fs::remove_dir_all(&dir) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => removal_errors.push(format!("{}: {e}", dir.display())),
                }
            }
        }
        refresh_desktop_db(&self.paths.applications_dir);
        if !removal_errors.is_empty() {
            let mut updated = app.clone();
            updated.files = remaining_files;
            let _ = self.db.upsert_installed(&updated);
            return Err(anyhow!(
                "Не удалось полностью удалить файлы приложения (запись сохранена в БД): {}",
                removal_errors.join("; ")
            ));
        }
        self.db.remove_installed(full_name)?;
        Ok(())
    }

    pub fn launch_installed(&self, full_name: &str) -> Result<()> {
        let app = self
            .db
            .get_installed(full_name)?
            .ok_or_else(|| anyhow!("Приложение не установлено"))?;
        #[cfg(target_os = "macos")]
        {
            if app.exec_path.is_empty() || !Path::new(&app.exec_path).exists() {
                return Err(anyhow!("Исполняемый файл не найден: {}", app.exec_path));
            }
            let exec_path = Path::new(&app.exec_path);
            let mut child = if exec_path.is_dir()
                && exec_path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            {
                crate::platform::macos::launch_app_bundle(exec_path)?
            } else {
                let host_arch =
                    crate::asset_ranker::SystemArch::from_str_arch(std::env::consts::ARCH);
                if !crate::platform::is_macho_executable(exec_path, host_arch) {
                    return Err(anyhow!(
                        "Несовместимый файл. Переустановите приложение из macOS-сборки для {}",
                        std::env::consts::ARCH
                    ));
                }
                let hold = terminal_mode(&app.full_name).unwrap_or(true);
                crate::terminal::spawn_in_terminal(exec_path, hold)?
            };
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        #[cfg(target_os = "windows")]
        {
            use crate::platform::PeSubsystem;
            if app.exec_path.is_empty() || !Path::new(&app.exec_path).exists() {
                return Err(anyhow!("Исполняемый файл не найден: {}", app.exec_path));
            }
            let exec_path = Path::new(&app.exec_path);
            let host_arch = crate::asset_ranker::SystemArch::from_str_arch(std::env::consts::ARCH);
            let mut child = match crate::platform::inspect_pe_executable(exec_path, host_arch) {
                Some(PeSubsystem::Gui) => {
                    let mut cmd = std::process::Command::new(exec_path);
                    if let Some(parent) = exec_path.parent() {
                        cmd.current_dir(parent);
                    }
                    cmd.spawn()
                        .with_context(|| format!("не удалось запустить {}", app.exec_path))?
                }
                Some(PeSubsystem::Console) => {
                    let hold = terminal_mode(&app.full_name).unwrap_or(true);
                    crate::terminal::spawn_in_terminal(exec_path, hold)?
                }
                Some(PeSubsystem::Other) | None => {
                    return Err(anyhow!(
                        "Несовместимый файл. Переустановите приложение из Windows-сборки для {}",
                        std::env::consts::ARCH
                    ));
                }
            };
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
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
            if app.install_kind == AssetKind::Archive.label()
                && !is_elf_executable(Path::new(&app.exec_path))
            {
                return Err(anyhow!(
                    "Несовместимый файл. Переустановите приложение из Linux-сборки для {}",
                    std::env::consts::ARCH
                ));
            }
            let cli_mode = terminal_mode(&app.full_name).or_else(|| {
                if app.install_kind == AssetKind::Binary.label()
                    || (app.install_kind == AssetKind::Archive.label()
                        && app.desktop_path.is_empty())
                {
                    Some(true)
                } else {
                    None
                }
            });
            let mut command = if let Some(hold) = cli_mode {
                let mut cmd = crate::terminal::command(crate::terminal::find()?, hold)?;
                cmd.arg(&app.exec_path);
                cmd
            } else {
                let mut cmd = std::process::Command::new(&app.exec_path);
                if app.install_kind == AssetKind::AppImage.label() && !has_fuse2() {
                    cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1");
                }
                cmd
            };
            let mut child = command
                .spawn()
                .with_context(|| format!("не удалось запустить {}", app.exec_path))?;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ArchiveLimits {
    pub max_entries: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            max_file_bytes: 1024 * 1024 * 1024, // 1 GiB per file
            max_total_bytes: 2 * 1024 * 1024 * 1024, // 2 GiB total extracted
        }
    }
}

pub fn extract_archive_safe(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    extract_archive_safe_with_limits(archive_path, dest_dir, ArchiveLimits::default())
}

pub fn extract_archive_safe_with_limits(
    archive_path: &Path,
    dest_dir: &Path,
    limits: ArchiveLimits,
) -> Result<()> {
    let lower = archive_path
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    if lower.ends_with(".zip") {
        let file = File::open(archive_path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        if archive.len() > limits.max_entries {
            return Err(anyhow!(
                "Архив превышает лимит числа файлов ({} > {})",
                archive.len(),
                limits.max_entries
            ));
        }
        let mut total_written = 0u64;
        #[cfg(unix)]
        let mut created_links: Vec<PathBuf> = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let is_dir = entry.is_dir();
            let is_symlink = entry.is_symlink();
            let Some(rel) = sanitize_rel_path_allow_root_dir(Path::new(entry.name()), is_dir)?
            else {
                continue;
            };
            ensure_no_symlink_ancestors(dest_dir, &rel, true)?;
            let out_path = dest_dir.join(&rel);
            if is_symlink {
                let mut target_buf = Vec::new();
                copy_limited(
                    &mut entry,
                    &mut target_buf,
                    4096,
                    &mut total_written,
                    limits.max_total_bytes,
                )?;
                let target_str = std::str::from_utf8(&target_buf).map_err(|_| {
                    anyhow!("Некорректная кодировка цели симлинка: {}", rel.display())
                })?;
                crate::platform::validate_contained_symlink(dest_dir, &rel, Path::new(target_str))?;
                #[cfg(unix)]
                {
                    if let Some(parent) = out_path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    crate::platform::create_symlink_file(Path::new(target_str), &out_path)?;
                    created_links.push(out_path);
                }
            } else if is_dir {
                fs::create_dir_all(&out_path)?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_file = File::create(&out_path)?;
                copy_limited(
                    &mut entry,
                    &mut out_file,
                    limits.max_file_bytes,
                    &mut total_written,
                    limits.max_total_bytes,
                )?;
                if let Some(mode) = entry.unix_mode() {
                    let _ = crate::platform::set_executable_mode(&out_path, mode);
                }
            }
        }
        #[cfg(unix)]
        verify_extracted_symlinks(dest_dir, &created_links)?;
        return Ok(());
    }

    let file = File::open(archive_path)?;
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let dec = flate2::read::GzDecoder::new(file);
        unpack_tar_safe(tar::Archive::new(dec), dest_dir, limits)
    } else if lower.ends_with(".tar.xz") || lower.ends_with(".txz") {
        let dec = xz2::read::XzDecoder::new(file);
        unpack_tar_safe(tar::Archive::new(dec), dest_dir, limits)
    } else if lower.ends_with(".tar.zst") {
        let dec = zstd::stream::read::Decoder::new(file)?;
        unpack_tar_safe(tar::Archive::new(dec), dest_dir, limits)
    } else {
        Err(anyhow!("Неподдерживаемый формат архива: {lower}"))
    }
}

fn copy_limited<R: Read, W: io::Write>(
    reader: &mut R,
    writer: &mut W,
    max_file_bytes: u64,
    total_written: &mut u64,
    max_total_bytes: u64,
) -> Result<u64> {
    let mut buf = [0u8; 32 * 1024];
    let mut file_written = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = n as u64;
        file_written = file_written.saturating_add(chunk);
        if file_written > max_file_bytes {
            return Err(anyhow!(
                "Файл в архиве превышает лимит размера ({} байт)",
                max_file_bytes
            ));
        }
        *total_written = total_written.saturating_add(chunk);
        if *total_written > max_total_bytes {
            return Err(anyhow!(
                "Суммарный распакованный размер архива превышает лимит ({} байт)",
                max_total_bytes
            ));
        }
        writer.write_all(&buf[..n])?;
    }
    Ok(file_written)
}

fn ensure_no_symlink_ancestors(dest_dir: &Path, rel: &Path, check_leaf: bool) -> Result<()> {
    let mut cur = dest_dir.to_path_buf();
    let comps: Vec<Component<'_>> = rel.components().collect();
    let limit = if check_leaf {
        comps.len()
    } else {
        comps.len().saturating_sub(1)
    };
    for comp in &comps[..limit] {
        cur.push(comp.as_os_str());
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(anyhow!(
                    "Обнаружена небезопасная запись через симлинк в архиве (Zip-Slip): {}",
                    rel.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn verify_extracted_symlinks(dest_dir: &Path, created_links: &[PathBuf]) -> Result<()> {
    use std::collections::VecDeque;
    use std::ffi::OsString;

    enum Step {
        Parent,
        Normal(OsString),
    }

    fn push_target_front(target: &Path, pending: &mut VecDeque<Step>, link: &Path) -> Result<()> {
        let mut steps = Vec::new();
        for comp in target.components() {
            match comp {
                Component::CurDir => {}
                Component::ParentDir => steps.push(Step::Parent),
                Component::Normal(seg) => steps.push(Step::Normal(seg.to_os_string())),
                Component::RootDir | Component::Prefix(_) => {
                    return Err(anyhow!(
                        "Обнаружен абсолютный связанный симлинк в архиве (Zip-Slip): {}",
                        link.display()
                    ));
                }
            }
        }
        for step in steps.into_iter().rev() {
            pending.push_front(step);
        }
        Ok(())
    }

    const MAX_SYMLINK_HOPS: usize = 32;
    if created_links.is_empty() {
        return Ok(());
    }
    let canon_dest = fs::canonicalize(dest_dir)?;
    for link in created_links {
        let rel = link.strip_prefix(dest_dir).map_err(|_| {
            anyhow!(
                "Обнаружен симлинк вне каталога распаковки: {}",
                link.display()
            )
        })?;
        let mut cur_parts: Vec<OsString> = Vec::new();
        let mut pending: VecDeque<Step> = VecDeque::new();
        for comp in rel.components() {
            match comp {
                Component::CurDir => {}
                Component::ParentDir => pending.push_back(Step::Parent),
                Component::Normal(seg) => pending.push_back(Step::Normal(seg.to_os_string())),
                Component::RootDir | Component::Prefix(_) => {
                    return Err(anyhow!(
                        "Обнаружен небезопасный путь симлинка в архиве (Zip-Slip): {}",
                        link.display()
                    ));
                }
            }
        }
        let mut hops = 0usize;
        while let Some(step) = pending.pop_front() {
            match step {
                Step::Parent => {
                    if cur_parts.pop().is_none() {
                        return Err(anyhow!(
                            "Обнаружен небезопасный связанный симлинк в архиве (Zip-Slip): {}",
                            link.display()
                        ));
                    }
                }
                Step::Normal(seg) => {
                    let mut candidate = canon_dest.clone();
                    for part in &cur_parts {
                        candidate.push(part);
                    }
                    candidate.push(&seg);
                    match fs::symlink_metadata(&candidate) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            hops += 1;
                            if hops > MAX_SYMLINK_HOPS {
                                return Err(anyhow!(
                                    "Обнаружена циклическая цепочка симлинков в архиве: {}",
                                    link.display()
                                ));
                            }
                            let target = fs::read_link(&candidate)?;
                            if target.as_os_str().is_empty() {
                                return Err(anyhow!(
                                    "Обнаружен пустой связанный симлинк в архиве: {}",
                                    link.display()
                                ));
                            }
                            push_target_front(&target, &mut pending, link)?;
                        }
                        Ok(_) => cur_parts.push(seg),
                        Err(e) if e.kind() == io::ErrorKind::NotFound => cur_parts.push(seg),
                        Err(e) => return Err(e.into()),
                    }
                }
            }
        }
        if cur_parts.is_empty() {
            return Err(anyhow!(
                "Обнаружен небезопасный связанный симлинк в архиве (Zip-Slip): {}",
                link.display()
            ));
        }
    }
    Ok(())
}

fn unpack_tar_safe<R: Read>(
    mut archive: tar::Archive<R>,
    dest_dir: &Path,
    limits: ArchiveLimits,
) -> Result<()> {
    let mut entries_seen = 0usize;
    let mut total_written = 0u64;
    #[cfg(unix)]
    let mut created_links: Vec<PathBuf> = Vec::new();
    for entry_res in archive.entries()? {
        entries_seen += 1;
        if entries_seen > limits.max_entries {
            return Err(anyhow!(
                "Архив превышает лимит числа записей ({})",
                limits.max_entries
            ));
        }
        let mut entry = entry_res?;
        let path = entry.path()?.into_owned();
        let entry_type = entry.header().entry_type();
        let is_dir = entry_type.is_dir();
        let is_symlink = entry_type.is_symlink();
        let Some(rel) = sanitize_rel_path_allow_root_dir(&path, is_dir)? else {
            continue;
        };
        ensure_no_symlink_ancestors(dest_dir, &rel, true)?;
        let out_path = dest_dir.join(&rel);

        if is_symlink {
            let target = entry
                .link_name()?
                .ok_or_else(|| anyhow!("Пустая цель симлинка в архиве: {}", rel.display()))?
                .into_owned();
            crate::platform::validate_contained_symlink(dest_dir, &rel, &target)?;
            #[cfg(unix)]
            {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                crate::platform::create_symlink_file(&target, &out_path)?;
                created_links.push(out_path);
            }
        } else if is_dir {
            fs::create_dir_all(&out_path)?;
        } else if entry_type.is_file() {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)?;
            copy_limited(
                &mut entry,
                &mut out_file,
                limits.max_file_bytes,
                &mut total_written,
                limits.max_total_bytes,
            )?;
            if let Ok(mode) = entry.header().mode() {
                let _ = crate::platform::set_executable_mode(&out_path, mode);
            }
        }
    }
    #[cfg(unix)]
    verify_extracted_symlinks(dest_dir, &created_links)?;
    Ok(())
}

/// Rejects absolute paths and `..` parent traversal (Zip-Slip protection).
/// Allows an empty normalized path only for directory entries (such as `./` in tar archives).
fn sanitize_rel_path_allow_root_dir(path: &Path, is_dir: bool) -> Result<Option<PathBuf>> {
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
        if is_dir {
            return Ok(None);
        }
        return Err(anyhow!("Пустой путь в архиве"));
    }
    Ok(Some(clean))
}

/// Rejects absolute paths and `..` parent traversal (Zip-Slip protection).
pub fn sanitize_rel_path(path: &Path) -> Result<PathBuf> {
    sanitize_rel_path_allow_root_dir(path, false)?.ok_or_else(|| anyhow!("Пустой путь в архиве"))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn find_elf_executables(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk_dir_elf(dir, &mut found, 0);
    found
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn walk_dir_elf(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if !matches!(
                entry.file_name().to_str(),
                Some("node_modules" | "prebuilds" | ".git")
            ) {
                walk_dir_elf(&path, out, depth + 1);
            }
        } else if kind.is_file() && is_elf_executable(&path) {
            out.push(path);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn is_elf_executable(path: &Path) -> bool {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if name.contains(".so.")
        || [".node", ".so", ".a", ".o", ".dll", ".exe"]
            .iter()
            .any(|ext| name.ends_with(ext))
    {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 32];
    if file.read_exact(&mut header).is_err() || !header.starts_with(b"\x7fELF") {
        return false;
    }
    // Compare class, byte order and e_machine with the running Linux binary.
    static HOST: std::sync::OnceLock<Option<[u8; 20]>> = std::sync::OnceLock::new();
    let Some(host) = HOST.get_or_init(|| {
        let mut bytes = [0; 20];
        File::open("/proc/self/exe")
            .ok()?
            .read_exact(&mut bytes)
            .ok()?;
        Some(bytes)
    }) else {
        return false;
    };
    let entry_end = if header[4] == 2 { 32 } else { 28 };
    header[4..7] == host[4..7]
        && header[18..20] == host[18..20]
        && matches!(header[7], 0 | 3)
        && matches!(u16::from_ne_bytes([header[16], header[17]]), 2 | 3)
        && header[24..entry_end].iter().any(|b| *b != 0)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn is_helper_binary(path: &Path) -> bool {
    let lower_path = path.to_string_lossy().to_lowercase();
    if lower_path.contains("/libexec/") || lower_path.contains("/helpers/") {
        return true;
    }
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    matches!(
        name.as_str(),
        "chrome-sandbox"
            | "chrome_crashpad_handler"
            | "crashpad_handler"
            | "minidump-2-core"
            | "nacl_helper"
            | "nacl_helper_bootstrap"
            | "xdg-open"
            | "xdg-mime"
            | "xdg-settings"
            | "glxtest"
            | "vaapitest"
    )
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn select_primary_binary_smart(
    bins: &[PathBuf],
    repo_name: &str,
    desktop_exec: Option<&str>,
) -> Option<PathBuf> {
    let candidates: Vec<&PathBuf> = bins.iter().filter(|p| !is_helper_binary(p)).collect();
    if candidates.is_empty() {
        return None;
    }
    if let Some(exec_name) = desktop_exec {
        let mut matches = candidates.iter().filter(|p| {
            p.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case(exec_name))
        });
        if let Some(first) = matches.next()
            && matches.next().is_none()
        {
            return Some((*first).clone());
        }
    }
    let owned: Vec<PathBuf> = candidates.into_iter().cloned().collect();
    select_primary_binary(&owned, repo_name)
}

#[cfg(unix)]
fn select_primary_binary(bins: &[PathBuf], repo_name: &str) -> Option<PathBuf> {
    let target = match repo_name {
        "ripgrep" => "rg",
        "neovim" => "nvim",
        "fd" => "fd",
        name => name,
    };
    let mut matching = bins.iter().filter(|path| {
        path.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(target))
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

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn find_desktop_exec_basename(dir: &Path) -> Option<String> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().is_some_and(|e| e == "desktop") {
            if let Ok(content) = fs::read_to_string(&p) {
                for line in content.lines() {
                    if let Some(rest) = line.trim().strip_prefix("Exec=") {
                        let tok = rest
                            .trim()
                            .trim_matches('"')
                            .split_whitespace()
                            .next()
                            .unwrap_or("");
                        if let Some(base) = Path::new(tok).file_name() {
                            return Some(base.to_string_lossy().to_string());
                        }
                    }
                }
            }
        } else if p.is_dir()
            && let Some(found) = find_desktop_exec_basename(&p)
        {
            return Some(found);
        }
    }
    None
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn has_fuse2() -> bool {
    [
        "/usr/lib/libfuse.so.2",
        "/usr/lib64/libfuse.so.2",
        "/lib/x86_64-linux-gnu/libfuse.so.2",
        "/usr/lib/x86_64-linux-gnu/libfuse.so.2",
        "/usr/lib/aarch64-linux-gnu/libfuse.so.2",
    ]
    .iter()
    .any(|p| Path::new(p).exists())
}

fn move_or_copy(src: &Path, dst: &Path) -> Result<()> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst)?;
    Ok(())
}

fn prepare_app_icon_png(
    icons_dir: &Path,
    slug: &str,
    bytes: Option<&[u8]>,
) -> Option<(PathBuf, Vec<u8>)> {
    let raw = bytes?;
    let decoded = crate::image_cache::decode_image_bytes(raw, 128).ok()?;
    let img = image::RgbaImage::from_raw(decoded.width, decoded.height, decoded.bytes)?;
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut encoded, image::ImageFormat::Png)
        .ok()?;
    let out = icons_dir.join(format!("{slug}.png"));
    Some((out, encoded.into_inner()))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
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

// Keep one-shot CLI output visible. Interactive editors/TUIs close their own terminal.
fn terminal_mode(full_name: &str) -> Option<bool> {
    match full_name.to_ascii_lowercase().as_str() {
        "neovim/neovim"
        | "junegunn/fzf"
        | "helix-editor/helix"
        | "sxyazi/yazi"
        | "jesseduffield/lazygit"
        | "aristocratos/btop" => Some(false),
        "rtk-ai/rtk" | "burntsushi/ripgrep" | "yt-dlp/yt-dlp" | "ollama/ollama" => Some(true),
        _ => None,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn build_desktop_entry(
    name: &str,
    comment: &str,
    exec: &str,
    icon: &str,
    category: &str,
    terminal: bool,
) -> String {
    build_desktop_entry_raw_exec(
        name,
        comment,
        &format!("\"{exec}\""),
        icon,
        category,
        terminal,
    )
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn build_desktop_entry_raw_exec(
    name: &str,
    comment: &str,
    exec_line: &str,
    icon: &str,
    category: &str,
    terminal: bool,
) -> String {
    let xdg_cat = match category {
        "dev" => "Development;",
        "media" => "AudioVideo;Graphics;",
        "games" => "Game;",
        "network" => "Network;",
        "reading" => "Office;",
        "social" => "Network;Chat;",
        "privacy" => "System;Security;",
        _ => "Utility;",
    };
    let clean_comment = comment.replace('\n', " ");
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nComment={clean_comment}\nExec={exec_line}\nIcon={icon}\nTerminal={terminal}\nCategories={xdg_cat}\n"
    )
}

#[cfg(any(test, target_os = "macos", target_os = "windows"))]
fn paths_equal_ci(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn paths_equal_host(a: &Path, b: &Path) -> bool {
    paths_equal_ci(a, b)
}

fn write_file_atomic_io(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    write_file_atomic_io(path, bytes).map_err(Into::into)
}

#[cfg(unix)]
fn ensure_safe_symlink_slot(
    link_path: &Path,
    apps_root: &Path,
    app_dir: &Path,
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
            let owned_by_this_app_dir = target.starts_with(app_dir)
                || fs::canonicalize(app_dir)
                    .ok()
                    .map(|canon_dir| target.starts_with(&canon_dir))
                    .unwrap_or(false);
            let tracked_in_old = old_files.iter().any(|f| Path::new(f) == link_path);
            let stale_gitshelf_link = owned_by_apps_root && !target.exists();
            if owned_by_this_app_dir
                || stale_gitshelf_link
                || (tracked_in_old && owned_by_apps_root)
            {
                Ok(Some(target))
            } else if owned_by_apps_root {
                Err(anyhow!(
                    "Конфликт: симлинк '{}' уже используется другим установленным приложением GitShelf ({})",
                    link_path.display(),
                    target.display(),
                ))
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

#[cfg(unix)]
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

fn remove_owned_path_safe(
    path: &Path,
    apps_root: &Path,
    applications_dir: &Path,
    icons_dir: &Path,
    bin_dir: &Path,
) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let ignore_not_found = |res: io::Result<()>| -> Result<()> {
        match res {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            #[cfg(target_os = "windows")]
            Err(e) => Err(crate::platform::windows::format_windows_io_error(
                &format!("не удалось удалить {}", path.display()),
                e,
            )),
            #[cfg(not(target_os = "windows"))]
            Err(e) => Err(e.into()),
        }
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
            return ignore_not_found(fs::remove_file(path));
        }
        return Ok(());
    }
    if path.starts_with(apps_root) {
        return if meta.is_dir() {
            ignore_not_found(fs::remove_dir_all(path))
        } else {
            ignore_not_found(fs::remove_file(path))
        };
    }
    if path.starts_with(applications_dir)
        && path
            .file_name()
            .map(|n| n.to_string_lossy().starts_with("gitshelf-"))
            .unwrap_or(false)
    {
        return ignore_not_found(fs::remove_file(path));
    }
    if meta.is_dir()
        && path.parent() == Some(applications_dir)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return ignore_not_found(fs::remove_dir_all(path));
    }
    if meta.is_file()
        && path.parent() == Some(applications_dir)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
    {
        return ignore_not_found(fs::remove_file(path));
    }
    if meta.is_file()
        && path.parent() == Some(bin_dir)
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd"))
    {
        if let Ok(content) = fs::read_to_string(path)
            && crate::platform::is_gitshelf_cmd_shim(&content)
        {
            return ignore_not_found(fs::remove_file(path));
        }
        return Ok(());
    }
    if path.starts_with(icons_dir) && path.extension().is_some_and(|ext| ext == "png") {
        return ignore_not_found(fs::remove_file(path));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn sanitize_app_bundle_name(raw: &str, repo: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':'))
        .collect::<String>()
        .trim()
        .to_string();
    if cleaned.len() > 4
        && cleaned.to_ascii_lowercase().ends_with(".app")
        && !matches!(cleaned.as_str(), ".app" | "..app")
    {
        cleaned
    } else {
        format!("{}.app", clean_binary_name(repo))
    }
}

#[cfg(target_os = "macos")]
fn move_dir_to_applications_stage(src: &Path, dst: &Path) -> Result<()> {
    if src.starts_with(dst) {
        anyhow::bail!(
            "Некорректный путь временного каталога приложения: {} находится внутри {}",
            src.display(),
            dst.display()
        );
    }
    if dst.exists() {
        let _ = fs::remove_dir_all(dst);
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    crate::platform::macos::copy_app_bundle_ditto(src, dst)
}

#[cfg(target_os = "windows")]
fn select_primary_pe_executable(
    bins: &[(PathBuf, crate::platform::PeSubsystem)],
    repo_name: &str,
) -> Option<(PathBuf, crate::platform::PeSubsystem)> {
    use crate::platform::PeSubsystem;
    let target = match repo_name {
        "ripgrep" => "rg",
        "neovim" => "nvim",
        "fd" => "fd",
        name => name,
    };
    let matching: Vec<&(PathBuf, PeSubsystem)> = bins
        .iter()
        .filter(|(path, _)| {
            path.file_stem()
                .is_some_and(|stem| stem.eq_ignore_ascii_case(target))
        })
        .collect();
    if matching.len() == 1 {
        return Some(matching[0].clone());
    }
    if matching.len() > 1 {
        let gui: Vec<_> = matching
            .iter()
            .filter(|(_, sub)| *sub == PeSubsystem::Gui)
            .collect();
        return (gui.len() == 1).then(|| (*gui[0]).clone());
    }
    if bins.len() == 1 {
        return Some(bins[0].clone());
    }
    let gui_only: Vec<&(PathBuf, PeSubsystem)> = bins
        .iter()
        .filter(|(_, sub)| *sub == PeSubsystem::Gui)
        .collect();
    (gui_only.len() == 1).then(|| gui_only[0].clone())
}

#[cfg(target_os = "windows")]
fn sanitize_windows_shortcut_name(name: &str, repo: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect::<String>()
        .trim_matches(|c| c == ' ' || c == '.')
        .to_string();
    if cleaned.is_empty() {
        clean_binary_name(repo)
    } else {
        cleaned
    }
}

fn app_dir_from_exec(exec_path: &str, apps_root: &Path) -> Option<PathBuf> {
    if exec_path.is_empty() {
        return None;
    }
    let rel = Path::new(exec_path).strip_prefix(apps_root).ok()?;
    let first = rel.components().next()?;
    Some(apps_root.join(first.as_os_str()))
}

fn uninstall_flatpak_ref_with_bin(bin: &str, fp_ref: &str) -> Result<()> {
    let out = std::process::Command::new(bin)
        .args(["uninstall", "--user", "-y", fp_ref])
        .output()
        .context("не удалось запустить flatpak uninstall")?;
    if !out.status.success() {
        let code = out
            .status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".into());
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(anyhow!(
            "flatpak uninstall завершился с кодом {code}{}",
            if stderr.is_empty() {
                String::new()
            } else {
                format!(": {stderr}")
            }
        ));
    }
    Ok(())
}

fn uninstall_flatpak_ref_sync(fp_ref: &str) -> Result<()> {
    uninstall_flatpak_ref_with_bin("flatpak", fp_ref)
}

fn refresh_desktop_db(applications_dir: &Path) {
    #[cfg(target_os = "linux")]
    {
        let dir = applications_dir.to_path_buf();
        std::thread::spawn(move || {
            let _ = std::process::Command::new("update-desktop-database")
                .arg(dir)
                .output();
        });
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = applications_dir;
    }
}

fn app_slug(owner: &str, repo: &str, separator: &str) -> String {
    let key = format!("{owner}/{repo}").to_ascii_lowercase();
    let mut hash = 0xcbf29ce484222325_u64;
    for byte in key.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
    }
    if owner.contains('/') {
        // A dot cannot occur in legacy sanitized names. Keep separate forges distinct.
        return format!("forge.{hash:016x}-{}", sanitize_slug(repo));
    }
    // Append a deterministic hash suffix so names like `org/foo.bar` vs `org/foo-bar`
    // and `a-b/c` vs `a/b-c` always map to distinct directories, desktop entries and icons.
    format!(
        "{}-{:012x}",
        sanitize_slug(&format!("{owner}{separator}{repo}")),
        hash & 0xffff_ffff_ffff
    )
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

fn split_compound_filename(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    for suffix in [
        ".pkg.tar.zst",
        ".pkg.tar.xz",
        ".pkg.tar.gz",
        ".tar.zst",
        ".tar.xz",
        ".tar.gz",
        ".tar.bz2",
    ] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            let split = name.len() - suffix.len();
            return (&name[..split], &name[split..]);
        }
    }
    if let Some(dot) = name.rfind('.')
        && dot > 0
    {
        return (&name[..dot], &name[dot..]);
    }
    (name, "")
}

/// Atomically moves `part_path` into `dir` under `clean_name` (or `stem (N).ext`),
/// guaranteeing an existing file in `dir` is never overwritten.
fn commit_part_file_without_overwrite(
    part_path: &Path,
    dir: &Path,
    clean_name: &str,
) -> Result<PathBuf> {
    let (stem, ext) = split_compound_filename(clean_name);
    for idx in 0..=9_999u32 {
        let candidate_name = if idx == 0 {
            clean_name.to_string()
        } else {
            format!("{stem} ({idx}){ext}")
        };
        let candidate = dir.join(&candidate_name);
        match fs::hard_link(part_path, &candidate) {
            Ok(()) => {
                let _ = fs::remove_file(part_path);
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                // Filesystem may not support hard links (e.g. FAT32/exFAT/FUSE):
                // fall back to atomic O_EXCL create_new + copy.
                match fs::File::create_new(&candidate) {
                    Ok(mut dst) => {
                        let copy_res = (|| -> io::Result<()> {
                            let mut src = fs::File::open(part_path)?;
                            io::copy(&mut src, &mut dst)?;
                            dst.sync_all()?;
                            Ok(())
                        })();
                        if let Err(err) = copy_res {
                            let _ = fs::remove_file(&candidate);
                            let _ = fs::remove_file(part_path);
                            return Err(err.into());
                        }
                        let _ = fs::remove_file(part_path);
                        return Ok(candidate);
                    }
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => {
                        let _ = fs::remove_file(part_path);
                        return Err(e.into());
                    }
                }
            }
        }
    }
    let _ = fs::remove_file(part_path);
    Err(anyhow!(
        "Не удалось подобрать свободное имя файла для '{clean_name}' в {}",
        dir.display()
    ))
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

#[cfg(any(target_os = "windows", test))]
fn windows_shim_filename(kind: AssetKind, final_exec_path: &Path, repo: &str) -> String {
    let stem = if kind == AssetKind::Binary {
        let base = clean_binary_name(repo);
        base.strip_suffix(".exe").unwrap_or(&base).to_string()
    } else {
        final_exec_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| clean_binary_name(repo))
    };
    format!("{}.cmd", sanitize_filename(&stem.to_ascii_lowercase()))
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

    #[cfg(target_os = "linux")]
    #[test]
    fn reject_foreign_modules_helpers_and_source_scripts() {
        let dir = TempDir::new().unwrap();
        let mut bytes = fs::read("/bin/true").unwrap();
        let write = |name: &str, data: &[u8]| fs::write(dir.path().join(name), data).unwrap();
        write("linux-arm64.node", &bytes);
        write("build.sh", b"#!/bin/sh\n");
        fs::set_permissions(
            dir.path().join("build.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        bytes[18] ^= 1;
        write("foreign", &bytes);
        bytes[18] ^= 1;
        bytes[24..32].fill(0);
        write("library", &bytes);
        assert!(find_elf_executables(dir.path()).is_empty());
        let bins = vec![PathBuf::from("helper"), PathBuf::from("bin/nvim")];
        assert_eq!(
            select_primary_binary(&bins, "neovim"),
            Some(bins[1].clone())
        );
        assert!(select_primary_binary(&bins, "other").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cli_launch_modes() {
        assert_eq!(terminal_mode("neovim/neovim"), Some(false));
        assert_eq!(terminal_mode("rtk-ai/rtk"), Some(true));
        assert_eq!(terminal_mode("other/neovim"), None);
        assert!(
            build_desktop_entry("nvim", "", "/bin/nvim", "", "dev", true).contains("Terminal=true")
        );
    }

    #[cfg(target_os = "linux")]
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

    #[cfg(target_os = "linux")]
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
                digest: None,
            },
            kind: AssetKind::Archive,
            score: 140,
            arch_tag: "x86_64".into(),
            badge: "TAR.GZ".into(),
            recommended: true,
            compatible_host: true,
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

    #[cfg(target_os = "linux")]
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

    #[cfg(target_os = "linux")]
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
                digest: None,
            },
            kind: AssetKind::Archive,
            score: 140,
            arch_tag: "x86_64".into(),
            badge: "TAR.GZ".into(),
            recommended: true,
            compatible_host: true,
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
        assert_eq!(
            fs::read_link(&symlink_path).unwrap(),
            PathBuf::from(&v1.exec_path)
        );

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
        assert_eq!(
            fs::read_link(&symlink_path).unwrap(),
            PathBuf::from(&v1.exec_path)
        );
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

    #[cfg(target_os = "linux")]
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
                digest: None,
            },
            kind: AssetKind::Archive,
            score: 140,
            arch_tag: "x86_64".into(),
            badge: "TAR.GZ".into(),
            recommended: true,
            compatible_host: true,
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
                digest: None,
            },
            kind: AssetKind::ArchPackage,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "PKG".into(),
            recommended: false,
            compatible_host: true,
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
        assert_eq!(
            is_direct_managed_install(&fp_bundle),
            crate::flatpak::bundles_available()
        );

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

    #[cfg(unix)]
    #[test]
    fn flatpak_command_failures() {
        use std::process::Command;
        assert!(run_flatpak_install(&mut Command::new("/missing/gitshelf-flatpak")).is_err());
        assert!(run_flatpak_install(&mut Command::new("/bin/false")).is_err());
    }

    #[tokio::test]
    async fn cancelled_download_removes_partial_file() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1u8; 131072]))
            .mount(&server)
            .await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let installer = AppInstaller::new(db, InstallPaths::default_user()).unwrap();
        let path = dir.path().join("app.part");
        let token = CancellationToken::new();
        let result = installer
            .download_file(
                &server.uri(),
                &path,
                131072,
                None,
                None,
                token.clone(),
                &|_| token.cancel(),
            )
            .await;
        assert!(token.is_cancelled());
        assert!(result.is_err());
        assert!(!path.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rejects_html_disguised_as_appimage_and_filters_electron_helpers() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db, paths.clone()).unwrap();
        let fake_appimage = dir.path().join("Bad.AppImage");
        fs::write(&fake_appimage, b"<html>404 Not Found</html>").unwrap();
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 77,
                name: "Bad.AppImage".into(),
                size: 26,
                download_count: 0,
                browser_download_url: String::new(),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::AppImage,
            score: 100,
            arch_tag: "x86_64".into(),
            badge: "Linux · x86_64 · AppImage".into(),
            recommended: true,
            compatible_host: true,
        };
        let err = installer
            .install_downloaded_file(
                &sample_app(),
                "v1.0.0",
                &ranked,
                &fake_appimage,
                &paths.apps_root.join("bad"),
                &InstallConfig::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("валидным Linux-файлом"));

        let bins = vec![
            PathBuf::from("app/chrome-sandbox"),
            PathBuf::from("app/chrome_crashpad_handler"),
            PathBuf::from("app/myapp"),
        ];
        assert_eq!(
            select_primary_binary_smart(&bins, "other-repo", None),
            Some(PathBuf::from("app/myapp"))
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn prevents_slug_directory_desktop_and_symlink_collisions() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let elf_bytes = fs::read("/bin/true").unwrap();
        Mock::given(method("GET"))
            .and(path("/a.AppImage"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(elf_bytes.clone()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/b.AppImage"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(elf_bytes.clone()))
            .mount(&server)
            .await;

        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();

        let make_app = |owner: &str, repo: &str| AppSummary {
            owner: owner.into(),
            repo: repo.into(),
            name: repo.into(),
            ..sample_app()
        };
        let make_ranked = |id: u64, name: &str, endpoint: &str| RankedAsset {
            asset: ReleaseAsset {
                id,
                name: name.into(),
                size: elf_bytes.len() as u64,
                download_count: 1,
                browser_download_url: format!("{}{endpoint}", server.uri()),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::AppImage,
            score: 150,
            arch_tag: "x86_64".into(),
            badge: "AppImage".into(),
            recommended: true,
            compatible_host: true,
        };

        // Case 1: org/foo.bar vs org/foo-bar must get distinct app dirs & desktop entries
        let InstallOutcome::Installed(dot_app) = installer
            .install_asset(
                &make_app("org", "foo.bar"),
                "v1.0.0",
                &make_ranked(1, "foo.AppImage", "/a.AppImage"),
                &InstallConfig::default(),
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap()
        else {
            panic!("expected Installed");
        };
        let InstallOutcome::Installed(dash_app) = installer
            .install_asset(
                &make_app("org", "foo-bar"),
                "v1.0.0",
                &make_ranked(2, "foo.AppImage", "/b.AppImage"),
                &InstallConfig::default(),
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap()
        else {
            panic!("expected Installed");
        };
        assert_ne!(dot_app.exec_path, dash_app.exec_path);
        assert_ne!(dot_app.desktop_path, dash_app.desktop_path);
        assert!(Path::new(&dot_app.exec_path).exists());
        assert!(Path::new(&dash_app.exec_path).exists());
        installer.uninstall("org/foo-bar").unwrap();
        assert!(Path::new(&dot_app.exec_path).exists());
        assert!(Path::new(&dot_app.desktop_path).exists());

        // Case 2: a-b/c vs a/b-c must get distinct desktop entries
        let InstallOutcome::Installed(ab_c) = installer
            .install_asset(
                &make_app("a-b", "c"),
                "v1.0.0",
                &make_ranked(3, "c.AppImage", "/a.AppImage"),
                &InstallConfig::default(),
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap()
        else {
            panic!("expected Installed");
        };
        let InstallOutcome::Installed(a_bc) = installer
            .install_asset(
                &make_app("a", "b-c"),
                "v1.0.0",
                &make_ranked(4, "bc.AppImage", "/b.AppImage"),
                &InstallConfig::default(),
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap()
        else {
            panic!("expected Installed");
        };
        assert_ne!(ab_c.desktop_path, a_bc.desktop_path);
        installer.uninstall("a/b-c").unwrap();
        assert!(Path::new(&ab_c.desktop_path).exists());
        assert!(Path::new(&ab_c.exec_path).exists());

        // Case 3: Two different GitShelf apps must not silently overwrite each other's CLI symlink
        let bin_a = dir.path().join("tool-a");
        let bin_b = dir.path().join("tool-b");
        fs::write(&bin_a, &elf_bytes).unwrap();
        fs::write(&bin_b, &elf_bytes).unwrap();
        let ranked_bin = |id: u64, name: &str| RankedAsset {
            asset: ReleaseAsset {
                id,
                name: name.into(),
                size: elf_bytes.len() as u64,
                download_count: 1,
                browser_download_url: String::new(),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::Binary,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "BIN".into(),
            recommended: true,
            compatible_host: true,
        };
        let dir_a = paths.apps_root.join(app_slug("owner1", "mytool", "__"));
        let dir_b = paths.apps_root.join(app_slug("owner2", "mytool", "__"));
        installer
            .install_downloaded_file(
                &make_app("owner1", "mytool"),
                "v1.0.0",
                &ranked_bin(5, "tool-a"),
                &bin_a,
                &dir_a,
                &InstallConfig::default(),
            )
            .unwrap();
        let err = installer
            .install_downloaded_file(
                &make_app("owner2", "mytool"),
                "v1.0.0",
                &ranked_bin(6, "tool-b"),
                &bin_b,
                &dir_b,
                &InstallConfig::default(),
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("Конфликт"),
            "unexpected err: {err}"
        );
    }

    #[tokio::test]
    async fn downloads_without_overwriting_existing_file_and_preserves_compound_ext() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/pkg.pkg.tar.zst"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"NEW_DOWNLOAD".as_slice()))
            .mount(&server)
            .await;

        let dir = TempDir::new().unwrap();
        let dl_dir = dir.path().join("Downloads");
        fs::create_dir_all(&dl_dir).unwrap();
        let existing = dl_dir.join("app-1.0.pkg.tar.zst");
        fs::write(&existing, b"EXISTING_USER_FILE").unwrap();

        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let installer = AppInstaller::new(db, InstallPaths::default_user()).unwrap();
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: "app-1.0.pkg.tar.zst".into(),
                size: 12,
                download_count: 1,
                browser_download_url: format!("{}/pkg.pkg.tar.zst", server.uri()),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::ArchPackage,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "PKG".into(),
            recommended: false,
            compatible_host: true,
        };

        let saved1 = installer
            .download_asset_to_dir(&dl_dir, &ranked, None, CancellationToken::new(), |_| {})
            .await
            .unwrap();
        let saved2 = installer
            .download_asset_to_dir(&dl_dir, &ranked, None, CancellationToken::new(), |_| {})
            .await
            .unwrap();

        assert_eq!(fs::read(&existing).unwrap(), b"EXISTING_USER_FILE");
        assert_eq!(saved1, dl_dir.join("app-1.0 (1).pkg.tar.zst"));
        assert_eq!(saved2, dl_dir.join("app-1.0 (2).pkg.tar.zst"));
        assert_eq!(fs::read(&saved1).unwrap(), b"NEW_DOWNLOAD");
        assert_eq!(fs::read(&saved2).unwrap(), b"NEW_DOWNLOAD");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uninstall_propagates_removal_errors_and_preserves_db_record() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();
        let src_bin = dir.path().join("locked-bin");
        fs::write(&src_bin, fs::read("/bin/true").unwrap()).unwrap();
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: "locked-bin".into(),
                size: 100,
                download_count: 1,
                browser_download_url: String::new(),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::Binary,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "BIN".into(),
            recommended: true,
            compatible_host: true,
        };
        let app = sample_app();
        let app_dir = paths.apps_root.join(app_slug(&app.owner, &app.repo, "__"));
        let inst = installer
            .install_downloaded_file(
                &app,
                "v1.0.0",
                &ranked,
                &src_bin,
                &app_dir,
                &InstallConfig::default(),
            )
            .unwrap();

        fs::set_permissions(&app_dir, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&paths.apps_root, fs::Permissions::from_mode(0o555)).unwrap();

        let err = installer.uninstall(&app.full_name()).unwrap_err();
        assert!(err.to_string().contains("Не удалось полностью удалить"));
        assert!(db.get_installed(&app.full_name()).unwrap().is_some());
        assert!(Path::new(&inst.exec_path).exists());

        fs::set_permissions(&paths.apps_root, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&app_dir, fs::Permissions::from_mode(0o755)).unwrap();

        installer.uninstall(&app.full_name()).unwrap();
        assert!(db.get_installed(&app.full_name()).unwrap().is_none());
        assert!(!Path::new(&inst.exec_path).exists());
    }

    #[tokio::test]
    async fn download_auth_only_sent_to_trusted_origin_and_stripped_on_external_redirect() {
        use wiremock::matchers::{header, header_exists, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let trusted = MockServer::start().await;
        let external = MockServer::start().await;

        // 1) Direct trusted download receives Authorization
        Mock::given(method("GET"))
            .and(path("/trusted-direct"))
            .and(header("Authorization", "Bearer secret-tok"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"TRUSTED_OK".to_vec()))
            .expect(1)
            .mount(&trusted)
            .await;

        // 2) Trusted origin redirects to external origin -> external must NOT receive Authorization
        Mock::given(method("GET"))
            .and(path("/trusted-redirect"))
            .and(header("Authorization", "Bearer secret-tok"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", format!("{}/cdn-file", external.uri())),
            )
            .expect(1)
            .mount(&trusted)
            .await;

        Mock::given(method("GET"))
            .and(path("/cdn-file"))
            .and(header_exists("Authorization"))
            .respond_with(ResponseTemplate::new(500).set_body_string("LEAKED AUTH"))
            .expect(0)
            .mount(&external)
            .await;
        Mock::given(method("GET"))
            .and(path("/cdn-file"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"CDN_OK".to_vec()))
            .expect(1)
            .mount(&external)
            .await;

        // 3) Direct external URL in release must NOT receive Authorization
        Mock::given(method("GET"))
            .and(path("/external-direct"))
            .and(header_exists("Authorization"))
            .respond_with(ResponseTemplate::new(500).set_body_string("LEAKED AUTH"))
            .expect(0)
            .mount(&external)
            .await;
        Mock::given(method("GET"))
            .and(path("/external-direct"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"EXT_OK".to_vec()))
            .expect(1)
            .mount(&external)
            .await;

        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db, paths).unwrap();
        let auth = DownloadAuth::new("Authorization", "Bearer secret-tok", vec![trusted.uri()]);

        let dl = dir.path().join("dl");
        let make_asset = |name: &str, url: String| RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: name.into(),
                size: 0,
                download_count: 1,
                browser_download_url: url,
                content_type: "application/octet-stream".into(),
                digest: None,
            },
            kind: AssetKind::Binary,
            score: 100,
            arch_tag: "x86_64".into(),
            badge: "BIN".into(),
            recommended: true,
            compatible_host: true,
        };

        let p1 = installer
            .download_asset_to_dir(
                &dl,
                &make_asset("a.bin", format!("{}/trusted-direct", trusted.uri())),
                Some(auth.clone()),
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(fs::read(p1).unwrap(), b"TRUSTED_OK");

        let p2 = installer
            .download_asset_to_dir(
                &dl,
                &make_asset("b.bin", format!("{}/trusted-redirect", trusted.uri())),
                Some(auth.clone()),
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(fs::read(p2).unwrap(), b"CDN_OK");

        let p3 = installer
            .download_asset_to_dir(
                &dl,
                &make_asset("c.bin", format!("{}/external-direct", external.uri())),
                Some(auth),
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(fs::read(p3).unwrap(), b"EXT_OK");
    }

    #[test]
    fn tar_root_dot_dir_extracts_safely_and_archive_limits_enforced() {
        use flate2::Compression;
        use flate2::write::GzEncoder;

        let dir = TempDir::new().unwrap();
        let tgz_path = dir.path().join("dot-root.tar.gz");
        {
            let f = File::create(&tgz_path).unwrap();
            let enc = GzEncoder::new(f, Compression::fast());
            let mut tar = tar::Builder::new(enc);

            let mut root_hdr = tar::Header::new_gnu();
            root_hdr.set_entry_type(tar::EntryType::Directory);
            root_hdr.set_mode(0o755);
            root_hdr.set_size(0);
            root_hdr.set_cksum();
            tar.append_data(&mut root_hdr, "./", io::empty()).unwrap();

            let payload = b"hello from dot-root tar";
            let mut file_hdr = tar::Header::new_gnu();
            file_hdr.set_size(payload.len() as u64);
            file_hdr.set_mode(0o644);
            file_hdr.set_cksum();
            tar.append_data(&mut file_hdr, "./bin/tool", &payload[..])
                .unwrap();
            tar.finish().unwrap();
        }

        let out = dir.path().join("out-ok");
        fs::create_dir_all(&out).unwrap();
        extract_archive_safe(&tgz_path, &out).unwrap();
        assert_eq!(
            fs::read(out.join("bin/tool")).unwrap(),
            b"hello from dot-root tar"
        );

        // Single-file byte limit enforced
        let out_small = dir.path().join("out-small");
        fs::create_dir_all(&out_small).unwrap();
        let err = extract_archive_safe_with_limits(
            &tgz_path,
            &out_small,
            ArchiveLimits {
                max_entries: 100,
                max_file_bytes: 10,
                max_total_bytes: 1000,
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("лимит размера"));

        // Entry count limit enforced
        let out_entries = dir.path().join("out-entries");
        fs::create_dir_all(&out_entries).unwrap();
        let err = extract_archive_safe_with_limits(
            &tgz_path,
            &out_entries,
            ArchiveLimits {
                max_entries: 1,
                max_file_bytes: 1000,
                max_total_bytes: 1000,
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("лимит числа записей"));

        // ZIP total size limit enforced
        let zip_path = dir.path().join("bomb.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("a.txt", opts).unwrap();
            io::Write::write_all(&mut zw, &[b'A'; 40]).unwrap();
            zw.start_file("b.txt", opts).unwrap();
            io::Write::write_all(&mut zw, &[b'B'; 40]).unwrap();
            zw.finish().unwrap();
        }
        let out_zip = dir.path().join("out-zip");
        fs::create_dir_all(&out_zip).unwrap();
        let err = extract_archive_safe_with_limits(
            &zip_path,
            &out_zip,
            ArchiveLimits {
                max_entries: 10,
                max_file_bytes: 50,
                max_total_bytes: 60,
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("Суммарный распакованный размер"));
    }

    #[tokio::test]
    async fn download_verifies_expected_size_and_sha256_digest() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let payload = b"verified-release-binary-payload";
        let mut h = crate::http::Sha256::new();
        h.update(payload);
        let good_hex = h.finalize_hex();

        Mock::given(method("GET"))
            .and(path("/ok.bin"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(payload.to_vec()))
            .mount(&server)
            .await;

        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db, paths).unwrap();
        let dl = dir.path().join("dl");

        let mk = |name: &str, size: u64, digest: Option<String>| RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: name.into(),
                size,
                download_count: 1,
                browser_download_url: format!("{}/ok.bin", server.uri()),
                content_type: "application/octet-stream".into(),
                digest,
            },
            kind: AssetKind::Binary,
            score: 100,
            arch_tag: "x86_64".into(),
            badge: "BIN".into(),
            recommended: true,
            compatible_host: true,
        };

        // Valid size + valid sha256 succeeds
        let ok_path = installer
            .download_asset_to_dir(
                &dl,
                &mk(
                    "good.bin",
                    payload.len() as u64,
                    Some(format!("sha256:{good_hex}")),
                ),
                None,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(fs::read(ok_path).unwrap(), payload);

        // Wrong expected_size fails and leaves no partial file
        let err_size = installer
            .download_asset_to_dir(
                &dl,
                &mk("wrong-size.bin", payload.len() as u64 + 10, None),
                None,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap_err();
        assert!(err_size.to_string().contains("Размер загруженного файла"));

        // Wrong sha256 digest fails and leaves no partial file
        let bad_hex = "0".repeat(64);
        let err_sha = installer
            .download_asset_to_dir(
                &dl,
                &mk(
                    "wrong-sha.bin",
                    payload.len() as u64,
                    Some(format!("sha256:{bad_hex}")),
                ),
                None,
                CancellationToken::new(),
                |_| {},
            )
            .await
            .unwrap_err();
        assert!(err_sha.to_string().contains("SHA-256"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn failed_update_rolls_back_icon_to_previous_version() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("inst.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db, paths.clone()).unwrap();
        let app = sample_app();
        let app_dir = paths.apps_root.join(app_slug(&app.owner, &app.repo, "__"));

        let make_png = |rgba: [u8; 4]| -> Vec<u8> {
            let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
            let mut buf = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut buf, image::ImageFormat::Png)
                .unwrap();
            buf.into_inner()
        };

        let icon_v1 = make_png([255, 0, 0, 255]);
        let icon_v2 = make_png([0, 255, 0, 255]);
        let src_bin = dir.path().join("rtk-v1");
        fs::write(&src_bin, fs::read("/bin/true").unwrap()).unwrap();
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: "rtk".into(),
                size: 100,
                download_count: 1,
                browser_download_url: String::new(),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::Binary,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "BIN".into(),
            recommended: true,
            compatible_host: true,
        };
        installer
            .install_downloaded_file_with_icon(
                &app,
                "v1.0.0",
                &ranked,
                &src_bin,
                &app_dir,
                &InstallConfig::default(),
                Some(&icon_v1),
            )
            .unwrap();

        let slug = app_slug(&app.owner, &app.repo, "-");
        let icon_path = paths.icons_dir.join(format!("{slug}.png"));
        let saved_v1 = fs::read(&icon_path).unwrap();

        // Fail Phase 1 on invalid binary with a new icon -> v1 icon must be untouched
        let bad_bin = dir.path().join("rtk-bad");
        fs::write(&bad_bin, b"not an elf").unwrap();
        assert!(
            installer
                .install_downloaded_file_with_icon(
                    &app,
                    "v2.0.0",
                    &ranked,
                    &bad_bin,
                    &app_dir,
                    &InstallConfig::default(),
                    Some(&icon_v2),
                )
                .is_err()
        );
        assert_eq!(fs::read(&icon_path).unwrap(), saved_v1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn cancelled_before_commit_aborts_without_db_record() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("store.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();
        let app = sample_app();
        let app_dir = paths.apps_root.join(app_slug(&app.owner, &app.repo, "__"));
        let src_bin = dir.path().join("rtk-cancel");
        fs::write(&src_bin, fs::read("/bin/true").unwrap()).unwrap();
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: "rtk".into(),
                size: 100,
                download_count: 1,
                browser_download_url: String::new(),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::Binary,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "BIN".into(),
            recommended: true,
            compatible_host: true,
        };

        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = installer
            .install_downloaded_file_with_icon_and_cancel(
                &app,
                "v1.0.0",
                &ranked,
                &src_bin,
                &app_dir,
                &InstallConfig::default(),
                None,
                Some(&cancel),
            )
            .unwrap_err();
        assert!(err.to_string().contains("отменена"));
        assert!(db.get_installed(&app.full_name()).unwrap().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn update_refuses_to_overwrite_user_repointed_cli_symlink() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("store.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();
        let app = sample_app();
        let app_dir = paths.apps_root.join(app_slug(&app.owner, &app.repo, "__"));
        let ranked = RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: "rtk".into(),
                size: 100,
                download_count: 1,
                browser_download_url: String::new(),
                content_type: String::new(),
                digest: None,
            },
            kind: AssetKind::Binary,
            score: 120,
            arch_tag: "x86_64".into(),
            badge: "BIN".into(),
            recommended: true,
            compatible_host: true,
        };
        let v1_bin = dir.path().join("rtk-v1");
        fs::write(&v1_bin, fs::read("/bin/true").unwrap()).unwrap();
        installer
            .install_downloaded_file(
                &app,
                "v1.0.0",
                &ranked,
                &v1_bin,
                &app_dir,
                &InstallConfig::default(),
            )
            .unwrap();

        // User repoints the CLI symlink to their own custom binary outside apps_root
        let custom_bin = dir.path().join("my-custom-tool");
        fs::write(&custom_bin, b"#!/bin/sh\necho custom\n").unwrap();
        let link = paths.bin_dir.join("rtk");
        fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&custom_bin, &link).unwrap();

        let v2_bin = dir.path().join("rtk-v2");
        fs::write(&v2_bin, fs::read("/bin/true").unwrap()).unwrap();
        let err = installer
            .install_downloaded_file(
                &app,
                "v2.0.0",
                &ranked,
                &v2_bin,
                &app_dir,
                &InstallConfig::default(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("сторонний файл"));
        assert_eq!(fs::read_link(&link).unwrap(), custom_bin);
    }

    #[test]
    fn shared_directory_on_format_change_preserves_second_app_files() {
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("shared.db")).unwrap();
        let paths = InstallPaths {
            apps_root: dir.path().join("apps"),
            bin_dir: dir.path().join("bin"),
            applications_dir: dir.path().join("applications"),
            icons_dir: dir.path().join("icons"),
        };
        let installer = AppInstaller::new(db.clone(), paths.clone()).unwrap();
        let shared_dir = paths.apps_root.join("legacy");
        fs::create_dir_all(&shared_dir).unwrap();
        let bin_a = shared_dir.join("app-a");
        let bin_b = shared_dir.join("app-b");
        fs::write(&bin_a, b"a").unwrap();
        fs::write(&bin_b, b"b").unwrap();

        let rec_a = InstalledApp {
            full_name: "acme/app-a".into(),
            name: "App A".into(),
            version: "v1.0.0".into(),
            asset_id: 1,
            asset_name: "app-a".into(),
            install_kind: "Binary".into(),
            exec_path: bin_a.to_string_lossy().to_string(),
            desktop_path: String::new(),
            files: vec![bin_a.to_string_lossy().to_string()],
            installed_at: "2026-01-01T00:00:00Z".into(),
            latest_available: "v1.0.0".into(),
            description: String::new(),
            avatar_url: String::new(),
        };
        let rec_b = InstalledApp {
            full_name: "acme/app-b".into(),
            name: "App B".into(),
            version: "v1.0.0".into(),
            asset_id: 2,
            asset_name: "app-b".into(),
            install_kind: "Binary".into(),
            exec_path: bin_b.to_string_lossy().to_string(),
            desktop_path: String::new(),
            files: vec![bin_b.to_string_lossy().to_string()],
            installed_at: "2026-01-01T00:00:00Z".into(),
            latest_available: "v1.0.0".into(),
            description: String::new(),
            avatar_url: String::new(),
        };
        db.upsert_installed(&rec_a).unwrap();
        db.upsert_installed(&rec_b).unwrap();

        // Simulate switching App A to Flatpak and cleaning up its old managed files
        installer.cleanup_managed_installation(&rec_a);

        // App A's own binary is removed, while App B and the shared directory remain intact
        assert!(!bin_a.exists());
        assert!(bin_b.exists());
        assert!(shared_dir.exists());
    }

    #[cfg(unix)]
    #[test]
    fn flatpak_uninstall_checks_exit_code_and_missing_binary() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let fail_script = dir.path().join("fake-flatpak-fail");
        fs::write(&fail_script, "#!/bin/sh\necho 'mock err' >&2\nexit 9\n").unwrap();
        fs::set_permissions(&fail_script, fs::Permissions::from_mode(0o755)).unwrap();

        let err = uninstall_flatpak_ref_with_bin(
            fail_script.to_str().unwrap(),
            "app/org.example.App/x86_64/stable",
        )
        .unwrap_err();
        assert!(err.to_string().contains("кодом 9"));

        let ok_script = dir.path().join("fake-flatpak-ok");
        fs::write(&ok_script, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&ok_script, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            uninstall_flatpak_ref_with_bin(
                ok_script.to_str().unwrap(),
                "app/org.example.App/x86_64/stable",
            )
            .is_ok()
        );

        assert!(
            uninstall_flatpak_ref_with_bin(
                dir.path().join("does-not-exist").to_str().unwrap(),
                "app/org.example.App/x86_64/stable",
            )
            .is_err()
        );
    }

    fn make_test_ranked(name: &str, kind: AssetKind, compatible_host: bool) -> RankedAsset {
        RankedAsset {
            asset: ReleaseAsset {
                id: 1,
                name: name.into(),
                size: 10,
                download_count: 1,
                browser_download_url: String::new(),
                content_type: String::new(),
                digest: None,
            },
            kind,
            score: 100,
            arch_tag: "x86_64".into(),
            badge: "TEST".into(),
            recommended: false,
            compatible_host,
        }
    }

    #[test]
    fn direct_managed_install_matrix_for_linux_macos_and_windows() {
        assert!(is_direct_managed_install(&make_test_ranked(
            "App.dmg",
            AssetKind::MacDmg,
            true
        )));
        assert!(!is_direct_managed_install(&make_test_ranked(
            "App.dmg",
            AssetKind::MacDmg,
            false
        )));
        assert!(!is_direct_managed_install(&make_test_ranked(
            "App.pkg",
            AssetKind::MacPkg,
            true
        )));
        assert!(!is_direct_managed_install(&make_test_ranked(
            "App-Setup.exe",
            AssetKind::WinInstaller,
            true
        )));
        assert!(is_direct_managed_install(&make_test_ranked(
            "app.tar.gz",
            AssetKind::Archive,
            true
        )));
        assert!(!is_direct_managed_install(&make_test_ranked(
            "app.tar.gz",
            AssetKind::Archive,
            false
        )));
        assert!(is_direct_managed_install(&make_test_ranked(
            "tool",
            AssetKind::Binary,
            true
        )));
        assert!(!is_direct_managed_install(&make_test_ranked(
            "tool",
            AssetKind::Binary,
            false
        )));
    }

    #[test]
    fn hint_command_for_manual_package_formats_macos_and_windows_safely() {
        assert_eq!(
            hint_command_for_manual_package(AssetKind::MacPkg, Path::new("/tmp/My App.pkg")),
            "open '/tmp/My App.pkg'"
        );
        assert_eq!(
            hint_command_for_manual_package(
                AssetKind::WinInstaller,
                Path::new(r"C:\Users\me\Downloads\app.msi")
            ),
            r#"msiexec /i "C:\Users\me\Downloads\app.msi""#
        );
        assert_eq!(
            hint_command_for_manual_package(
                AssetKind::WinInstaller,
                Path::new(r"C:\Users\me\Downloads\app-setup.exe")
            ),
            r#""C:\Users\me\Downloads\app-setup.exe""#
        );
        assert_eq!(
            hint_command_for_manual_package(AssetKind::DebPackage, Path::new("/tmp/app.deb")),
            "sudo apt install '/tmp/app.deb'"
        );
    }

    #[test]
    fn extract_archive_preserves_contained_relative_symlink_and_rejects_escape() {
        let dir = TempDir::new().unwrap();

        // 1) Valid .tar.gz with contained framework symlink
        let ok_tar = dir.path().join("framework.tar.gz");
        {
            let f = File::create(&ok_tar).unwrap();
            let enc = GzEncoder::new(f, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let data = b"macho-stub";
            let mut file_hdr = tar::Header::new_gnu();
            file_hdr.set_size(data.len() as u64);
            file_hdr.set_mode(0o755);
            file_hdr.set_cksum();
            builder
                .append_data(
                    &mut file_hdr,
                    "Demo.app/Contents/Frameworks/Foo.framework/Versions/A/Foo",
                    &data[..],
                )
                .unwrap();

            let mut link_hdr = tar::Header::new_gnu();
            link_hdr.set_entry_type(tar::EntryType::Symlink);
            link_hdr.set_size(0);
            link_hdr.set_mode(0o777);
            link_hdr.set_cksum();
            builder
                .append_link(
                    &mut link_hdr,
                    "Demo.app/Contents/Frameworks/Foo.framework/Versions/Current",
                    "A",
                )
                .unwrap();
            builder.finish().unwrap();
        }
        let ok_out = dir.path().join("ok-out");
        fs::create_dir_all(&ok_out).unwrap();
        extract_archive_safe(&ok_tar, &ok_out).unwrap();
        #[cfg(unix)]
        {
            let link = ok_out.join("Demo.app/Contents/Frameworks/Foo.framework/Versions/Current");
            assert!(link.is_symlink());
            assert_eq!(fs::read_link(&link).unwrap(), PathBuf::from("A"));
            assert_eq!(fs::read(link.join("Foo")).unwrap(), b"macho-stub");
        }

        // 2) Escaping relative symlink must fail
        let escape_tar = dir.path().join("escape.tar.gz");
        {
            let f = File::create(&escape_tar).unwrap();
            let enc = GzEncoder::new(f, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut link_hdr = tar::Header::new_gnu();
            link_hdr.set_entry_type(tar::EntryType::Symlink);
            link_hdr.set_size(0);
            link_hdr.set_mode(0o777);
            link_hdr.set_cksum();
            builder
                .append_link(&mut link_hdr, "evil", "../../../etc/passwd")
                .unwrap();
            builder.finish().unwrap();
        }
        let escape_out = dir.path().join("escape-out");
        fs::create_dir_all(&escape_out).unwrap();
        assert!(extract_archive_safe(&escape_tar, &escape_out).is_err());

        // 3) Absolute symlink must fail
        let abs_tar = dir.path().join("abs.tar.gz");
        {
            let f = File::create(&abs_tar).unwrap();
            let enc = GzEncoder::new(f, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut link_hdr = tar::Header::new_gnu();
            link_hdr.set_entry_type(tar::EntryType::Symlink);
            link_hdr.set_size(0);
            link_hdr.set_mode(0o777);
            link_hdr.set_cksum();
            builder
                .append_link(&mut link_hdr, "abs", "/etc/passwd")
                .unwrap();
            builder.finish().unwrap();
        }
        let abs_out = dir.path().join("abs-out");
        fs::create_dir_all(&abs_out).unwrap();
        assert!(extract_archive_safe(&abs_tar, &abs_out).is_err());

        // 4) Chained symlink write-through (symlink dir + file through it) must fail on Unix
        #[cfg(unix)]
        {
            let chain_tar = dir.path().join("chain.tar.gz");
            {
                let f = File::create(&chain_tar).unwrap();
                let enc = GzEncoder::new(f, Compression::fast());
                let mut builder = tar::Builder::new(enc);
                let mut link_hdr = tar::Header::new_gnu();
                link_hdr.set_entry_type(tar::EntryType::Symlink);
                link_hdr.set_size(0);
                link_hdr.set_mode(0o777);
                link_hdr.set_cksum();
                builder.append_link(&mut link_hdr, "sub", "real").unwrap();

                let data = b"via-symlink";
                let mut file_hdr = tar::Header::new_gnu();
                file_hdr.set_size(data.len() as u64);
                file_hdr.set_mode(0o644);
                file_hdr.set_cksum();
                builder
                    .append_data(&mut file_hdr, "sub/payload", &data[..])
                    .unwrap();
                builder.finish().unwrap();
            }
            let chain_out = dir.path().join("chain-out");
            fs::create_dir_all(&chain_out).unwrap();
            assert!(extract_archive_safe(&chain_tar, &chain_out).is_err());
        }

        // 5) Chained dangling symlink escape must fail on Unix
        let dangling_tar = dir.path().join("dangling-escape.tar.gz");
        {
            let f = File::create(&dangling_tar).unwrap();
            let enc = GzEncoder::new(f, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut l1 = tar::Header::new_gnu();
            l1.set_entry_type(tar::EntryType::Symlink);
            l1.set_size(0);
            l1.set_mode(0o777);
            l1.set_cksum();
            builder.append_link(&mut l1, "a/b/c/l1", "../..").unwrap();
            let mut l2 = tar::Header::new_gnu();
            l2.set_entry_type(tar::EntryType::Symlink);
            l2.set_size(0);
            l2.set_mode(0o777);
            l2.set_cksum();
            builder
                .append_link(&mut l2, "a/l2", "b/c/l1/../../nonexistent")
                .unwrap();
            builder.finish().unwrap();
        }
        let dangling_out = dir.path().join("dangling-out");
        fs::create_dir_all(&dangling_out).unwrap();
        #[cfg(unix)]
        assert!(extract_archive_safe(&dangling_tar, &dangling_out).is_err());

        // 6) Symlink loop must fail on Unix
        let loop_tar = dir.path().join("loop.tar.gz");
        {
            let f = File::create(&loop_tar).unwrap();
            let enc = GzEncoder::new(f, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut l1 = tar::Header::new_gnu();
            l1.set_entry_type(tar::EntryType::Symlink);
            l1.set_size(0);
            l1.set_mode(0o777);
            l1.set_cksum();
            builder.append_link(&mut l1, "l1", "l2").unwrap();
            let mut l2 = tar::Header::new_gnu();
            l2.set_entry_type(tar::EntryType::Symlink);
            l2.set_size(0);
            l2.set_mode(0o777);
            l2.set_cksum();
            builder.append_link(&mut l2, "l2", "l1").unwrap();
            builder.finish().unwrap();
        }
        let loop_out = dir.path().join("loop-out");
        fs::create_dir_all(&loop_out).unwrap();
        #[cfg(unix)]
        assert!(extract_archive_safe(&loop_tar, &loop_out).is_err());

        // 7) Valid contained chained relative symlink must succeed
        let valid_chain_tar = dir.path().join("valid-chain.tar.gz");
        {
            let f = File::create(&valid_chain_tar).unwrap();
            let enc = GzEncoder::new(f, Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let payload = b"ok-chain";
            let mut file_hdr = tar::Header::new_gnu();
            file_hdr.set_size(payload.len() as u64);
            file_hdr.set_mode(0o644);
            file_hdr.set_cksum();
            builder
                .append_data(&mut file_hdr, "a/b/real", &payload[..])
                .unwrap();
            let mut l1 = tar::Header::new_gnu();
            l1.set_entry_type(tar::EntryType::Symlink);
            l1.set_size(0);
            l1.set_mode(0o777);
            l1.set_cksum();
            builder.append_link(&mut l1, "a/l1", "b").unwrap();
            let mut l2 = tar::Header::new_gnu();
            l2.set_entry_type(tar::EntryType::Symlink);
            l2.set_size(0);
            l2.set_mode(0o777);
            l2.set_cksum();
            builder.append_link(&mut l2, "l2", "a/l1/real").unwrap();
            builder.finish().unwrap();
        }
        let valid_chain_out = dir.path().join("valid-chain-out");
        fs::create_dir_all(&valid_chain_out).unwrap();
        extract_archive_safe(&valid_chain_tar, &valid_chain_out).unwrap();
        #[cfg(unix)]
        assert_eq!(fs::read(valid_chain_out.join("l2")).unwrap(), b"ok-chain");
    }

    #[test]
    fn windows_shim_filename_uses_repo_name_for_standalone_binary_and_stem_for_archive() {
        assert_eq!(
            windows_shim_filename(
                AssetKind::Binary,
                Path::new("/apps/jq/jq-windows-amd64.exe"),
                "jq"
            ),
            "jq.cmd"
        );
        assert_eq!(
            windows_shim_filename(
                AssetKind::Binary,
                Path::new("/apps/jq/jq-windows-amd64.exe"),
                "JQ.EXE"
            ),
            "jq.cmd"
        );
        assert_eq!(
            windows_shim_filename(
                AssetKind::Archive,
                Path::new("/apps/ripgrep/unpacked-14/rg.exe"),
                "ripgrep"
            ),
            "rg.cmd"
        );
    }

    #[test]
    fn find_app_bundle_and_parse_info_plist_executable() {
        let dir = TempDir::new().unwrap();
        let app_dir = dir.path().join("Foo.app");
        let macos_dir = app_dir.join("Contents/MacOS");
        fs::create_dir_all(&macos_dir).unwrap();
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key>
    <string>FooBin</string>
</dict>
</plist>"#;
        fs::write(app_dir.join("Contents/Info.plist"), xml).unwrap();
        fs::write(macos_dir.join("FooBin"), b"stub").unwrap();

        assert_eq!(find_app_bundle(dir.path(), "foo"), Some(app_dir.clone()));
        assert_eq!(parse_info_plist_executable(xml).as_deref(), Some("FooBin"));
        assert_eq!(
            parse_info_plist_executable(
                "<dict><key>CFBundleExecutable</key><string>../evil</string></dict>"
            ),
            None
        );
        assert_eq!(
            parse_info_plist_executable(
                "<dict><key>CFBundleExecutable</key><string>a/b</string></dict>"
            ),
            None
        );
    }

    #[test]
    fn windows_shim_slot_protects_foreign_cmd_and_allows_owned_shim() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("missing.cmd");
        assert_eq!(ensure_safe_windows_shim_slot(&missing, &[]).unwrap(), None);

        let owned = dir.path().join("owned.cmd");
        let owned_content = crate::platform::format_windows_cmd_shim(Path::new(
            r"C:\Users\me\AppData\Local\gitshelf\apps\rg\rg.exe",
        ));
        fs::write(&owned, &owned_content).unwrap();
        assert_eq!(
            ensure_safe_windows_shim_slot(&owned, &[]).unwrap(),
            Some(owned_content)
        );

        let foreign = dir.path().join("foreign.cmd");
        fs::write(&foreign, "@echo off\r\necho custom\r\n").unwrap();
        assert!(ensure_safe_windows_shim_slot(&foreign, &[]).is_err());
    }

    #[test]
    fn remove_owned_path_safe_handles_macos_app_and_windows_lnk_and_cmd_shim() {
        let dir = TempDir::new().unwrap();
        let apps_root = dir.path().join("apps");
        let bin_dir = dir.path().join("bin");
        let applications_dir = dir.path().join("applications");
        let icons_dir = dir.path().join("icons");
        fs::create_dir_all(&apps_root).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&applications_dir).unwrap();
        fs::create_dir_all(&icons_dir).unwrap();

        let owned_app = applications_dir.join("Demo.app");
        fs::create_dir_all(owned_app.join("Contents/MacOS")).unwrap();
        remove_owned_path_safe(
            &owned_app,
            &apps_root,
            &applications_dir,
            &icons_dir,
            &bin_dir,
        )
        .unwrap();
        assert!(!owned_app.exists());

        let foreign_app = dir.path().join("Outside.app");
        fs::create_dir_all(foreign_app.join("Contents/MacOS")).unwrap();
        remove_owned_path_safe(
            &foreign_app,
            &apps_root,
            &applications_dir,
            &icons_dir,
            &bin_dir,
        )
        .unwrap();
        assert!(foreign_app.exists());

        let owned_lnk = applications_dir.join("Demo.lnk");
        fs::write(&owned_lnk, b"lnk-stub").unwrap();
        remove_owned_path_safe(
            &owned_lnk,
            &apps_root,
            &applications_dir,
            &icons_dir,
            &bin_dir,
        )
        .unwrap();
        assert!(!owned_lnk.exists());

        let outside_txt = dir.path().join("notes.txt");
        fs::write(&outside_txt, b"keep").unwrap();
        remove_owned_path_safe(
            &outside_txt,
            &apps_root,
            &applications_dir,
            &icons_dir,
            &bin_dir,
        )
        .unwrap();
        assert!(outside_txt.exists());

        let owned_cmd = bin_dir.join("rg.cmd");
        fs::write(
            &owned_cmd,
            crate::platform::format_windows_cmd_shim(Path::new(r"C:\apps\rg\rg.exe")),
        )
        .unwrap();
        remove_owned_path_safe(
            &owned_cmd,
            &apps_root,
            &applications_dir,
            &icons_dir,
            &bin_dir,
        )
        .unwrap();
        assert!(!owned_cmd.exists());

        let foreign_cmd = bin_dir.join("user.cmd");
        fs::write(&foreign_cmd, "@echo off\r\necho user script\r\n").unwrap();
        remove_owned_path_safe(
            &foreign_cmd,
            &apps_root,
            &applications_dir,
            &icons_dir,
            &bin_dir,
        )
        .unwrap();
        assert!(foreign_cmd.exists());
    }

    #[test]
    fn paths_equal_ci_matches_case_variants_and_rejects_different_paths() {
        assert!(paths_equal_ci(
            Path::new("/Applications/GitShelf/MyApp.app"),
            Path::new("/applications/gitshelf/myapp.app")
        ));
        assert!(paths_equal_ci(
            Path::new(r"C:\Users\Me\AppData\Local\gitshelf\bin\RG.cmd"),
            Path::new(r"C:\Users\me\appdata\local\GitShelf\bin\rg.CMD")
        ));
        assert!(!paths_equal_ci(
            Path::new("/Applications/GitShelf/MyApp.app"),
            Path::new("/Applications/GitShelf/OtherApp.app")
        ));
    }
}
