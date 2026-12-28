// GitLab REST API v4 provider (gitlab.com and configurable HTTPS self-hosted instances).
// Preserves full group/subgroup namespaces in host-qualified owner strings.
use crate::{
    catalog::{CatalogFilter, SEARCH_PER_PAGE, SearchWindowCursor},
    config::AppConfig,
    db::StoreDb,
    github::{PagedRepos, infer_category, infer_format_tag, infer_platforms},
    models::{AppSummary, AuthProfile, ReleaseAsset, ReleaseInfo},
    sources::{Details, SourceProvider},
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use chrono::{Local, Utc};
use reqwest::StatusCode;
use serde::Deserialize;
use tokio::process::Command;
use url::Url;

pub const DEFAULT_HOST: &str = "gitlab.com";
const FRESH_CACHE_SECS: i64 = 15 * 60;
const STALE_CACHE_SECS: i64 = 7 * 24 * 60 * 60;

#[derive(Debug, thiserror::Error)]
#[error("Поиск GitLab временно ограничен (HTTP 429)")]
struct SearchLimited(i64);

pub struct GitLab {
    host: String,
    api_root: String,
    api: String,
    token: Option<String>,
}

fn valid(path: &str) -> bool {
    path.contains('/')
        && path.split('/').all(|p| {
            !matches!(p, "" | "." | "..")
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
        })
}

fn encode(path: &str) -> String {
    path.replace('/', "%2F")
}

fn resolve_avatar(host: &str, raw: Option<String>) -> String {
    let Some(url) = raw else {
        return String::new();
    };
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return trimmed.to_string();
    }
    if trimmed.starts_with('/') {
        return format!("https://{host}{trimmed}");
    }
    String::new()
}

#[derive(Deserialize)]
struct Project {
    path_with_namespace: String,
    name: String,
    description: Option<String>,
    topics: Option<Vec<String>>,
    star_count: u64,
    forks_count: u64,
    open_issues_count: Option<u64>,
    last_activity_at: Option<String>,
    default_branch: Option<String>,
    avatar_url: Option<String>,
    readme_url: Option<String>,
}

impl Project {
    fn summary(self, host: &str) -> Result<AppSummary> {
        ensure!(
            valid(&self.path_with_namespace),
            "Некорректный путь проекта GitLab"
        );
        let (group, repo) = self.path_with_namespace.rsplit_once('/').unwrap();
        let description = self.description.unwrap_or_default();
        let topics = self.topics.unwrap_or_default();
        Ok(AppSummary {
            owner: format!("{host}/{group}"),
            repo: repo.into(),
            name: self.name,
            category: infer_category(&topics, &description),
            platforms: infer_platforms(&topics, &description),
            best_format: infer_format_tag(&topics),
            description,
            stars: self.star_count,
            forks: self.forks_count,
            open_issues: self.open_issues_count.unwrap_or_default(),
            downloads: 0,
            latest_version: String::new(),
            license: "—".into(),
            pushed_at: self.last_activity_at.unwrap_or_default(),
            default_branch: self.default_branch.unwrap_or_else(|| "main".into()),
            avatar_url: resolve_avatar(host, self.avatar_url),
            is_new: false,
        })
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    name: Option<String>,
    description: Option<String>,
    released_at: String,
    upcoming_release: Option<bool>,
    assets: Links,
}

#[derive(Deserialize)]
struct Links {
    #[serde(default)]
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct Link {
    id: u64,
    url: String,
    direct_asset_url: Option<String>,
}

#[derive(Deserialize)]
struct GenericPackage {
    id: u64,
    name: String,
    version: String,
}

#[derive(Deserialize)]
struct GenericPackageFile {
    id: u64,
    file_name: String,
    size: Option<u64>,
}

impl Release {
    fn info(self, project: &str, id: u64) -> ReleaseInfo {
        let mut assets = Vec::<ReleaseAsset>::new();
        let mut add = |id, url: &str| {
            let Ok(parsed) = Url::parse(url) else { return };
            if parsed.scheme() != "https"
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.path().contains("/-/archive/")
            {
                return;
            }
            let Some(name) = parsed.path_segments().and_then(|mut s| s.next_back()) else {
                return;
            };
            if name.is_empty() || assets.iter().any(|a| a.browser_download_url == url) {
                return;
            }
            assets.push(ReleaseAsset {
                id,
                name: name.into(),
                size: 0,
                download_count: 0,
                browser_download_url: url.into(),
                content_type: "application/octet-stream".into(),
                digest: None,
            });
        };
        for link in self.assets.links {
            add(
                link.id,
                link.direct_asset_url
                    .as_deref()
                    .filter(|s| s.starts_with("https://"))
                    .unwrap_or(&link.url),
            );
        }
        let body = self.description.unwrap_or_default();
        let origin = project.split_once('/').unwrap().0;
        for word in body.split(|c: char| c.is_whitespace() || "()<>[]\"'".contains(c)) {
            if word.starts_with(&format!("https://{origin}/api/v4/projects/"))
                && word.contains("/packages/generic/")
            {
                add(0, word);
            }
        }
        let mut page = Url::parse(&format!("https://{project}/-/releases")).unwrap();
        page.path_segments_mut().unwrap().push(&self.tag_name);
        ReleaseInfo {
            id,
            tag_name: self.tag_name,
            name: self.name.unwrap_or_default(),
            body,
            draft: false,
            prerelease: false,
            published_at: self.released_at,
            html_url: page.into(),
            assets,
        }
    }
}

impl GitLab {
    pub fn normalize_host(input: &str) -> Result<String> {
        let input = input.trim().trim_end_matches('/');
        if input.is_empty() {
            return Ok(String::new());
        }
        let host = input
            .strip_prefix("https://")
            .unwrap_or(input)
            .to_ascii_lowercase();
        Self::new(&host, None)?;
        Ok(if host == DEFAULT_HOST {
            String::new()
        } else {
            host
        })
    }

