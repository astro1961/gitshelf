use crate::db::StoreDb;
use crate::models::{AppSummary, AuthProfile, DeviceFlowStart, ReleaseAsset, ReleaseInfo};
use anyhow::{Context, Result, anyhow};
use reqwest::header::{ACCEPT, AUTHORIZATION, ETAG, IF_NONE_MATCH, USER_AGENT};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use std::sync::{Arc, Mutex};
use tokio::process::Command;

const DEFAULT_API_BASE: &str = "https://api.github.com";
const DEFAULT_OAUTH_BASE: &str = "https://github.com";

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
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()?;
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

    fn apply_headers(&self, mut req: reqwest::RequestBuilder, accept: &str) -> reqwest::RequestBuilder {
        req = req
            .header(USER_AGENT, "omastore/0.1.0")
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
            .context("не удалось запустить `gh auth token` (проверьте, установлен ли GitHub CLI)")?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!("gh auth token не выполнен: {}", err.trim()));
        }
        let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if token.is_empty() {
            return Err(anyhow!("gh CLI вернул пустой токен — выполните `gh auth login`"));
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
            .header(USER_AGENT, "omastore/0.1.0")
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
            .header(USER_AGENT, "omastore/0.1.0")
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
        if self.current_token().is_none() {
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
            .apply_headers(self.http.get(url), "application/vnd.github+json")
            .send()
            .await?;
        self.record_rate_headers(resp.headers());
        if !resp.status().is_success() {
            return Err(anyhow!("Недействительный токен GitHub (HTTP {})", resp.status()));
        }
        let user: GhUser = resp.json().await?;
        let (rem, lim) = self.rate_limit();
        Ok(AuthProfile {
            authenticated: true,
            login: user.login,
            name: user.name.unwrap_or_default(),
            avatar_url: user.avatar_url.unwrap_or_default(),
            rate_remaining: rem,
            rate_limit: lim,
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
            return Err(anyhow!("Для постановки звёзд войдите в GitHub в настройках"));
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
        if self.current_token().is_none() {
            return Ok(Vec::new());
        }
        let url = format!("{}/user/starred?per_page=40&sort=updated", self.api_base);
        let resp = self
            .apply_headers(self.http.get(url), "application/vnd.github+json")
            .send()
            .await?;
        self.record_rate_headers(resp.headers());
        if !resp.status().is_success() {
            return Err(anyhow!("Ошибка загрузки звёзд (HTTP {})", resp.status()));
        }
        let items: Vec<GhRepo> = resp.json().await?;
        Ok(items.into_iter().map(Into::into).collect())
    }

    pub async fn search_repositories(&self, query: &str, sort: &str) -> Result<Vec<AppSummary>> {
        if let Some((owner, repo)) = Self::parse_repo_input(query) {
            let single = self.fetch_repository(&owner, &repo).await?;
            return Ok(vec![single]);
        }

        #[derive(Deserialize)]
        struct SearchResp {
            items: Vec<GhRepo>,
        }

        let gh_sort = match sort {
            "updated" => "updated",
            _ => "stars",
        };
        let url = format!(
            "{}/search/repositories?q={}&sort={}&order=desc&per_page=24",
            self.api_base,
            urlencoding(query),
            gh_sort
        );
        let resp = self
            .apply_headers(self.http.get(url), "application/vnd.github+json")
            .send()
            .await?;
        self.record_rate_headers(resp.headers());
        if !resp.status().is_success() {
            return Err(anyhow!("Ошибка поиска GitHub (HTTP {})", resp.status()));
        }
        let data: SearchResp = resp.json().await?;
        Ok(data.items.into_iter().map(Into::into).collect())
    }

    pub async fn fetch_repository(&self, owner: &str, repo: &str) -> Result<AppSummary> {
        let full = format!("{owner}/{repo}");
        let cached = self.db.get_repo_cache(&full).ok().flatten();
        let url = format!("{}/repos/{}/{}", self.api_base, owner, repo);

        let mut req = self.apply_headers(self.http.get(url), "application/vnd.github+json");
        if let Some(ref c) = cached
            && let Some(ref etag) = c.etag
        {
            req = req.header(IF_NONE_MATCH, etag);
        }

        let resp = req.send().await?;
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
            return Err(anyhow!("Репозиторий {full} не найден (HTTP {})", resp.status()));
        }

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let gh: GhRepo = resp.json().await?;
        let summary: AppSummary = gh.into();
        let _ = self.db.put_repo_cache(&summary, etag.as_deref());
        Ok(summary)
    }

    pub async fn fetch_releases(&self, owner: &str, repo: &str) -> Result<Vec<ReleaseInfo>> {
        let full = format!("{owner}/{repo}");
        let cached = self.db.get_releases_cache(&full).ok().flatten();
        let url = format!("{}/repos/{}/{}/releases?per_page=15", self.api_base, owner, repo);

        let mut req = self.apply_headers(self.http.get(url), "application/vnd.github+json");
        if let Some(ref c) = cached
            && let Some(ref etag) = c.etag
        {
            req = req.header(IF_NONE_MATCH, etag);
        }

        let resp = req.send().await?;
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
            return Err(anyhow!("Не удалось загрузить релизы {full} (HTTP {})", resp.status()));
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
        let _ = self.db.put_releases_cache(&full, &releases, etag.as_deref());
        Ok(releases)
    }

    pub async fn fetch_readme(
        &self,
        owner: &str,
        repo: &str,
        default_branch: &str,
    ) -> Result<String> {
        let full = format!("{owner}/{repo}");
        let cached = self.db.get_readme_cache(&full).ok().flatten();
        let url = format!("{}/repos/{}/{}/readme", self.api_base, owner, repo);

        let mut req = self.apply_headers(self.http.get(url), "application/vnd.github.raw+json");
        if let Some(ref c) = cached
            && let Some(ref etag) = c.etag
        {
            req = req.header(IF_NONE_MATCH, etag);
        }

        let resp = req.send().await?;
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
            return Err(anyhow!("README не найден для {full} (HTTP {})", resp.status()));
        }

        let etag = resp
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let raw_md = resp.text().await?;
        let _ = self
            .db
            .put_readme_cache(&full, &raw_md, default_branch, etag.as_deref());
        Ok(raw_md)
    }

    pub async fn check_updates_for_installed(&self) -> Result<usize> {
        let installed = self.db.list_installed()?;
        let mut updates = 0usize;
        for app in installed {
            if let Some((owner, repo)) = app.full_name.split_once('/')
                && let Ok(releases) = self.fetch_releases(owner, repo).await
                && let Some(latest) = releases.iter().find(|r| !r.prerelease).or_else(|| releases.first())
            {
                let _ = self.db.set_latest_available(&app.full_name, &latest.tag_name);
                if latest.tag_name != app.version {
                    updates += 1;
                }
            }
        }
        Ok(updates)
    }
}

