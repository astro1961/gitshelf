use crate::db::StoreDb;
use crate::models::{AppSummary, AuthProfile, DeviceFlowStart, ReleaseAsset, ReleaseInfo};
use anyhow::{Context, Result, anyhow};
use reqwest::header::{ACCEPT, AUTHORIZATION, ETAG, IF_NONE_MATCH, LINK, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tokio::process::Command;

const DEFAULT_API_BASE: &str = "https://api.github.com";
const DEFAULT_OAUTH_BASE: &str = "https://github.com";
const SEARCH_CACHE_TTL_SECS: i64 = 900; // 15 minutes

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PagedRepos {
    pub items: Vec<AppSummary>,
    pub total_count: Option<u64>,
    pub raw_count: usize,
    pub has_next_page: bool,
    pub min_stars: Option<u64>,
}

#[derive(Clone)]
pub struct GitHubClient {
    http: Client,
    api_base: String,
    oauth_base: String,
    token: Arc<Mutex<Option<String>>>,
    rate_info: Arc<Mutex<(u32, u32)>>, // (remaining, limit)
    db: StoreDb,
}

impl GitHubClient {
    pub fn new(db: StoreDb, token: Option<String>) -> Result<Self> {
        Self::with_bases(db, token, DEFAULT_API_BASE, DEFAULT_OAUTH_BASE)
    }

    pub fn with_bases(
        db: StoreDb,
        token: Option<String>,
        api_base: &str,
        oauth_base: &str,
    ) -> Result<Self> {
        let http = crate::shared_http()?;
        let initial_limit = if token.is_some() { 5000 } else { 60 };
        Ok(Self {
            http,
            api_base: api_base.trim_end_matches('/').to_string(),
            oauth_base: oauth_base.trim_end_matches('/').to_string(),
            token: Arc::new(Mutex::new(token)),
            rate_info: Arc::new(Mutex::new((initial_limit, initial_limit))),
            db,
        })
    }

    pub fn set_token(&self, token: Option<String>) {
        let mut guard = self.token.lock().unwrap();
        *guard = token.filter(|t| !t.trim().is_empty());
    }

    pub fn current_token(&self) -> Option<String> {
        self.token.lock().unwrap().clone()
    }

    pub fn rate_limit(&self) -> (u32, u32) {
        *self.rate_info.lock().unwrap()
    }

    fn apply_headers(
        &self,
        mut req: reqwest::RequestBuilder,
        accept: &str,
    ) -> reqwest::RequestBuilder {
        req = req
            .header(USER_AGENT, concat!("gitshelf/", env!("CARGO_PKG_VERSION")))
            .header(ACCEPT, accept);
        if let Some(tok) = self.current_token() {
            req = req.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        req
    }

    fn record_rate_headers(&self, headers: &reqwest::header::HeaderMap) {
        let rem = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        let lim = headers
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        if let (Some(r), Some(l)) = (rem, lim) {
            *self.rate_info.lock().unwrap() = (r, l);
        }
    }

    /// Parses either `https://github.com/owner/repo` or `owner/repo`.
    pub fn parse_repo_input(input: &str) -> Option<(String, String)> {
        let trimmed = input.trim().trim_end_matches('/');
        if trimmed.is_empty() || trimmed.contains(' ') {
            return None;
        }
        let cleaned = if let Some(rest) = trimmed
            .strip_prefix("https://github.com/")
            .or_else(|| trimmed.strip_prefix("http://github.com/"))
            .or_else(|| trimmed.strip_prefix("github.com/"))
        {
            rest
        } else {
            trimmed
        };
        let parts: Vec<&str> = cleaned.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 {
            let owner = parts[0].trim();
            let repo = parts[1].trim().trim_end_matches(".git");
            if is_valid_slug(owner) && is_valid_slug(repo) {
                return Some((owner.to_string(), repo.to_string()));
            }
        }
        None
    }

    /// Imports an existing token from the installed `gh` CLI (`gh auth token`).
    pub async fn import_from_gh_cli() -> Result<String> {
        let output = Command::new("gh")
            .args(["auth", "token"])
            .output()
            .await
            .context(
                "не удалось запустить `gh auth token` (проверьте, установлен ли GitHub CLI)",
            )?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!("gh auth token не выполнен: {}", err.trim()));
        }
        let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if token.is_empty() {
            return Err(anyhow!(
                "gh CLI вернул пустой токен — выполните `gh auth login`"
            ));
        }
        Ok(token)
    }

    /// Starts GitHub OAuth Device Flow (`POST /login/device/code`).
    pub async fn start_device_flow(&self, client_id: &str) -> Result<DeviceFlowStart> {
        let url = format!("{}/login/device/code", self.oauth_base);
        let resp = self
            .http
            .post(url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, concat!("gitshelf/", env!("CARGO_PKG_VERSION")))
            .form(&[("client_id", client_id), ("scope", "public_repo read:user")])
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(anyhow!("GitHub Device Flow error: HTTP {}", resp.status()));
        }
        let data: DeviceFlowStart = resp.json().await?;
        Ok(data)
    }

    /// Single poll step for GitHub OAuth Device Flow (`POST /login/oauth/access_token`).
    /// Returns `Ok(Some(token))` once authorized, `Ok(None)` while still pending.
    pub async fn poll_device_token(
        &self,
        client_id: &str,
        device_code: &str,
    ) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct TokenResp {
            access_token: Option<String>,
            error: Option<String>,
        }
        let url = format!("{}/login/oauth/access_token", self.oauth_base);
        let resp = self
            .http
            .post(url)
            .header(ACCEPT, "application/json")
            .header(USER_AGENT, concat!("gitshelf/", env!("CARGO_PKG_VERSION")))
            .form(&[
                ("client_id", client_id),
                ("device_code", device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await?;
        let parsed: TokenResp = resp.json().await?;
        if let Some(tok) = parsed.access_token {
            return Ok(Some(tok));
        }
        match parsed.error.as_deref() {
            Some("authorization_pending") | Some("slow_down") => Ok(None),
            Some(err) => Err(anyhow!("Ошибка OAuth Device Flow: {err}")),
            None => Ok(None),
        }
    }

    pub async fn fetch_profile(&self) -> Result<AuthProfile> {
        let Some(tok) = self.current_token() else {
            let (rem, lim) = self.rate_limit();
            return Ok(AuthProfile {
                authenticated: false,
                rate_remaining: rem,
                rate_limit: lim,
                ..Default::default()
            });
        };
        self.verify_token(&tok).await
    }

    /// Validates a candidate GitHub token against `/user` without mutating the active client token.
    pub async fn verify_token(&self, token: &str) -> Result<AuthProfile> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            let (rem, lim) = self.rate_limit();
            return Ok(AuthProfile {
                authenticated: false,
                rate_remaining: rem,
                rate_limit: lim,
                ..Default::default()
            });
        }

        #[derive(Deserialize)]
        struct GhUser {
            login: String,
            name: Option<String>,
            avatar_url: Option<String>,
        }

        let url = format!("{}/user", self.api_base);
        let resp = self
            .http
            .get(url)
            .header(USER_AGENT, concat!("gitshelf/", env!("CARGO_PKG_VERSION")))
            .header(ACCEPT, "application/vnd.github+json")
            .header(AUTHORIZATION, format!("Bearer {trimmed}"))
            .send()
            .await?;
        let rem = resp
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        let lim = resp
            .headers()
            .get("x-ratelimit-limit")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u32>().ok());
        if !resp.status().is_success() {
            return Err(anyhow!(
                "Недействительный токен GitHub (HTTP {})",
                resp.status()
            ));
        }
        if let (Some(r), Some(l)) = (rem, lim) {
            *self.rate_info.lock().unwrap() = (r, l);
        }
        let user: GhUser = resp.json().await?;
        let (rate_remaining, rate_limit) = self.rate_limit();
        Ok(AuthProfile {
            authenticated: true,
            login: user.login,
            name: user.name.unwrap_or_default(),
            avatar_url: user.avatar_url.unwrap_or_default(),
            rate_remaining,
            rate_limit,
        })
    }

    pub async fn is_starred(&self, owner: &str, repo: &str) -> Result<bool> {
        if self.current_token().is_none() {
            return Ok(false);
        }
        let url = format!("{}/user/starred/{}/{}", self.api_base, owner, repo);
        let resp = self
            .apply_headers(self.http.get(url), "application/vnd.github+json")
            .send()
            .await?;
        self.record_rate_headers(resp.headers());
        Ok(resp.status() == StatusCode::NO_CONTENT)
    }

    pub async fn set_starred(&self, owner: &str, repo: &str, star: bool) -> Result<()> {
        if self.current_token().is_none() {
            return Err(anyhow!(
                "Для постановки звёзд войдите в GitHub в настройках"
            ));
        }
        let url = format!("{}/user/starred/{}/{}", self.api_base, owner, repo);
        let req = if star {
            self.http.put(url).header("Content-Length", "0")
        } else {
            self.http.delete(url)
        };
        let resp = self
            .apply_headers(req, "application/vnd.github+json")
            .send()
            .await?;
        self.record_rate_headers(resp.headers());
        if resp.status() == StatusCode::NO_CONTENT || resp.status().is_success() {
            Ok(())
        } else {
            Err(anyhow!(
                "Не удалось обновить звезду (HTTP {}). Проверьте scope `public_repo`.",
                resp.status()
            ))
        }
    }

    pub async fn fetch_user_starred(&self) -> Result<Vec<AppSummary>> {
        Ok(self.fetch_user_starred_page(1, 30).await?.items)
    }

    pub async fn fetch_user_starred_page(&self, page: u32, per_page: u32) -> Result<PagedRepos> {
        if self.current_token().is_none() {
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
        let url = format!(
            "{}/user/starred?per_page={}&sort=updated&page={}",
            self.api_base, per_page, page
        );
        let resp = self
            .apply_headers(self.http.get(url), "application/vnd.github+json")
            .send()
            .await?;
        self.record_rate_headers(resp.headers());
        if resp.status() == StatusCode::FORBIDDEN || resp.status() == StatusCode::TOO_MANY_REQUESTS
        {
            return Err(anyhow!(
                "Лимит GitHub API исчерпан (HTTP {}). Подождите немного и нажмите «Повторить».",
                resp.status().as_u16()
            ));
        }
        if !resp.status().is_success() {
            return Err(anyhow!("Ошибка загрузки звёзд (HTTP {})", resp.status()));
        }
        let link_next = link_header_has_next(resp.headers());
        let raw_items: Vec<GhRepo> = resp.json().await?;
        let raw_count = raw_items.len();
        let min_stars = raw_items.iter().filter_map(|r| r.stargazers_count).min();
        let has_next_page = match link_next {
            Some(v) => v,
            None => raw_count >= per_page as usize,
        };
        Ok(PagedRepos {
            items: raw_items.into_iter().map(Into::into).collect(),
            total_count: None,
            raw_count,
            has_next_page,
            min_stars,
        })
    }

    pub async fn search_repositories(&self, query: &str, sort: &str) -> Result<Vec<AppSummary>> {
        Ok(self
            .search_repositories_page(query, sort, 1, 30, false)
            .await?
            .items)
    }

    pub async fn search_repositories_page(
        &self,
        query: &str,
        sort: &str,
        page: u32,
        per_page: u32,
        filter_non_apps: bool,
    ) -> Result<PagedRepos> {
        self.search_page(query, sort, page, per_page, filter_non_apps, true)
            .await
    }

    pub async fn search_repositories_page_fresh(
        &self,
        query: &str,
        sort: &str,
        page: u32,
        per_page: u32,
        filter_non_apps: bool,
    ) -> Result<PagedRepos> {
        self.search_page(query, sort, page, per_page, filter_non_apps, false)
            .await
    }

    pub async fn refresh_news(&self) -> Result<()> {
        use crate::catalog::{CatalogFilter, SEARCH_PER_PAGE, build_github_search_plan};
        let filter = CatalogFilter {
            nav_section: "new".into(),
            ..Default::default()
        };
        let plan = build_github_search_plan(&filter, false, None).context("Нет запроса новинок")?;
        let page = self
            .search_page(
                &plan.query,
                plan.sort,
                1,
                SEARCH_PER_PAGE,
                plan.filter_non_apps,
                false,
            )
            .await?;
        self.db
            .record_news_async(page.items, crate::db::NewsBatch::Refresh)
            .await
    }

    async fn search_page(
        &self,
        query: &str,
        sort: &str,
        page: u32,
        per_page: u32,
        filter_non_apps: bool,
        use_cache: bool,
    ) -> Result<PagedRepos> {
        if page <= 1
            && let Some((owner, repo)) = Self::parse_repo_input(query)
        {
            let single = self.fetch_repository(&owner, &repo).await?;
            let stars = single.stars;
            return Ok(PagedRepos {
                items: vec![single],
                total_count: Some(1),
                raw_count: 1,
                has_next_page: false,
                min_stars: Some(stars),
            });
        }

        let page = page.max(1);
        let per_page = per_page.clamp(1, 100);
        let gh_sort = match sort {
            "updated" => "updated",
            _ => "stars",
        };
        let cache_key = format!(
            "search:v2:{}:{}:{}:{}:{}",
            gh_sort, per_page, page, filter_non_apps as u8, query
        );
        if use_cache
            && let Ok(Some(cached_json)) = self
                .db
                .get_search_cache_async(cache_key.clone(), SEARCH_CACHE_TTL_SECS)
                .await
            && let Ok(cached_page) = serde_json::from_str::<PagedRepos>(&cached_json)
        {
            return Ok(cached_page);
        }

        #[derive(Deserialize)]
        struct SearchResp {
            total_count: Option<u64>,
            items: Vec<GhRepo>,
        }

        let url = format!(
            "{}/search/repositories?q={}&sort={}&order=desc&per_page={}&page={}",
            self.api_base,
            urlencoding(query),
            gh_sort,
            per_page,
            page
        );
        let resp = self
            .apply_headers(self.http.get(url), "application/vnd.github+json")
            .send()
            .await?;
        self.record_rate_headers(resp.headers());

        if page > 1 && resp.status() == StatusCode::UNPROCESSABLE_ENTITY {
            // GitHub Search API returns 422 once page*per_page crosses 1000 results
            return Ok(PagedRepos {
                items: Vec::new(),
                total_count: None,
                raw_count: 0,
                has_next_page: false,
                min_stars: None,
            });
        }
        if resp.status() == StatusCode::FORBIDDEN || resp.status() == StatusCode::TOO_MANY_REQUESTS
        {
            let hint = if self.current_token().is_none() {
                "Лимит поиска GitHub API (10 req/мин для гостя). Войдите в GitHub в настройках или нажмите «Повторить» через минуту."
            } else {
                "Лимит поиска GitHub API (30 req/мин). Подождите немного и нажмите «Повторить»."
            };
            return Err(anyhow!("{hint}"));
        }
        if !resp.status().is_success() {
            return Err(anyhow!("Ошибка поиска GitHub (HTTP {})", resp.status()));
        }

        let link_next = link_header_has_next(resp.headers());
        let data: SearchResp = resp.json().await?;
        let raw_count = data.items.len();
        let min_stars = data.items.iter().filter_map(|r| r.stargazers_count).min();
        let fetched_so_far = (page as u64).saturating_mul(per_page as u64);
        let under_total = data.total_count.map(|t| fetched_so_far < t).unwrap_or(true);
        let has_next_page = raw_count >= per_page as usize
            && under_total
            && fetched_so_far < 1000
            && link_next.unwrap_or(true);

        let items: Vec<AppSummary> = data
            .items
            .into_iter()
            .filter(|r| !filter_non_apps || !is_likely_non_app(r))
            .map(Into::into)
            .collect();

        let paged = PagedRepos {
            items,
            total_count: data.total_count,
            raw_count,
            has_next_page,
            min_stars,
        };
        if let Ok(json) = serde_json::to_string(&paged) {
            let _ = self.db.put_search_cache_async(cache_key, json).await;
        }
        Ok(paged)
    }

    pub async fn fetch_repository(&self, owner: &str, repo: &str) -> Result<AppSummary> {
        let full = format!("{owner}/{repo}");
        let cached = self
            .db
            .get_repo_cache_async(full.clone())
            .await
            .ok()
            .flatten();
        let url = format!("{}/repos/{}/{}", self.api_base, owner, repo);

        let mut req = self.apply_headers(self.http.get(url), "application/vnd.github+json");
        if let Some(ref c) = cached
            && let Some(ref etag) = c.etag
        {
            req = req.header(IF_NONE_MATCH, etag);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                if let Some(c) = cached {
                    return Ok(c.value);
                }
                return Err(err.into());
            }
        };
        self.record_rate_headers(resp.headers());

        if resp.status() == StatusCode::NOT_MODIFIED
            && let Some(c) = cached
        {
            return Ok(c.value);
        }
        if !resp.status().is_success() {
            if let Some(c) = cached {
                return Ok(c.value);
            }
            return Err(anyhow!(
                "Репозиторий {full} не найден (HTTP {})",
                resp.status()
            ));
        }

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let gh: GhRepo = resp.json().await?;
        let summary: AppSummary = gh.into();
        let _ = self.db.put_repo_cache_async(summary.clone(), etag).await;
        Ok(summary)
    }

    pub async fn fetch_releases(&self, owner: &str, repo: &str) -> Result<Vec<ReleaseInfo>> {
        self.fetch_releases_inner(owner, repo, true).await
    }

    /// Fetches releases for update checks: returns `Err` on HTTP errors instead of
    /// silently falling back to a stale SQLite cache entry (`304 Not Modified` is still fresh).
    pub async fn fetch_releases_strict(&self, owner: &str, repo: &str) -> Result<Vec<ReleaseInfo>> {
        self.fetch_releases_inner(owner, repo, false).await
    }

    async fn fetch_releases_inner(
        &self,
        owner: &str,
        repo: &str,
        allow_stale_fallback: bool,
    ) -> Result<Vec<ReleaseInfo>> {
        let full = format!("{owner}/{repo}");
        let cached = self
            .db
            .get_releases_cache_async(full.clone())
            .await
            .ok()
            .flatten();
        let url = format!(
            "{}/repos/{}/{}/releases?per_page=15",
            self.api_base, owner, repo
        );

        let mut req = self.apply_headers(self.http.get(url), "application/vnd.github+json");
        if let Some(ref c) = cached
            && let Some(ref etag) = c.etag
        {
            req = req.header(IF_NONE_MATCH, etag);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                if allow_stale_fallback && let Some(c) = cached {
                    return Ok(c.value);
                }
                return Err(err.into());
            }
        };
        self.record_rate_headers(resp.headers());

        if resp.status() == StatusCode::NOT_MODIFIED
            && let Some(c) = cached
        {
            return Ok(c.value);
        }
        if !resp.status().is_success() {
            if allow_stale_fallback && let Some(c) = cached {
                return Ok(c.value);
            }
            return Err(anyhow!(
                "Не удалось загрузить релизы {full} (HTTP {})",
                resp.status()
            ));
        }

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let raw_releases: Vec<GhRelease> = resp.json().await?;
        let releases: Vec<ReleaseInfo> = raw_releases
            .into_iter()
            .filter(|r| !r.draft)
            .map(Into::into)
            .collect();
        let _ = self
            .db
            .put_releases_cache_async(full, releases.clone(), etag)
            .await;
        Ok(releases)
    }

    pub async fn fetch_readme(
        &self,
        owner: &str,
        repo: &str,
        default_branch: &str,
    ) -> Result<String> {
        let full = format!("{owner}/{repo}");
        let cached = self
            .db
            .get_readme_cache_async(full.clone())
            .await
            .ok()
            .flatten();
        let url = format!("{}/repos/{}/{}/readme", self.api_base, owner, repo);

        let mut req = self.apply_headers(self.http.get(url), "application/vnd.github.raw+json");
        if let Some(ref c) = cached
            && let Some(ref etag) = c.etag
        {
            req = req.header(IF_NONE_MATCH, etag);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                if let Some(c) = cached {
                    return Ok(c.value.0);
                }
                return Err(err.into());
            }
        };
        self.record_rate_headers(resp.headers());

        if resp.status() == StatusCode::NOT_MODIFIED
            && let Some(c) = cached
        {
            return Ok(c.value.0);
        }
        if !resp.status().is_success() {
            if let Some(c) = cached {
                return Ok(c.value.0);
            }
            return Err(anyhow!(
                "README не найден для {full} (HTTP {})",
                resp.status()
            ));
        }

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let raw_md = resp.text().await?;
        let _ = self
            .db
            .put_readme_cache_async(full, raw_md.clone(), default_branch.to_string(), etag)
            .await;
        Ok(raw_md)
    }

    pub async fn check_updates_for_installed(&self) -> Result<UpdateCheckSummary> {
        let cfg = crate::config::AppConfig::load();
        self.check_updates_for_installed_with_config(&cfg).await
    }

    pub async fn check_updates_for_installed_with_config(
        &self,
        cfg: &crate::config::AppConfig,
    ) -> Result<UpdateCheckSummary> {
        use futures_util::stream::{self, StreamExt};

        enum Outcome {
            UpToDate,
            UpdateAvailable,
            Failed,
        }

        let installed = self.db.list_installed_async().await?;
        let mut aur_apps = Vec::new();
        let mut other_apps = Vec::new();
        for app in installed {
            if app.full_name.starts_with("aur.archlinux.org/") {
                aur_apps.push(app);
            } else {
                other_apps.push(app);
            }
        }

        let mut outcomes: Vec<Outcome> = Vec::with_capacity(aur_apps.len() + other_apps.len());
        if !aur_apps.is_empty() {
            let names: Vec<&str> = aur_apps
                .iter()
                .filter_map(|a| a.full_name.strip_prefix("aur.archlinux.org/"))
                .collect();
            match crate::aur::latest_versions(&names).await {
                Ok(versions) => {
                    for app in aur_apps {
                        let Some(pkg) = app.full_name.strip_prefix("aur.archlinux.org/") else {
                            outcomes.push(Outcome::Failed);
                            continue;
                        };
                        if let Some(version) = versions.get(pkg) {
                            let _ = self
                                .db
                                .set_latest_available_async(app.full_name.clone(), version.clone())
                                .await;
                            if crate::models::is_newer_version(&app.version, version) {
                                outcomes.push(Outcome::UpdateAvailable);
                            } else {
                                outcomes.push(Outcome::UpToDate);
                            }
                        } else {
                            tracing::warn!("Пакет AUR не найден при пакетной проверке: {pkg}");
                            outcomes.push(Outcome::Failed);
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!("Ошибка пакетной проверки обновлений AUR: {err}");
                    for _ in aur_apps {
                        outcomes.push(Outcome::Failed);
                    }
                }
            }
        }

        let host = crate::asset_ranker::HostEnv::detect();
        let hide_foreign = cfg.install.hide_foreign_linux_pkgs;
        let other_outcomes: Vec<Outcome> = stream::iter(other_apps)
            .map(|app| {
                let host = host.clone();
                async move {
                    if let Some(id) = app.full_name.strip_prefix("flathub.org/") {
                        return match crate::sources::latest(id).await {
                            Ok(version) => {
                                let _ = self
                                    .db
                                    .set_latest_available_async(
                                        app.full_name.clone(),
                                        version.clone(),
                                    )
                                    .await;
                                if crate::models::is_newer_version(&app.version, &version) {
                                    Outcome::UpdateAvailable
                                } else {
                                    Outcome::UpToDate
                                }
                            }
                            Err(err) => {
                                tracing::warn!("Ошибка проверки обновлений Flathub {id}: {err}");
                                Outcome::Failed
                            }
                        };
                    }
                    let Some((owner, repo)) = app.full_name.rsplit_once('/') else {
                        return Outcome::Failed;
                    };
                    let releases = if let Some(lab) =
                        crate::gitlab::GitLab::for_owner_with_config(owner, cfg)
                    {
                        lab.releases_with_generic(owner, repo).await
                    } else if owner.contains('/') {
                        match crate::forge::Forge::for_owner_with_config(owner, cfg) {
                            Ok(forge) => forge.releases(owner, repo).await,
                            Err(err) => Err(err),
                        }
                    } else {
                        self.fetch_releases_strict(owner, repo).await
                    };
                    match releases {
                        Ok(releases) => {
                            let has_compatible_asset = |r: &ReleaseInfo| {
                                crate::asset_ranker::select_release_assets(
                                    &r.assets,
                                    &host,
                                    hide_foreign,
                                    false,
                                )
                                .iter()
                                .any(crate::installer::is_direct_managed_install)
                            };
                            if let Some(latest) = releases
                                .iter()
                                .find(|r| !r.prerelease && has_compatible_asset(r))
                            {
                                let _ = self
                                    .db
                                    .set_latest_available_async(
                                        app.full_name.clone(),
                                        latest.tag_name.clone(),
                                    )
                                    .await;
                                if crate::models::is_newer_version(&app.version, &latest.tag_name) {
                                    Outcome::UpdateAvailable
                                } else {
                                    Outcome::UpToDate
                                }
                            } else {
                                if app.has_update() {
                                    let _ = self
                                        .db
                                        .set_latest_available_async(
                                            app.full_name.clone(),
                                            app.version.clone(),
                                        )
                                        .await;
                                }
                                Outcome::UpToDate
                            }
                        }
                        Err(err) => {
                            tracing::warn!("Ошибка проверки обновлений {}: {err}", app.full_name);
                            Outcome::Failed
                        }
                    }
                }
            })
            .buffer_unordered(6)
            .collect()
            .await;
        outcomes.extend(other_outcomes);

        let mut summary = UpdateCheckSummary::default();
        for outcome in outcomes {
            match outcome {
                Outcome::UpToDate => summary.checked += 1,
                Outcome::UpdateAvailable => {
                    summary.checked += 1;
                    summary.updates += 1;
                }
                Outcome::Failed => summary.failed += 1,
            }
        }
        Ok(summary)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpdateCheckSummary {
    pub updates: usize,
    pub checked: usize,
    pub failed: usize,
}

fn is_valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn urlencoding(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

fn link_header_has_next(headers: &reqwest::header::HeaderMap) -> Option<bool> {
    let val = headers.get(LINK)?.to_str().ok()?;
    Some(val.split(',').any(|part| part.contains("rel=\"next\"")))
}

fn is_likely_non_app(r: &GhRepo) -> bool {
    let name_l = r.name.to_lowercase();
    if name_l.starts_with("awesome-") || name_l == "awesome" {
        return true;
    }
    if let Some(ref topics) = r.topics {
        for t in topics {
            let tl = t.to_lowercase();
            if matches!(
                tl.as_str(),
                "awesome"
                    | "awesome-list"
                    | "cheatsheet"
                    | "cheatsheets"
                    | "interview-questions"
                    | "roadmap"
                    | "free-programming-books"
            ) {
                return true;
            }
        }
    }
    false
}

#[derive(Deserialize)]
struct GhOwner {
    login: String,
    avatar_url: Option<String>,
}

#[derive(Deserialize)]
struct GhLicense {
    spdx_id: Option<String>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct GhRepo {
    name: String,
    owner: GhOwner,
    description: Option<String>,
    stargazers_count: Option<u64>,
    forks_count: Option<u64>,
    open_issues_count: Option<u64>,
    default_branch: Option<String>,
    created_at: Option<String>,
    pushed_at: Option<String>,
    license: Option<GhLicense>,
    topics: Option<Vec<String>>,
}

impl From<GhRepo> for AppSummary {
    fn from(r: GhRepo) -> Self {
        let topics = r.topics.unwrap_or_default();
        let desc = r.description.as_deref().unwrap_or("");
        let category = infer_category(&topics, desc);
        let platforms = infer_platforms(&topics, desc);
        let best_format = infer_format_tag(&topics);
        let pushed_at = r.pushed_at.unwrap_or_default();
        let is_new = match r.created_at.as_deref().filter(|s| !s.is_empty()) {
            Some(created) => chrono::DateTime::parse_from_rfc3339(created)
                .map(|dt| {
                    let days = chrono::Utc::now()
                        .signed_duration_since(dt.with_timezone(&chrono::Utc))
                        .num_days();
                    days <= 90
                })
                .unwrap_or(false),
            None => chrono::DateTime::parse_from_rfc3339(&pushed_at)
                .map(|dt| {
                    let days = chrono::Utc::now()
                        .signed_duration_since(dt.with_timezone(&chrono::Utc))
                        .num_days();
                    days <= 30
                })
                .unwrap_or(false),
        };
        let license = r
            .license
            .and_then(|l| l.spdx_id.or(l.name))
            .filter(|s| s != "NOASSERTION")
            .unwrap_or_else(|| "OSS".into());
        Self {
            owner: r.owner.login,
            repo: r.name.clone(),
            name: r.name,
            description: r.description.unwrap_or_else(|| "Репозиторий GitHub".into()),
            category,
            platforms,
            stars: r.stargazers_count.unwrap_or(0),
            forks: r.forks_count.unwrap_or(0),
            open_issues: r.open_issues_count.unwrap_or(0),
            downloads: 0,
            latest_version: String::new(),
            best_format,
            license,
            pushed_at,
            default_branch: r.default_branch.unwrap_or_else(|| "main".into()),
            is_new,
            avatar_url: r.owner.avatar_url.unwrap_or_default(),
        }
    }
}

pub(crate) fn infer_platforms(topics: &[String], desc: &str) -> Vec<String> {
    let hay = format!("{} {}", topics.join(" "), desc).to_lowercase();
    let mut plats = Vec::new();
    if hay.contains("linux")
        || hay.contains("appimage")
        || hay.contains("flatpak")
        || hay.contains("arch")
    {
        plats.push("linux".into());
    }
    if hay.contains("windows") || hay.contains("win32") || hay.contains("win64") {
        plats.push("windows".into());
    }
    if hay.contains("macos") || hay.contains("osx") || hay.contains("darwin") {
        plats.push("macos".into());
    }
    if hay.contains("android") || hay.contains("apk") {
        plats.push("android".into());
    }
    if hay.contains("cross-platform") || hay.contains("crossplatform") {
        for p in ["linux", "windows", "macos"] {
            if !plats.iter().any(|x| x == p) {
                plats.push(p.into());
            }
        }
    }
    plats
}

pub(crate) fn infer_format_tag(topics: &[String]) -> String {
    for t in topics {
        match t.to_lowercase().as_str() {
            "appimage" => return "AppImage".into(),
            "flatpak" => return "Flatpak".into(),
            "cli" | "tui" | "command-line" => return "CLI".into(),
            _ => {}
        }
    }
    "release".into()
}

pub(crate) fn infer_category(topics: &[String], desc: &str) -> String {
    let hay = format!("{} {}", topics.join(" "), desc).to_lowercase();
    if hay.contains("llm")
        || hay.contains(" ai ")
        || hay.contains("openai")
        || hay.contains("agent")
    {
        "ai".into()
    } else if hay.contains("privacy")
        || hay.contains("password")
        || hay.contains("encrypt")
        || hay.contains("vpn")
    {
        "privacy".into()
    } else if hay.contains("network")
        || hay.contains("download")
        || hay.contains("torrent")
        || hay.contains("remote")
    {
        "network".into()
    } else if hay.contains("game")
        || hay.contains("gaming")
        || hay.contains("emulator")
        || hay.contains("steam")
        || hay.contains("proton")
        || hay.contains("minecraft")
    {
        "games".into()
    } else if hay.contains("video")
        || hay.contains("audio")
        || hay.contains("music")
        || hay.contains("diagram")
    {
        "media".into()
    } else if hay.contains("note")
        || hay.contains("markdown")
        || hay.contains("book")
        || hay.contains("wiki")
    {
        "reading".into()
    } else if hay.contains("chat")
        || hay.contains("discord")
        || hay.contains("telegram")
        || hay.contains("matrix")
    {
        "social".into()
    } else if hay.contains("cli")
        || hay.contains("editor")
        || hay.contains("terminal")
        || hay.contains("git")
    {
        "dev".into()
    } else {
        "utils".into()
    }
}

#[derive(Deserialize)]
struct GhAsset {
    id: u64,
    name: String,
    size: u64,
    download_count: u64,
    browser_download_url: String,
    content_type: Option<String>,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    id: u64,
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    prerelease: bool,
    draft: bool,
    published_at: Option<String>,
    html_url: Option<String>,
    assets: Vec<GhAsset>,
}

impl From<GhRelease> for ReleaseInfo {
    fn from(r: GhRelease) -> Self {
        Self {
            id: r.id,
            tag_name: r.tag_name.clone(),
            name: r.name.filter(|s| !s.is_empty()).unwrap_or(r.tag_name),
            body: r.body.unwrap_or_default(),
            prerelease: r.prerelease,
            draft: r.draft,
            published_at: r.published_at.unwrap_or_default(),
            html_url: r.html_url.unwrap_or_default(),
            assets: r
                .assets
                .into_iter()
                .map(|a| ReleaseAsset {
                    id: a.id,
                    name: a.name,
                    size: a.size,
                    download_count: a.download_count,
                    browser_download_url: a.browser_download_url,
                    content_type: a.content_type.unwrap_or_default(),
                    digest: a.digest,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn parses_github_urls_and_slugs() {
        assert_eq!(
            GitHubClient::parse_repo_input("https://github.com/rtk-ai/rtk/"),
            Some(("rtk-ai".into(), "rtk".into()))
        );
        assert_eq!(
            GitHubClient::parse_repo_input("BurntSushi/ripgrep.git"),
            Some(("BurntSushi".into(), "ripgrep".into()))
        );
        assert_eq!(GitHubClient::parse_repo_input("ripgrep search query"), None);
    }

    #[tokio::test]
    async fn etag_304_and_star_api_work() {
        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("gh.db")).unwrap();
        let client =
            GitHubClient::with_bases(db, Some("test-token".into()), &server.uri(), &server.uri())
                .unwrap();

        Mock::given(method("GET"))
            .and(path("/repos/rtk-ai/rtk/readme"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("ETag", "\"etag-1\"")
                    .insert_header("X-RateLimit-Remaining", "4999")
                    .insert_header("X-RateLimit-Limit", "5000")
                    .set_body_string("# rtk\nFast proxy"),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let md1 = client.fetch_readme("rtk-ai", "rtk", "main").await.unwrap();
        assert!(md1.contains("Fast proxy"));
        assert_eq!(client.rate_limit(), (4999, 5000));

        // Second request must send If-None-Match and reuse cached content on 304
        Mock::given(method("GET"))
            .and(path("/repos/rtk-ai/rtk/readme"))
            .and(header("if-none-match", "\"etag-1\""))
            .respond_with(ResponseTemplate::new(304))
            .mount(&server)
            .await;

        let md2 = client.fetch_readme("rtk-ai", "rtk", "main").await.unwrap();
        assert_eq!(md1, md2);

        // Star PUT / GET
        Mock::given(method("PUT"))
            .and(path("/user/starred/rtk-ai/rtk"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        client.set_starred("rtk-ai", "rtk", true).await.unwrap();

        Mock::given(method("GET"))
            .and(path("/user/starred/rtk-ai/rtk"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        assert!(client.is_starred("rtk-ai", "rtk").await.unwrap());
    }

    #[tokio::test]
    async fn search_pagination_cache_and_non_app_filtering() {
        use wiremock::matchers::query_param;

        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("gh_page.db")).unwrap();
        let client =
            GitHubClient::with_bases(db, Some("test-token".into()), &server.uri(), &server.uri())
                .unwrap();

        let page1_body = r#"{
            "total_count": 3,
            "items": [
                {"name": "alacritty", "owner": {"login": "alacritty"}, "description": "GPU terminal", "stargazers_count": 55000, "topics": ["linux", "cli"]},
                {"name": "awesome-linux", "owner": {"login": "curated"}, "description": "List", "stargazers_count": 20000, "topics": ["awesome-list", "linux"]}
            ]
        }"#;
        Mock::given(method("GET"))
            .and(path("/search/repositories"))
            .and(query_param("page", "1"))
            .and(query_param("per_page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_string(page1_body))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let p1 = client
            .search_repositories_page("topic:linux", "stars", 1, 2, true)
            .await
            .unwrap();
        assert_eq!(p1.raw_count, 2);
        assert_eq!(p1.items.len(), 1);
        assert_eq!(p1.items[0].full_name(), "alacritty/alacritty");
        assert_eq!(p1.items[0].best_format, "CLI");
        assert_eq!(p1.min_stars, Some(20000));
        assert!(p1.has_next_page);

        // Second identical call must hit SQLite search_cache (mock was up_to_n_times(1))
        let p1_cached = client
            .search_repositories_page("topic:linux", "stars", 1, 2, true)
            .await
            .unwrap();
        assert_eq!(p1_cached.items.len(), 1);

        // Page 2 (last page)
        let page2_body = r#"{
            "total_count": 3,
            "items": [
                {"name": "ghostty", "owner": {"login": "ghostty-org"}, "description": "Fast terminal", "stargazers_count": 15000, "topics": ["linux", "appimage"]}
            ]
        }"#;
        Mock::given(method("GET"))
            .and(path("/search/repositories"))
            .and(query_param("page", "2"))
            .and(query_param("per_page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_string(page2_body))
            .mount(&server)
            .await;

        let p2 = client
            .search_repositories_page("topic:linux", "stars", 2, 2, true)
            .await
            .unwrap();
        assert_eq!(p2.items.len(), 1);
        assert_eq!(p2.items[0].best_format, "AppImage");
        assert!(!p2.has_next_page);

        // HTTP 422 past 1000-result cap stops cleanly
        Mock::given(method("GET"))
            .and(path("/search/repositories"))
            .and(query_param("page", "35"))
            .respond_with(ResponseTemplate::new(422))
            .mount(&server)
            .await;
        let p35 = client
            .search_repositories_page("topic:linux", "stars", 35, 30, true)
            .await
            .unwrap();
        assert!(p35.items.is_empty());
        assert!(!p35.has_next_page);
    }

    #[tokio::test]
    async fn starred_pagination_respects_link_header() {
        use wiremock::matchers::query_param;

        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("gh_star.db")).unwrap();
        let client =
            GitHubClient::with_bases(db, Some("test-token".into()), &server.uri(), &server.uri())
                .unwrap();

        Mock::given(method("GET"))
            .and(path("/user/starred"))
            .and(query_param("page", "1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header(
                        "Link",
                        "<https://api.github.com/user/starred?page=2>; rel=\"next\"",
                    )
                    .set_body_string(
                        r#"[{"name": "ripgrep", "owner": {"login": "BurntSushi"}, "stargazers_count": 50000}]"#,
                    ),
            )
            .mount(&server)
            .await;

        let p1 = client.fetch_user_starred_page(1, 30).await.unwrap();
        assert_eq!(p1.items.len(), 1);
        assert!(p1.has_next_page);

        Mock::given(method("GET"))
            .and(path("/user/starred"))
            .and(query_param("page", "2"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header(
                        "Link",
                        "<https://api.github.com/user/starred?page=1>; rel=\"prev\"",
                    )
                    .set_body_string(
                        r#"[{"name": "fd", "owner": {"login": "sharkdp"}, "stargazers_count": 30000}]"#,
                    ),
            )
            .mount(&server)
            .await;

        let p2 = client.fetch_user_starred_page(2, 30).await.unwrap();
        assert_eq!(p2.items.len(), 1);
        assert!(!p2.has_next_page);
    }

    #[tokio::test]
    async fn news_refresh_bypasses_search_cache_and_preserves_unread_on_failure() {
        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("news.db")).unwrap();
        let gh = GitHubClient::with_bases(db.clone(), None, &server.uri(), &server.uri()).unwrap();
        for name in ["first", "second", "third"] {
            Mock::given(method("GET"))
                .and(path("/search/repositories"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "total_count": 1,
                    "items": [{"owner":{"login":"user"}, "name":name, "pushed_at":chrono::Utc::now().to_rfc3339()}]
                })))
                .up_to_n_times(1)
                .mount(&server)
                .await;
            gh.refresh_news().await.unwrap();
        }
        assert_eq!(db.unread_news(false).unwrap().len(), 2);
        assert!(gh.refresh_news().await.is_err());
        assert_eq!(db.unread_news(true).unwrap().len(), 2);
        assert!(db.unread_news(false).unwrap().is_empty());
    }

    #[tokio::test]
    async fn update_check_counts_failures_separately_and_ignores_prerelease_downgrades() {
        use crate::models::InstalledApp;

        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("upd.db")).unwrap();
        let gh = GitHubClient::with_bases(db.clone(), None, &server.uri(), &server.uri()).unwrap();

        let mk = |full_name: &str, version: &str| InstalledApp {
            full_name: full_name.into(),
            name: full_name.into(),
            version: version.into(),
            asset_id: 1,
            asset_name: "a".into(),
            install_kind: "AppImage".into(),
            exec_path: "/tmp/a".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-01-01T00:00:00Z".into(),
            latest_available: version.into(),
            description: String::new(),
            avatar_url: String::new(),
        };

        db.upsert_installed(&mk("org/upgradable", "v1.0.0"))
            .unwrap();
        db.upsert_installed(&mk("org/no-assets", "v1.0.0")).unwrap();
        db.upsert_installed(&mk("org/prerelease", "v2.0.0-rc.1"))
            .unwrap();
        db.upsert_installed(&mk("org/failing", "v1.0.0")).unwrap();

        Mock::given(method("GET"))
            .and(path("/repos/org/upgradable/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {
                    "id": 1,
                    "tag_name": "v1.2.0",
                    "name": "v1.2.0",
                    "body": "",
                    "prerelease": false,
                    "draft": false,
                    "published_at": "",
                    "html_url": "",
                    "assets": [
                        {
                            "id": 10,
                            "name": "app-linux-x86_64.AppImage",
                            "size": 1024,
                            "download_count": 1,
                            "browser_download_url": "https://example.invalid/app-linux-x86_64.AppImage",
                            "content_type": "application/octet-stream"
                        },
                        {
                            "id": 11,
                            "name": "app-linux-aarch64.AppImage",
                            "size": 1024,
                            "download_count": 1,
                            "browser_download_url": "https://example.invalid/app-linux-aarch64.AppImage",
                            "content_type": "application/octet-stream"
                        },
                        {
                            "id": 12,
                            "name": "app-macos-universal.dmg",
                            "size": 1024,
                            "download_count": 1,
                            "browser_download_url": "https://example.invalid/app-macos-universal.dmg",
                            "content_type": "application/octet-stream"
                        },
                        {
                            "id": 13,
                            "name": "app-windows-x86_64.zip",
                            "size": 1024,
                            "download_count": 1,
                            "browser_download_url": "https://example.invalid/app-windows-x86_64.zip",
                            "content_type": "application/octet-stream"
                        },
                        {
                            "id": 14,
                            "name": "app-windows-arm64.zip",
                            "size": 1024,
                            "download_count": 1,
                            "browser_download_url": "https://example.invalid/app-windows-arm64.zip",
                            "content_type": "application/octet-stream"
                        }
                    ]
                }
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/org/no-assets/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": 11, "tag_name": "v2.0.0", "name": "v2.0.0", "body": "", "prerelease": false, "draft": false, "published_at": "", "html_url": "", "assets": []}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/org/prerelease/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": 2, "tag_name": "v2.0.0-rc.1", "name": "rc1", "body": "", "prerelease": true, "draft": false, "published_at": "", "html_url": "", "assets": []},
                {"id": 3, "tag_name": "v1.9.0", "name": "1.9", "body": "", "prerelease": false, "draft": false, "published_at": "", "html_url": "", "assets": []}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/org/failing/releases"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        let summary = gh
            .check_updates_for_installed_with_config(&crate::config::AppConfig::default())
            .await
            .unwrap();
        assert_eq!(summary.updates, 1);
        assert_eq!(summary.checked, 3);
        assert_eq!(summary.failed, 1);
        assert!(
            db.get_installed("org/upgradable")
                .unwrap()
                .unwrap()
                .has_update()
        );
        assert!(
            !db.get_installed("org/no-assets")
                .unwrap()
                .unwrap()
                .has_update()
        );
        assert!(
            !db.get_installed("org/prerelease")
                .unwrap()
                .unwrap()
                .has_update()
        );
    }

    #[tokio::test]
    async fn update_check_does_not_treat_stale_cache_as_success_on_http_error() {
        use crate::models::InstalledApp;

        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("stale.db")).unwrap();
        let gh = GitHubClient::with_bases(db.clone(), None, &server.uri(), &server.uri()).unwrap();

        let mk = |full_name: &str| InstalledApp {
            full_name: full_name.into(),
            name: full_name.into(),
            version: "v1.0.0".into(),
            asset_id: 1,
            asset_name: "a".into(),
            install_kind: "AppImage".into(),
            exec_path: "/tmp/a".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-01-01T00:00:00Z".into(),
            latest_available: "v1.0.0".into(),
            description: String::new(),
            avatar_url: String::new(),
        };
        let cached_rel = vec![ReleaseInfo {
            id: 1,
            tag_name: "v1.0.0".into(),
            name: "v1.0.0".into(),
            body: String::new(),
            prerelease: false,
            draft: false,
            published_at: String::new(),
            html_url: String::new(),
            assets: vec![],
        }];

        // Repo 1: warm cache, but server returns 403 rate limit -> MUST count as failed
        db.upsert_installed(&mk("org/cached-err")).unwrap();
        db.put_releases_cache("org/cached-err", &cached_rel, Some("\"etag1\""))
            .unwrap();
        Mock::given(method("GET"))
            .and(path("/repos/org/cached-err/releases"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;

        // Repo 2: warm cache, server returns 304 Not Modified -> MUST count as checked
        db.upsert_installed(&mk("org/cached-304")).unwrap();
        db.put_releases_cache("org/cached-304", &cached_rel, Some("\"etag2\""))
            .unwrap();
        Mock::given(method("GET"))
            .and(path("/repos/org/cached-304/releases"))
            .respond_with(ResponseTemplate::new(304))
            .mount(&server)
            .await;

        let summary = gh
            .check_updates_for_installed_with_config(&crate::config::AppConfig::default())
            .await
            .unwrap();
        assert_eq!(summary.checked, 1);
        assert_eq!(summary.failed, 1);
        assert_eq!(summary.updates, 0);
    }

    #[tokio::test]
    async fn verify_token_does_not_clobber_existing_working_token_on_failure() {
        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("auth.db")).unwrap();
        let gh =
            GitHubClient::with_bases(db, Some("ghp_working".into()), &server.uri(), &server.uri())
                .unwrap();

        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("Authorization", "Bearer ghp_bad"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;

        assert!(gh.verify_token("ghp_bad").await.is_err());
        assert_eq!(gh.current_token().as_deref(), Some("ghp_working"));
    }

    #[tokio::test]
    async fn fetch_details_reports_error_on_503_and_falls_back_to_cache_on_transport_error() {
        use crate::sources::SourceProvider;

        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("details.db")).unwrap();
        let gh = GitHubClient::with_bases(db.clone(), None, &server.uri(), &server.uri()).unwrap();

        let app = AppSummary {
            owner: "acme".into(),
            repo: "outage".into(),
            name: "outage".into(),
            description: String::new(),
            category: "dev".into(),
            platforms: vec!["linux".into()],
            stars: 1,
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

        Mock::given(method("GET"))
            .and(path("/repos/acme/outage"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/outage/releases"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/outage/readme"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        // Without cache, 3x HTTP 503 MUST fail instead of returning empty releases/README
        assert!(gh.fetch_details(&app).await.is_err());

        // With warm SQLite cache, transport failure (closed port) MUST fall back to cached data
        db.put_repo_cache(&app, Some("\"e1\"")).unwrap();
        db.put_releases_cache(
            "acme/outage",
            &[ReleaseInfo {
                id: 1,
                tag_name: "v1.0.0".into(),
                name: "v1.0.0".into(),
                body: String::new(),
                prerelease: false,
                draft: false,
                published_at: String::new(),
                html_url: String::new(),
                assets: vec![],
            }],
            Some("\"e2\""),
        )
        .unwrap();
        db.put_readme_cache("acme/outage", "# Cached README", "main", Some("\"e3\""))
            .unwrap();

        let offline_gh =
            GitHubClient::with_bases(db.clone(), None, "http://127.0.0.1:1", "http://127.0.0.1:1")
                .unwrap();
        let cached = offline_gh.fetch_details(&app).await.unwrap();
        assert_eq!(cached.releases.len(), 1);
        assert_eq!(cached.releases[0].tag_name, "v1.0.0");
        assert_eq!(cached.readme, "# Cached README");
    }

    #[tokio::test]
    async fn stale_update_cleared_after_asset_removal_but_kept_on_network_error() {
        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let db = StoreDb::open(&dir.path().join("updates.db")).unwrap();

        let installed = crate::models::InstalledApp {
            full_name: "acme/recalled".into(),
            name: "recalled".into(),
            version: "v1.0.0".into(),
            asset_id: 1,
            asset_name: "recalled-x86_64.AppImage".into(),
            install_kind: "appimage".into(),
            exec_path: "/tmp/recalled".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-01-01T00:00:00Z".into(),
            latest_available: "v2.0.0".into(),
            description: String::new(),
            avatar_url: String::new(),
        };
        db.upsert_installed(&installed).unwrap();
        assert!(
            db.get_installed("acme/recalled")
                .unwrap()
                .unwrap()
                .has_update()
        );

        // 1. Network / 503 error must preserve previously known latest_available
        Mock::given(method("GET"))
            .and(path("/repos/acme/recalled/releases"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .mount(&server)
            .await;

        let gh = GitHubClient::with_bases(db.clone(), None, &server.uri(), &server.uri()).unwrap();
        let cfg = crate::config::AppConfig::default();
        let err_sum = gh
            .check_updates_for_installed_with_config(&cfg)
            .await
            .unwrap();
        assert_eq!(err_sum.failed, 1);
        assert_eq!(err_sum.checked, 0);
        let after_err = db.get_installed("acme/recalled").unwrap().unwrap();
        assert_eq!(after_err.latest_available, "v2.0.0");
        assert!(after_err.has_update());

        // 2. Successful HTTP 200 with empty releases must clear stale update candidate
        Mock::given(method("GET"))
            .and(path("/repos/acme/recalled/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;

        let ok_sum = gh
            .check_updates_for_installed_with_config(&cfg)
            .await
            .unwrap();
        assert_eq!(ok_sum.checked, 1);
        assert_eq!(ok_sum.failed, 0);
        assert_eq!(ok_sum.updates, 0);
        let after_ok = db.get_installed("acme/recalled").unwrap().unwrap();
        assert_eq!(after_ok.latest_available, "v1.0.0");
        assert!(!after_ok.has_update());
    }
}