    fn new(host: &str, token: Option<String>) -> Result<Self> {
        let url = Url::parse(&format!("https://{host}"))?;
        ensure!(
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.as_str() == format!("https://{host}/"),
            "Укажите имя сервера GitLab без пути"
        );
        let api_root = format!("https://{host}/api/v4");
        Ok(Self {
            host: host.into(),
            api: format!("{api_root}/projects"),
            api_root,
            token: token
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    pub fn configured() -> Result<Self> {
        Self::from_config(&AppConfig::load())
    }

    pub fn from_config(cfg: &AppConfig) -> Result<Self> {
        let host = cfg.gitlab_host.trim();
        if host.is_empty() {
            let tok = cfg.effective_gitlab_token(DEFAULT_HOST);
            return Self::new(DEFAULT_HOST, tok);
        }
        ensure!(
            host != "codeberg.org" && host != cfg.forge_host,
            "Для GitLab нужен отдельный сервер"
        );
        let tok = cfg.effective_gitlab_token(host);
        Self::new(host, tok)
    }

    pub fn for_owner(owner: &str) -> Option<Self> {
        Self::for_owner_with_config(owner, &AppConfig::load())
    }

    pub fn for_owner_with_config(owner: &str, cfg: &AppConfig) -> Option<Self> {
        let (host, _) = owner.split_once('/')?;
        if host == DEFAULT_HOST {
            return Self::new(DEFAULT_HOST, cfg.effective_gitlab_token(DEFAULT_HOST)).ok();
        }
        Self::from_config(cfg).ok().filter(|g| g.host == host)
    }

    pub fn with_token(host: &str, token: Option<String>) -> Result<Self> {
        let h = if host.trim().is_empty() {
            DEFAULT_HOST
        } else {
            host.trim()
        };
        Self::new(h, token)
    }

    /// Imports an existing token from `glab` CLI (`glab config get token --host <host>`).
    pub async fn import_from_glab_cli(host: &str) -> Result<String> {
        let target_host = if host.trim().is_empty() {
            DEFAULT_HOST
        } else {
            host.trim()
        };
        // Refresh expiring OAuth2 tokens in `glab` if applicable before reading the token.
        let _ = Command::new("glab")
            .args(["auth", "status", "--hostname", target_host])
            .output()
            .await;
        let output = Command::new("glab")
            .args(["config", "get", "token", "--host", target_host])
            .output()
            .await
            .context("не удалось запустить `glab` (проверьте, установлен ли GitLab CLI)")?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!("glab config get token не выполнен: {}", err.trim()));
        }
        let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if token.is_empty() || token == "null" {
            return Err(anyhow!(
                "glab CLI не вернул токен для {target_host} — выполните `glab auth login`"
            ));
        }
        Ok(token)
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(ref tok) = self.token {
            // `Authorization: Bearer` works for both GitLab PATs (`glpat-...`) and OAuth2 tokens
            // imported from `glab auth login` (whereas `PRIVATE-TOKEN` rejects OAuth2 with 401).
            req.header("Authorization", format!("Bearer {tok}"))
        } else {
            req
        }
    }

    fn project(&self, owner: &str, repo: &str) -> Result<String> {
        let (host, group) = owner.split_once('/').context("Нет адреса GitLab")?;
        let path = format!("{group}/{repo}");
        ensure!(
            host == self.host && valid(&path),
            "Некорректный проект GitLab"
        );
        Ok(format!("{}/{}", self.api, encode(&path)))
    }

    pub async fn fetch_profile(&self) -> Result<AuthProfile> {
        if self.token.is_none() {
            return Ok(AuthProfile::default());
        }
        #[derive(Deserialize)]
        struct GlUser {
            username: String,
            name: Option<String>,
            avatar_url: Option<String>,
        }
        let resp = self
            .apply_auth(crate::shared_http()?.get(format!("{}/user", self.api_root)))
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let detail = resp
                .json::<serde_json::Value>()
                .await
                .ok()
                .and_then(|v| {
                    v.get("error_description")
                        .or_else(|| v.get("message"))
                        .and_then(|s| s.as_str())
                        .map(|s| s.trim().to_string())
                })
                .filter(|s| !s.is_empty());
            if let Some(detail) = detail {
                return Err(anyhow!(
                    "Ошибка авторизации GitLab {} (HTTP {}): {}",
                    self.host,
                    status,
                    detail
                ));
            }
            return Err(anyhow!(
                "Недействительный токен GitLab {} (HTTP {})",
                self.host,
                status
            ));
        }
        let user: GlUser = resp.json().await?;
        Ok(AuthProfile {
            authenticated: true,
            login: user.username,
            name: user.name.unwrap_or_default(),
            avatar_url: resolve_avatar(&self.host, user.avatar_url),
            rate_remaining: 0,
            rate_limit: 0,
        })
    }