fn is_valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn urlencoding(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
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
    pushed_at: Option<String>,
    license: Option<GhLicense>,
    topics: Option<Vec<String>>,
}

impl From<GhRepo> for AppSummary {
    fn from(r: GhRepo) -> Self {
        let topics = r.topics.unwrap_or_default();
        let category = infer_category(&topics, r.description.as_deref().unwrap_or(""));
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
            platforms: vec!["linux".into()],
            stars: r.stargazers_count.unwrap_or(0),
            forks: r.forks_count.unwrap_or(0),
            open_issues: r.open_issues_count.unwrap_or(0),
            downloads: 0,
            latest_version: String::new(),
            best_format: "release".into(),
            license,
            pushed_at: r.pushed_at.unwrap_or_default(),
            default_branch: r.default_branch.unwrap_or_else(|| "main".into()),
            is_new: false,
            avatar_url: r.owner.avatar_url.unwrap_or_default(),
        }
    }
}

fn infer_category(topics: &[String], desc: &str) -> String {
    let hay = format!("{} {}", topics.join(" "), desc).to_lowercase();
    if hay.contains("llm") || hay.contains(" ai ") || hay.contains("openai") || hay.contains("agent") {
        "ai".into()
    } else if hay.contains("privacy") || hay.contains("password") || hay.contains("encrypt") || hay.contains("vpn") {
        "privacy".into()
    } else if hay.contains("network") || hay.contains("download") || hay.contains("torrent") || hay.contains("remote") {
        "network".into()
    } else if hay.contains("video") || hay.contains("audio") || hay.contains("music") || hay.contains("diagram") || hay.contains("game") {
        "media".into()
    } else if hay.contains("note") || hay.contains("markdown") || hay.contains("book") || hay.contains("wiki") {
        "reading".into()
    } else if hay.contains("chat") || hay.contains("discord") || hay.contains("telegram") || hay.contains("matrix") {
        "social".into()
    } else if hay.contains("cli") || hay.contains("editor") || hay.contains("terminal") || hay.contains("git") {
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
        let client = GitHubClient::with_bases(
            db,
            Some("test-token".into()),
            &server.uri(),
            &server.uri(),
        )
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
}