    async fn fetch_project(&self, project_url: &str) -> Result<Project> {
        let resp = self
            .apply_auth(crate::shared_http()?.get(project_url))
            .send()
            .await?;
        Ok(resp.error_for_status()?.json::<Project>().await?)
    }

    pub async fn is_starred(&self, owner: &str, repo: &str) -> Result<bool> {
        if self.token.is_none() {
            return Ok(false);
        }
        let Some((_, group)) = owner.split_once('/') else {
            return Ok(false);
        };
        let target_path = format!("{group}/{repo}");
        let resp = self
            .apply_auth(crate::shared_http()?.get(&self.api).query(&[
                ("starred", "true"),
                ("search", repo),
                ("per_page", "50"),
            ]))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(false);
        }
        let rows: Vec<Project> = resp.json().await.unwrap_or_default();
        Ok(rows
            .iter()
            .any(|p| p.path_with_namespace.eq_ignore_ascii_case(&target_path)))
    }

    pub async fn set_starred(&self, owner: &str, repo: &str, star: bool) -> Result<()> {
        if self.token.is_none() {
            return Err(anyhow!(
                "Для звёзд GitLab войдите в {} в настройках",
                self.host
            ));
        }
        let project = self.project(owner, repo)?;
        let action = if star { "star" } else { "unstar" };
        let resp = self
            .apply_auth(
                crate::shared_http()?
                    .post(format!("{project}/{action}"))
                    .header("Content-Length", "0"),
            )
            .send()
            .await?;
        if resp.status() == StatusCode::NOT_MODIFIED || resp.status().is_success() {
            Ok(())
        } else {
            Err(anyhow!(
                "Не удалось обновить звезду GitLab (HTTP {}). Проверьте scope `api`.",
                resp.status()
            ))
        }
    }

    pub async fn fetch_user_starred_page(&self, page: u32, per_page: u32) -> Result<PagedRepos> {
        if self.token.is_none() {
            return Ok(PagedRepos {
                items: Vec::new(),
                total_count: Some(0),
                raw_count: 0,
                has_next_page: false,
                min_stars: None,
            });
        }
        let page = page.max(1);
        let per_page = per_page.clamp(1, 100);
        let resp = self
            .apply_auth(crate::shared_http()?.get(&self.api).query(&[
                ("starred", "true"),
                ("order_by", "last_activity_at"),
                ("sort", "desc"),
                ("page", &page.to_string()),
                ("per_page", &per_page.to_string()),
            ]))
            .send()
            .await?
            .error_for_status()?;
        let next = resp.headers().get("x-next-page").map(|h| !h.is_empty());
        let rows: Vec<Project> = resp.json().await?;
        let raw_count = rows.len();
        let has_next_page = next.unwrap_or(raw_count == per_page as usize);
        let mut items = Vec::with_capacity(raw_count);
        for p in rows {
            if let Ok(summary) = p.summary(&self.host) {
                items.push(summary);
            }
        }
        Ok(PagedRepos {
            items,
            total_count: None,
            raw_count,
            has_next_page,
            min_stars: None,
        })
    }

    pub async fn releases(&self, owner: &str, repo: &str) -> Result<Vec<ReleaseInfo>> {
        let project = self.project(owner, repo)?;
        let resp = self
            .apply_auth(crate::shared_http()?.get(format!("{project}/releases?per_page=30")))
            .send()
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(vec![]);
        }
        let rows = resp.error_for_status()?.json::<Vec<Release>>().await?;
        Ok(rows
            .into_iter()
            .filter(|r| !r.upcoming_release.unwrap_or(false))
            .enumerate()
            .map(|(i, r)| r.info(&format!("{owner}/{repo}"), i as u64 + 1))
            .collect())
    }

    /// Fetches project releases and falls back to the Generic Package Registry
    /// when standard releases contain no downloadable assets.
    pub async fn releases_with_generic(&self, owner: &str, repo: &str) -> Result<Vec<ReleaseInfo>> {
        let mut releases = self.releases(owner, repo).await?;
        if !releases.iter().any(|r| !r.assets.is_empty())
            && let Ok(project) = self.project(owner, repo)
            && let Ok(pkg_rel) = self.fetch_generic_package_release(&project).await
        {
            merge_generic_package_release(&mut releases, pkg_rel);
        }
        Ok(releases)
    }

    /// Fetches downloadable files published in GitLab's Generic Package Registry independently of releases.
    async fn fetch_generic_package_release(&self, project: &str) -> Result<Option<ReleaseInfo>> {
        let resp = self
            .apply_auth(crate::shared_http()?.get(format!(
                "{project}/packages?package_type=generic&order_by=created_at&sort=desc&per_page=5"
            )))
            .send()
            .await?;
        if resp.status().is_server_error() || resp.status() == StatusCode::TOO_MANY_REQUESTS {
            anyhow::bail!("GitLab Generic Packages HTTP {}", resp.status().as_u16());
        }
        if !resp.status().is_success() {
            return Ok(None);
        }
        let pkgs: Vec<GenericPackage> = resp.json().await.unwrap_or_default();
        let Some(latest) = pkgs.into_iter().next() else {
            return Ok(None);
        };
        let files_resp = self
            .apply_auth(
                crate::shared_http()?
                    .get(format!("{project}/packages/{}/package_files", latest.id)),
            )
            .send()
            .await?;
        if files_resp.status().is_server_error()
            || files_resp.status() == StatusCode::TOO_MANY_REQUESTS
        {
            anyhow::bail!(
                "GitLab Generic Package files HTTP {}",
                files_resp.status().as_u16()
            );
        }
        if !files_resp.status().is_success() {
            return Ok(None);
        }
        let files: Vec<GenericPackageFile> = files_resp.json().await.unwrap_or_default();
        let assets: Vec<ReleaseAsset> = files
            .into_iter()
            .map(|f| {
                let encoded_pkg = url::form_urlencoded::byte_serialize(latest.name.as_bytes())
                    .collect::<String>();
                let encoded_ver = url::form_urlencoded::byte_serialize(latest.version.as_bytes())
                    .collect::<String>();
                let encoded_file = url::form_urlencoded::byte_serialize(f.file_name.as_bytes())
                    .collect::<String>();
                ReleaseAsset {
                    id: f.id,
                    name: f.file_name,
                    size: f.size.unwrap_or(0),
                    download_count: 0,
                    browser_download_url: format!(
                        "{project}/packages/generic/{encoded_pkg}/{encoded_ver}/{encoded_file}"
                    ),
                    content_type: "application/octet-stream".into(),
                    digest: None,
                }
            })
            .collect();
        if assets.is_empty() {
            return Ok(None);
        }
        Ok(Some(ReleaseInfo {
            id: latest.id,
            tag_name: latest.version,
            name: format!("Generic Package: {}", latest.name),
            body: String::new(),
            draft: false,
            prerelease: false,
            published_at: String::new(),
            html_url: String::new(),
            assets,
        }))
    }

    async fn readme(
        &self,
        project: &str,
        branch: &str,
        readme_url: Option<&str>,
    ) -> Result<String> {
        let mut candidates: Vec<String> = Vec::new();
        if let Some(url) = readme_url
            && let Some(file_name) = url.rsplit('/').next()
            && !file_name.is_empty()
        {
            candidates.push(file_name.to_string());
        }
        for name in ["README.md", "readme.md", "README.rst", "README"] {
            if !candidates.iter().any(|c| c == name) {
                candidates.push(name.to_string());
            }
        }
        let ref_name = if branch.is_empty() { "HEAD" } else { branch };
        let http = crate::shared_http()?;
        for name in candidates {
            let encoded_name = encode(&name);
            let resp = self
                .apply_auth(http.get(format!(
                    "{project}/repository/files/{encoded_name}/raw?ref={ref_name}"
                )))
                .send()
                .await?;
            if resp.status() == StatusCode::NOT_FOUND {
                continue;
            }
            if resp.status().is_server_error() || resp.status() == StatusCode::TOO_MANY_REQUESTS {
                anyhow::bail!("GitLab README HTTP {}", resp.status().as_u16());
            }
            if resp.status().is_success() {
                return Ok(resp.text().await?);
            }
        }
        Ok(String::new())
    }

    /// Cached & rate-limit-aware catalog search using SQLite `search_cache` + `429 Retry-After` pause.
    pub async fn catalog_page(
        &self,
        db: &StoreDb,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        force_refresh: bool,
    ) -> Result<(PagedRepos, String)> {
        let q = filter.query.trim();
        let direct_path = q
            .strip_prefix(&format!("https://{}/", self.host))
            .unwrap_or(q)
            .trim_end_matches('/')
            .strip_suffix(".git")
            .unwrap_or_else(|| {
                q.strip_prefix(&format!("https://{}/", self.host))
                    .unwrap_or(q)
                    .trim_end_matches('/')
            });
        if valid(direct_path) {
            return Ok((self.search(filter, cursor, true).await?.0, String::new()));
        }

        let key = format!(
            "gitlab:v1:{}:{}:{}:{}:{}",
            self.host,
            self.has_token() as u8,
            cursor.next_page,
            filter.sort_by == "updated",
            q
        );
        let pause_key = format!("gitlab:retry:{}", self.host);

        let load_cached = |ttl: i64| {
            let db_c = db.clone();
            let k = key.clone();
            async move {
                db_c.get_search_cache_async(k, ttl)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|json| serde_json::from_str::<PagedRepos>(&json).ok())
            }
        };

        let mut notice = String::new();
        let mut page = if !force_refresh && let Some(cached) = load_cached(FRESH_CACHE_SECS).await {
            cached
        } else {
            let mut until = db
                .get_search_cache_async(pause_key.clone(), i64::MAX)
                .await
                .ok()
                .flatten()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0);
            let mut result = None;
            if until <= Utc::now().timestamp() {
                let all = CatalogFilter {
                    platform: "all".into(),
                    category: "all".into(),
                    ..filter.clone()
                };
                match self.search(&all, cursor, false).await {
                    Ok((p, _)) => {
                        if let Ok(json) = serde_json::to_string(&p) {
                            let _ = db.put_search_cache_async(key.clone(), json).await;
                        }
                        result = Some(p);
                    }
                    Err(err) => match err.downcast_ref::<SearchLimited>() {
                        Some(limit) => {
                            until = limit.0;
                            let _ = db
                                .put_search_cache_async(pause_key.clone(), until.to_string())
                                .await;
                        }
                        None => return Err(err),
                    },
                }
            }
            if let Some(p) = result {
                p
            } else {
                let retry = chrono::DateTime::from_timestamp(until, 0)
                    .unwrap_or(chrono::DateTime::<Utc>::MAX_UTC)
                    .with_timezone(&Local)
                    .format("%d.%m %H:%M:%S")
                    .to_string();
                let hint = format!(
                    "Поиск GitLab ограничен (429). Повторите после {retry} или добавьте токен в настройках."
                );
                if let Some(stale) = load_cached(STALE_CACHE_SECS).await {
                    notice = format!("Из кэша. {hint}");
                    stale
                } else {
                    bail!("{hint}")
                }
            }
        };

        page.items.retain(|app| {
            (filter.platform == "all"
                || app.platforms.is_empty()
                || app
                    .platforms
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&filter.platform)))
                && (filter.category == "all" || app.category == filter.category)
        });
        Ok((page, notice))
    }
}

impl SourceProvider for GitLab {
    async fn search(
        &self,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        _: bool,
    ) -> Result<(PagedRepos, bool)> {
        let q = filter.query.trim();
        let path = q
            .strip_prefix(&format!("https://{}/", self.host))
            .unwrap_or(q)
            .trim_end_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let direct = valid(path);
        let client = crate::shared_http()?;
        let (projects, more) = if direct {
            let p = self
                .apply_auth(client.get(format!("{}/{}", self.api, encode(path))))
                .send()
                .await?
                .error_for_status()?
                .json::<Project>()
                .await?;
            (vec![p], false)
        } else {
            ensure!(
                !q.contains("://"),
                "Введите ссылку на проект выбранного сервера GitLab"
            );
            let sort = if filter.sort_by == "updated" {
                "last_activity_at"
            } else {
                "star_count"
            };
            let mut req = self.apply_auth(client.get(&self.api)).query(&[
                ("archived", "false"),
                ("order_by", sort),
                ("sort", "desc"),
                ("page", &cursor.next_page.to_string()),
                ("per_page", &SEARCH_PER_PAGE.to_string()),
            ]);
            if self.token.is_none() {
                req = req.query(&[("visibility", "public")]);
            }
            if !q.is_empty() {
                req = req.query(&[("search", q)]);
            }
            let res = req.send().await?;
            if res.status() == StatusCode::TOO_MANY_REQUESTS {
                let value = res
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|h| h.to_str().ok());
                return Err(SearchLimited(crate::http::parse_retry_after(
                    value,
                    Utc::now().timestamp(),
                ))
                .into());
            }
            let res = res.error_for_status()?;
            let next = res.headers().get("x-next-page").map(|h| !h.is_empty());
            let rows = res.json::<Vec<Project>>().await?;
            let more = next.unwrap_or(rows.len() == SEARCH_PER_PAGE as usize);
            (rows, more)
        };
        let raw_count = projects.len();
        let mut items = Vec::new();
        for p in projects {
            let app = p.summary(&self.host)?;
            if direct
                || ((filter.platform == "all"
                    || app.platforms.is_empty()
                    || app
                        .platforms
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&filter.platform)))
                    && (filter.category == "all" || app.category == filter.category))
            {
                items.push(app);
            }
        }
        Ok((
            PagedRepos {
                items,
                has_next_page: more,
                raw_count,
                total_count: None,
                min_stars: None,
            },
            false,
        ))
    }

    async fn fetch_details(&self, app: &AppSummary) -> Result<Details> {
        let project_url = self.project(&app.owner, &app.repo)?;
        let (meta_res, releases_res, pkg_res, starred_res) = tokio::join!(
            self.fetch_project(&project_url),
            self.releases(&app.owner, &app.repo),
            self.fetch_generic_package_release(&project_url),
            self.is_starred(&app.owner, &app.repo)
        );

        let meta_err = meta_res.as_ref().err().map(ToString::to_string);
        let (summary, readme_url) = match meta_res {
            Ok(proj) => {
                let ru = proj.readme_url.clone();
                (proj.summary(&self.host).unwrap_or_else(|_| app.clone()), ru)
            }
            Err(_) => (app.clone(), None),
        };

        let readme_res = self
            .readme(&project_url, &summary.default_branch, readme_url.as_deref())
            .await;

        if meta_err.is_some()
            && readme_res.is_err()
            && let Err(rel_err) = releases_res
        {
            return Err(rel_err.context(format!(
                "Не удалось загрузить карточку {}/{}",
                app.owner, app.repo
            )));
        }

        let partial_error = match (&releases_res, &meta_err, &readme_res) {
            (Err(e), _, _) => Some(e.to_string()),
            (_, Some(e), _) => Some(e.clone()),
            (_, _, Err(e)) => Some(e.to_string()),
            _ => None,
        };

        let mut releases = releases_res.unwrap_or_default();
        if let Ok(pkg_rel) = pkg_res {
            merge_generic_package_release(&mut releases, pkg_rel);
        }

        Ok(Details {
            app: summary,
            readme: readme_res.unwrap_or_default(),
            releases,
            starred: starred_res.unwrap_or(false),
            partial_error,
        })
    }
}

fn merge_generic_package_release(releases: &mut Vec<ReleaseInfo>, pkg_rel: Option<ReleaseInfo>) {
    if let Some(pkg) = pkg_rel
        && !releases.iter().any(|r| !r.assets.is_empty())
    {
        releases.push(pkg);
    }
}

impl GitLab {
    pub async fn fetch_details_cached(&self, db: &StoreDb, app: &AppSummary) -> Result<Details> {
        let cache_key = format!("gitlab:v1:detail:{}", app.full_name().to_ascii_lowercase());
        if let Ok(Some(raw)) = db.get_search_cache_async(cache_key.clone(), 300).await
            && let Ok(mut cached) = serde_json::from_str::<Details>(&raw)
            && cached.partial_error.is_none()
        {
            if self.has_token() {
                cached.starred = self
                    .is_starred(&app.owner, &app.repo)
                    .await
                    .unwrap_or(false);
            }
            return Ok(cached);
        }
        let details = self.fetch_details(app).await?;
        if details.partial_error.is_none()
            && let Ok(raw) = serde_json::to_string(&details)
        {
            let _ = db.put_search_cache_async(cache_key, raw).await;
        }
        Ok(details)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{header, method, path, query_param},
    };

    #[tokio::test]
    async fn public_search_and_nested_project() {
        let server = MockServer::start().await;
        let lab = GitLab {
            host: "git.example.org".into(),
            api_root: format!("{}/api/v4", server.uri()),
            api: format!("{}/api/v4/projects", server.uri()),
            token: None,
        };
        let project = json!({
            "name":"Tool",
            "path_with_namespace":"group/sub/tool",
            "star_count":42,
            "forks_count":3,
            "avatar_url":"/uploads/-/system/project/avatar/1/logo.png"
        });
        Mock::given(path("/api/v4/projects"))
            .and(query_param("order_by", "last_activity_at"))
            .and(query_param("search", "Tool"))
            .and(query_param("page", "1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("x-next-page", "2")
                    .set_body_json(json!([project])),
            )
            .expect(1)
            .mount(&server)
            .await;
        let mut f = CatalogFilter {
            query: "Tool".into(),
            sort_by: "updated".into(),
            ..Default::default()
        };
        let cursor = SearchWindowCursor::default();
        let (p, _) = lab.search(&f, &cursor, true).await.unwrap();
        assert!(p.has_next_page);
        assert_eq!(p.items[0].full_name(), "git.example.org/group/sub/tool");
        assert_eq!(
            p.items[0].avatar_url,
            "https://git.example.org/uploads/-/system/project/avatar/1/logo.png"
        );
        let base = "/api/v4/projects/group%2Fsub%2Ftool";
        Mock::given(path(base))
            .respond_with(ResponseTemplate::new(200).set_body_json(project))
            .mount(&server)
            .await;
        f.query = "https://git.example.org/group/sub/tool.git".into();
        let (p, _) = lab.search(&f, &cursor, true).await.unwrap();
        assert!(!p.has_next_page);
        Mock::given(path(format!("{base}/repository/files/README.md/raw")))
            .and(query_param("ref", "main"))
            .respond_with(ResponseTemplate::new(200).set_body_string("# Tool"))
            .mount(&server)
            .await;
        Mock::given(path(format!("{base}/releases"))).respond_with(ResponseTemplate::new(200).set_body_json(json!([{"tag_name":"v1","released_at":"2026-12-01T00:00:00Z","description":"[App](https://git.example.org/api/v4/projects/2/packages/generic/app/v1/app.AppImage)","assets":{"links":[{"id":4,"url":"https://example.org/tool-linux.tar.gz"},{"id":5,"url":"http://example.org/file"},{"id":6,"url":"https://git.example.org/group/sub/tool/-/archive/v1/sources.zip"}]}}]))).mount(&server).await;
        Mock::given(path(format!("{base}/packages")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        let details = lab.fetch_details(&p.items[0]).await.unwrap();
        assert_eq!(details.readme, "# Tool");
        assert_eq!(details.releases[0].assets.len(), 2);
        assert_eq!(details.releases[0].assets[1].name, "app.AppImage");
        assert!(lab.project("other.org/group", "tool").is_err());
        assert!(!valid("group/../tool"));
    }

    #[tokio::test]
    async fn untagged_projects_stay_visible_on_macos_and_windows_while_linux_only_filtered() {
        let server = MockServer::start().await;
        let lab = GitLab {
            host: "git.example.org".into(),
            api_root: format!("{}/api/v4", server.uri()),
            api: format!("{}/api/v4/projects", server.uri()),
            token: None,
        };
        let untagged = json!({
            "name": "Generic",
            "path_with_namespace": "team/generic",
            "star_count": 10,
            "forks_count": 1
        });
        let linux_only = json!({
            "name": "LinuxOnly",
            "path_with_namespace": "team/linux-only",
            "description": "Linux desktop utility",
            "star_count": 5,
            "forks_count": 0
        });
        Mock::given(path("/api/v4/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([untagged, linux_only])))
            .mount(&server)
            .await;

        let cursor = SearchWindowCursor::default();
        for platform in ["macos", "windows"] {
            let filter = CatalogFilter {
                platform: platform.into(),
                ..Default::default()
            };
            let (page, _) = lab.search(&filter, &cursor, false).await.unwrap();
            let names: Vec<_> = page.items.iter().map(|a| a.repo.as_str()).collect();
            assert_eq!(names, vec!["generic"]);
        }

        let linux_filter = CatalogFilter {
            platform: "linux".into(),
            ..Default::default()
        };
        let (linux_page, _) = lab.search(&linux_filter, &cursor, false).await.unwrap();
        assert_eq!(linux_page.items.len(), 2);
    }

    #[tokio::test]
    async fn authenticated_profile_stars_generic_packages_and_cache() {
        let server = MockServer::start().await;
        let lab = GitLab {
            host: "git.example.org".into(),
            api_root: format!("{}/api/v4", server.uri()),
            api: format!("{}/api/v4/projects", server.uri()),
            token: Some("glpat-secret".into()),
        };

        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .and(header("Authorization", "Bearer glpat-secret"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "username": "astro",
                "name": "Astro",
                "avatar_url": "/uploads/avatar.png"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let prof = lab.fetch_profile().await.unwrap();
        assert!(prof.authenticated);
        assert_eq!(prof.login, "astro");
        assert_eq!(
            prof.avatar_url,
            "https://git.example.org/uploads/avatar.png"
        );

        Mock::given(method("POST"))
            .and(path("/api/v4/projects/team%2Fapp/star"))
            .and(header("Authorization", "Bearer glpat-secret"))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&server)
            .await;
        lab.set_starred("git.example.org/team", "app", true)
            .await
            .unwrap();

        // Generic Package Registry fallback when project has no releases
        Mock::given(path("/api/v4/projects/team%2Fapp"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "name": "app",
                "path_with_namespace": "team/app",
                "star_count": 10,
                "forks_count": 1,
                "default_branch": "main"
            })))
            .mount(&server)
            .await;
        Mock::given(path("/api/v4/projects/team%2Fapp/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        Mock::given(path("/api/v4/projects/team%2Fapp/packages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 9, "name": "app", "version": "1.2.0"}
            ])))
            .mount(&server)
            .await;
        Mock::given(path("/api/v4/projects/team%2Fapp/packages/9/package_files"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 101, "file_name": "app-1.2.0-x86_64.AppImage", "size": 5242880}
            ])))
            .mount(&server)
            .await;
        Mock::given(path(
            "/api/v4/projects/team%2Fapp/repository/files/README.md/raw",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_string("# App"))
        .mount(&server)
        .await;
        Mock::given(path("/api/v4/projects"))
            .and(query_param("starred", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"name": "app", "path_with_namespace": "team/app", "star_count": 10, "forks_count": 1}
            ])))
            .mount(&server)
            .await;

        let summary = AppSummary {
            owner: "git.example.org/team".into(),
            repo: "app".into(),
            name: "app".into(),
            description: String::new(),
            category: "utils".into(),
            platforms: vec!["linux".into()],
            stars: 10,
            forks: 1,
            open_issues: 0,
            downloads: 0,
            latest_version: String::new(),
            best_format: "AppImage".into(),
            license: "MIT".into(),
            pushed_at: String::new(),
            default_branch: "main".into(),
            is_new: false,
            avatar_url: String::new(),
        };
        let details = lab.fetch_details(&summary).await.unwrap();
        assert!(details.starred);
        assert_eq!(details.releases.len(), 1);
        assert_eq!(details.releases[0].tag_name, "1.2.0");
        assert_eq!(
            details.releases[0].assets[0].name,
            "app-1.2.0-x86_64.AppImage"
        );

        assert_eq!(GitLab::normalize_host("https://gitlab.com/").unwrap(), "");
        assert_eq!(
            GitLab::normalize_host("https://git.company.io/").unwrap(),
            "git.company.io"
        );
    }

    #[tokio::test]
    async fn fetch_profile_surfaces_granular_scope_error_detail() {
        let server = MockServer::start().await;
        let lab = GitLab {
            host: "gitlab.com".into(),
            api_root: format!("{}/api/v4", server.uri()),
            api: format!("{}/api/v4/projects", server.uri()),
            token: Some("oauth-or-pat".into()),
        };
        Mock::given(method("GET"))
            .and(path("/api/v4/user"))
            .and(header("Authorization", "Bearer oauth-or-pat"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "error": "insufficient_granular_scope",
                "error_description": "requires [User: Read]"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let err = lab.fetch_profile().await.unwrap_err().to_string();
        assert!(err.contains("403"), "unexpected error: {err}");
        assert!(
            err.contains("requires [User: Read]"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn transient_503_not_cached_and_generic_pkg_checks_all_releases() {
        let server = MockServer::start().await;
        let dir = tempfile::TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("gitlab.db")).unwrap();
        let lab = GitLab {
            host: "git.example.org".into(),
            api_root: format!("{}/api/v4", server.uri()),
            api: format!("{}/api/v4/projects", server.uri()),
            token: None,
        };
        let summary = AppSummary {
            owner: "git.example.org/team".into(),
            repo: "tool".into(),
            name: "tool".into(),
            description: String::new(),
            category: "utils".into(),
            platforms: vec!["linux".into()],
            stars: 5,
            forks: 0,
            open_issues: 0,
            downloads: 0,
            latest_version: String::new(),
            best_format: String::new(),
            license: "MIT".into(),
            pushed_at: String::new(),
            default_branch: "main".into(),
            is_new: false,
            avatar_url: String::new(),
        };

        // First request: project OK, README OK, releases 503 -> partial_error set & NOT cached
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/team%2Ftool"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "name": "tool",
                "path_with_namespace": "team/tool",
                "default_branch": "main",
                "star_count": 5,
                "forks_count": 0
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/api/v4/projects/team%2Ftool/repository/files/README.md/raw",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_string("# Tool"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/team%2Ftool/releases"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/team%2Ftool/packages"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 99, "name": "pkg", "version": "0.1.0"}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/api/v4/projects/team%2Ftool/packages/99/package_files",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": 1, "file_name": "pkg-0.1.0.AppImage", "size": 100}
            ])))
            .mount(&server)
            .await;

        let partial = lab.fetch_details_cached(&db, &summary).await.unwrap();
        assert!(partial.partial_error.is_some());

        // Second request: releases recovers with v2.0 (empty) + v1.0 (has asset).
        // Because v1.0 has an asset, generic package must NOT be appended (consistent with releases_with_generic).
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/team%2Ftool/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"tag_name": "v2.0", "name": "v2.0", "released_at": "2026-12-02T00:00:00Z", "assets": {"links": []}},
                {"tag_name": "v1.0", "name": "v1.0", "released_at": "2026-12-01T00:00:00Z", "assets": {"links": [
                    {"id": 7, "url": "https://git.example.org/tool-v1.0-x86_64.AppImage", "direct_asset_url": "https://git.example.org/tool-v1.0-x86_64.AppImage"}
                ]}}
            ])))
            .mount(&server)
            .await;

        let recovered = lab.fetch_details_cached(&db, &summary).await.unwrap();
        assert!(
            recovered.partial_error.is_none(),
            "unexpected partial_error: {:?}",
            recovered.partial_error
        );
        assert_eq!(recovered.releases.len(), 2);
        assert!(recovered.releases.iter().all(|r| r.tag_name != "0.1.0"));
    }

    #[tokio::test]
    #[ignore = "requires gitlab.com"]
    async fn live_gitlab() {
        let lab = GitLab::new(DEFAULT_HOST, None).unwrap();
        let filter = CatalogFilter {
            query: "gitlab-org/cli".into(),
            ..Default::default()
        };
        let (page, _) = lab
            .search(&filter, &SearchWindowCursor::default(), true)
            .await
            .unwrap();
        let details = lab.fetch_details(&page.items[0]).await.unwrap();
        assert!(!details.readme.is_empty());
        assert!(!details.releases.is_empty());
    }
}
