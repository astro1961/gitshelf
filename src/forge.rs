// Public Forgejo and Gitea repositories use a host-qualified owner. This keeps
// their DB keys distinct from GitHub and preserves the host across restarts.
use crate::{
    catalog::{CatalogFilter, SearchWindowCursor},
    config::AppConfig,
    db::StoreDb,
    github::{PagedRepos, infer_category, infer_format_tag, infer_platforms},
    models::{AppSummary, AuthProfile, ReleaseAsset, ReleaseInfo},
    sources::{Details, SourceProvider},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
mod catalog;

#[derive(Debug, thiserror::Error)]
#[error("Поиск временно ограничен (HTTP 429)")]
struct SearchLimited(i64);

fn retry_at(value: Option<&str>, now: i64) -> i64 {
    crate::http::parse_retry_after(value, now)
}

const LIMIT: usize = 30;
const CODEBERG: &str = "codeberg.org";

pub struct Forge {
    base: String,
    host: String,
    token: Option<String>,
}
fn slug(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
impl Forge {
    pub fn normalize_host(input: &str) -> Result<String> {
        let input = input.trim().trim_end_matches('/');
        if input.is_empty() {
            return Ok(String::new());
        }
        let host = input
            .strip_prefix("https://")
            .unwrap_or(input)
            .to_ascii_lowercase();
        Self::new(&host, &AppConfig::default())?;
        Ok(if host == CODEBERG {
            String::new()
        } else {
            host
        })
    }

    pub fn configured() -> Result<Self> {
        Self::from_config(&AppConfig::load())
    }
    pub fn from_config(cfg: &AppConfig) -> Result<Self> {
        let host = if cfg.forge_host.is_empty() {
            CODEBERG
        } else {
            &cfg.forge_host
        };
        Self::new(host, cfg)
    }
    fn new(host: &str, cfg: &AppConfig) -> Result<Self> {
        let url = url::Url::parse(&format!("https://{host}"))?;
        ensure!(
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.as_str() == format!("https://{host}/"),
            "forge_host должен содержать только имя сервера и необязательный порт"
        );
        Ok(Self {
            base: format!("https://{host}/api/v1"),
            host: host.into(),
            token: cfg.effective_forge_token(host),
        })
    }
    pub fn with_token(host: &str, token: Option<String>) -> Result<Self> {
        let h = if host.trim().is_empty() {
            CODEBERG
        } else {
            host.trim()
        };
        let mut cfg = AppConfig::default();
        if let Some(tok) = token.filter(|t| !t.trim().is_empty()) {
            cfg.forge_tokens.insert(h.to_string(), tok);
        }
        Self::new(h, &cfg)
    }
    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }
    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(ref token) = self.token {
            req.header("Authorization", format!("token {token}"))
        } else {
            req
        }
    }
    pub async fn fetch_profile(&self) -> Result<AuthProfile> {
        if self.token.is_none() {
            return Ok(AuthProfile::default());
        }
        #[derive(Deserialize)]
        struct ForgeUser {
            login: String,
            full_name: Option<String>,
            avatar_url: Option<String>,
        }
        let resp = self
            .apply_auth(crate::shared_http()?.get(format!("{}/user", self.base)))
            .send()
            .await?;
        if !resp.status().is_success() {
            anyhow::bail!(
                "Недействительный токен {} (HTTP {})",
                self.host,
                resp.status()
            );
        }
        let user: ForgeUser = resp.json().await?;
        Ok(AuthProfile {
            authenticated: true,
            login: user.login,
            name: user.full_name.unwrap_or_default(),
            avatar_url: user.avatar_url.unwrap_or_default(),
            rate_remaining: 0,
            rate_limit: 0,
        })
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
        let limit = per_page.clamp(1, 50);
        let resp = self
            .apply_auth(crate::shared_http()?.get(format!("{}/user/starred", self.base)))
            .query(&[("page", &page.to_string()), ("limit", &limit.to_string())])
            .send()
            .await?
            .error_for_status()?;
        let repos: Vec<Repo> = resp.json().await?;
        let raw_count = repos.len();
        let has_next_page = raw_count >= limit as usize;
        let mut items = Vec::with_capacity(raw_count);
        for repo in repos {
            if let Ok(summary) = repo.summary(&self.host) {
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
    pub fn for_owner(owner: &str) -> Result<Self> {
        Self::for_owner_with_config(owner, &AppConfig::load())
    }
    pub fn for_owner_with_config(owner: &str, cfg: &AppConfig) -> Result<Self> {
        let (host, _) = owner.split_once('/').context("Нет имени сервера")?;
        ensure!(
            host == CODEBERG || host == cfg.forge_host,
            "Сервер {host} не выбран в forge_host"
        );
        Self::new(host, cfg)
    }
    fn path(&self, owner: &str, repo: &str) -> Result<String> {
        let (host, user) = owner.split_once('/').context("Нет владельца")?;
        ensure!(
            host == self.host && slug(user) && slug(repo),
            "Некорректный адрес проекта"
        );
        Ok(format!("{user}/{repo}"))
    }
    fn direct_path<'a>(&self, q: &'a str) -> Option<&'a str> {
        let q = q.trim();
        let path = q
            .strip_prefix(&format!("https://{}/", self.host))
            .unwrap_or(q)
            .trim_end_matches('/')
            .trim_end_matches(".git");
        let (owner, repo) = path.split_once('/')?;
        (slug(owner) && slug(repo)).then_some(path)
    }

    async fn repository(&self, path: &str) -> Result<Repo> {
        Ok(self
            .apply_auth(crate::shared_http()?.get(format!("{}/repos/{path}", self.base)))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    async fn star(&self, path: &str, change: Option<bool>) -> Result<bool> {
        if self.token.is_none() {
            ensure!(
                change.is_none(),
                "Войдите в {} в настройках (вкладка «Аккаунты»)",
                self.host
            );
            return Ok(false);
        }
        let method = match change {
            None => Method::GET,
            Some(true) => Method::PUT,
            Some(false) => Method::DELETE,
        };
        let resp = self
            .apply_auth(
                crate::shared_http()?.request(method, format!("{}/user/starred/{path}", self.base)),
            )
            .send()
            .await?;
        if resp.status() == StatusCode::NOT_FOUND && change.is_none() {
            return Ok(false);
        }
        resp.error_for_status()?;
        Ok(change.unwrap_or(true))
    }
    pub async fn set_starred(&self, owner: &str, repo: &str, state: bool) -> Result<()> {
        self.star(&self.path(owner, repo)?, Some(state)).await?;
        Ok(())
    }
    pub async fn releases(&self, owner: &str, repo: &str) -> Result<Vec<ReleaseInfo>> {
        let path = self.path(owner, repo)?;
        let mut releases: Vec<ReleaseInfo> = self
            .apply_auth(
                crate::shared_http()?.get(format!("{}/repos/{path}/releases?limit=30", self.base)),
            )
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<Release>>()
            .await?
            .into_iter()
            .filter(|r| !r.draft)
            .map(Release::into_info)
            .collect();
        releases.sort_by(|a, b| b.published_at.cmp(&a.published_at));
        Ok(releases)
    }
    async fn readme(&self, path: &str) -> Result<String> {
        for name in ["README.md", "README", "README.rst"] {
            let resp = self
                .apply_auth(
                    crate::shared_http()?.get(format!("{}/repos/{path}/raw/{name}", self.base)),
                )
                .send()
                .await?;
            if resp.status() == StatusCode::NOT_FOUND {
                continue;
            }
            return Ok(resp.error_for_status()?.text().await?);
        }
        Ok(String::new())
    }
}

#[derive(Deserialize)]
struct Owner {
    login: String,
    avatar_url: Option<String>,
}
#[derive(Deserialize)]
struct Repo {
    name: String,
    owner: Owner,
    description: Option<String>,
    stars_count: Option<u64>,
    forks_count: Option<u64>,
    open_issues_count: Option<u64>,
    updated_at: Option<String>,
    default_branch: Option<String>,
    topics: Option<Vec<String>>,
}
impl Repo {
    fn summary(self, host: &str) -> Result<AppSummary> {
        ensure!(
            slug(&self.name) && slug(&self.owner.login),
            "Некорректное имя репозитория"
        );
        let topics = self.topics.unwrap_or_default();
        let description = self.description.unwrap_or_default();
        Ok(AppSummary {
            owner: format!("{host}/{}", self.owner.login),
            name: self.name.clone(),
            repo: self.name,
            category: infer_category(&topics, &description),
            platforms: infer_platforms(&topics, &description),
            best_format: infer_format_tag(&topics),
            description,
            stars: self.stars_count.unwrap_or(0),
            forks: self.forks_count.unwrap_or(0),
            open_issues: self.open_issues_count.unwrap_or(0),
            downloads: 0,
            latest_version: String::new(),
            license: "—".into(),
            pushed_at: self.updated_at.unwrap_or_default(),
            default_branch: self.default_branch.unwrap_or_else(|| "main".into()),
            avatar_url: self.owner.avatar_url.unwrap_or_default(),
            is_new: false,
        })
    }
}
#[derive(Deserialize)]
struct Release {
    id: u64,
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    html_url: String,
    assets: Option<Vec<Attachment>>,
}
#[derive(Deserialize)]
struct Attachment {
    id: u64,
    name: String,
    size: u64,
    download_count: Option<u64>,
    browser_download_url: String,
}
impl Release {
    fn into_info(self) -> ReleaseInfo {
        ReleaseInfo {
            id: self.id,
            tag_name: self.tag_name,
            name: self.name.unwrap_or_default(),
            body: self.body.unwrap_or_default(),
            draft: self.draft,
            prerelease: self.prerelease,
            published_at: self.published_at.unwrap_or_default(),
            html_url: self.html_url,
            assets: self
                .assets
                .unwrap_or_default()
                .into_iter()
                .filter(|a| a.browser_download_url.starts_with("https://"))
                .map(|a| ReleaseAsset {
                    id: a.id,
                    name: a.name,
                    size: a.size,
                    download_count: a.download_count.unwrap_or(0),
                    browser_download_url: a.browser_download_url,
                    content_type: "application/octet-stream".into(),
                    digest: None,
                })
                .collect(),
        }
    }
}
#[derive(Deserialize)]
struct Search {
    data: Vec<Repo>,
}

impl SourceProvider for Forge {
    async fn search(
        &self,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        _: bool,
    ) -> Result<(PagedRepos, bool)> {
        let q = filter.query.trim();
        let client = crate::shared_http()?;
        let direct = self.direct_path(q);
        let (repos, more) = if let Some(path) = direct {
            let repo = self.repository(path).await?;
            (vec![repo], false)
        } else {
            let sort = if filter.sort_by == "updated" {
                "updated"
            } else {
                "stars"
            };
            let resp = self
                .apply_auth(client.get(format!("{}/repos/search", self.base)))
                .query(&[
                    ("q", q),
                    ("limit", &LIMIT.to_string()),
                    ("page", &cursor.next_page.to_string()),
                    ("sort", sort),
                    ("order", "desc"),
                ])
                .send()
                .await?;
            if resp.status() == StatusCode::TOO_MANY_REQUESTS {
                let value = resp
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|h| h.to_str().ok());
                return Err(SearchLimited(retry_at(value, chrono::Utc::now().timestamp())).into());
            }
            if !resp.status().is_success() {
                bail!(
                    "{}: поиск недоступен ({}). Введите owner/repo",
                    self.host,
                    resp.status()
                )
            }
            let total = resp
                .headers()
                .get("x-total-count")
                .and_then(|h| h.to_str().ok()?.parse::<usize>().ok());
            let repos = resp
                .json::<Search>()
                .await
                .context("Поиск недоступен. Введите owner/repo")?
                .data;
            let more =
                repos.len() == LIMIT && total.is_none_or(|t| t > cursor.next_page as usize * LIMIT);
            (repos, more)
        };
        let raw_count = repos.len();
        let mut items = Vec::new();
        for repo in repos {
            let app = repo.summary(&self.host)?;
            if direct.is_some()
                || ((filter.category == "all" || filter.category == app.category)
                    && (filter.platform == "all"
                        || app.platforms.is_empty()
                        || app
                            .platforms
                            .iter()
                            .any(|p| p.eq_ignore_ascii_case(&filter.platform))))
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
        let path = self.path(&app.owner, &app.repo)?;
        let summary = if app.best_format == catalog::LOCAL_TAG {
            self.repository(&path).await?.summary(&self.host)?
        } else {
            app.clone()
        };
        let (releases, readme, starred) = tokio::join!(
            self.releases(&app.owner, &app.repo),
            self.readme(&path),
            self.star(&path, None)
        );
        Ok(Details {
            app: summary,
            releases: releases?,
            readme: readme.unwrap_or_default(),
            starred: starred.unwrap_or(false),
            partial_error: None,
        })
    }
}

impl Forge {
    pub async fn fetch_details_cached(&self, db: &StoreDb, app: &AppSummary) -> Result<Details> {
        let cache_key = format!("forge:v1:detail:{}", app.full_name().to_ascii_lowercase());
        if let Ok(Some(raw)) = db.get_search_cache_async(cache_key.clone(), 300).await
            && let Ok(mut cached) = serde_json::from_str::<Details>(&raw)
        {
            if self.has_token()
                && let Ok(path) = self.path(&app.owner, &app.repo)
            {
                cached.starred = self.star(&path, None).await.unwrap_or(false);
            }
            return Ok(cached);
        }
        let details = self.fetch_details(app).await?;
        if let Ok(raw) = serde_json::to_string(&details) {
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
    #[test]
    fn server_and_token_scope() {
        assert_eq!(
            Forge::normalize_host(" https://Git.Example.org:8443/ ").unwrap(),
            "git.example.org:8443"
        );
        assert_eq!(Forge::normalize_host("codeberg.org").unwrap(), "");
        assert!(Forge::normalize_host("http://example.org").is_err());
        assert!(Forge::normalize_host("git.example.org/path").is_err());
        let mut cfg = AppConfig::default();
        cfg.forge_tokens
            .insert("git.example.org".into(), "test".into());
        assert!(Forge::new(CODEBERG, &cfg).unwrap().token.is_none());
        assert!(Forge::new("git.example.org", &cfg).unwrap().token.is_some());
        for host in [
            "user@git.example.org",
            "git.example.org/path",
            "git.example.org#fragment",
            "http://git.example.org",
        ] {
            assert!(Forge::new(host, &cfg).is_err())
        }
        let ctx = crate::readme_parser::RepoContext::new("codeberg.org/test", "demo", "main");
        assert_eq!(
            ctx.resolve_media_url("./img.png"),
            "https://codeberg.org/test/demo/raw/branch/main/img.png"
        );
    }
    #[tokio::test]
    async fn forge_pagination_assets_and_star() {
        let server = MockServer::start().await;
        let forge = Forge {
            host: "git.example.org".into(),
            base: format!("{}/api/v1", server.uri()),
            token: Some("test".into()),
        };
        let item = json!({"name":"demo","owner":{"login":"alice"},"stars_count":42});
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/search"))
            .and(header("Authorization", "token test"))
            .and(query_param("page", "1"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("x-total-count", "31")
                    .set_body_json(json!({"data":vec![item;LIMIT]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/user"))
            .and(header("Authorization", "token test"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"login":"alice","full_name":"Alice"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let prof = forge.fetch_profile().await.unwrap();
        assert!(prof.authenticated && prof.login == "alice");
        let (p, stars) = forge
            .search(
                &CatalogFilter::default(),
                &SearchWindowCursor::default(),
                false,
            )
            .await
            .unwrap();
        assert!(p.has_next_page && !stars);
        let app = &p.items[0];
        assert_eq!(app.full_name(), "git.example.org/alice/demo");
        assert_eq!(app.stars, 42);
        Mock::given(path("/api/v1/repos/alice/demo/releases")).respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id":1,"tag_name":"v2","html_url":"https://git.example.org/alice/demo","draft":false,"prerelease":false,"assets":[{"id":1,"name":"demo.AppImage","size":42,"browser_download_url":"https://git.example.org/demo.AppImage"}]}]))).mount(&server).await;
        Mock::given(path("/api/v1/repos/alice/demo/raw/README.md"))
            .respond_with(ResponseTemplate::new(200).set_body_string("# Demo"))
            .mount(&server)
            .await;
        for verb in ["GET", "PUT", "DELETE"] {
            Mock::given(method(verb))
                .and(path("/api/v1/user/starred/alice/demo"))
                .and(header("Authorization", "token test"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
        }
        let details = forge.fetch_details(app).await.unwrap();
        assert!(details.starred);
        assert_eq!(details.readme, "# Demo");
        assert_eq!(details.releases[0].assets[0].name, "demo.AppImage");
        for state in [true, false] {
            forge
                .set_starred(&app.owner, &app.repo, state)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn untagged_repos_stay_visible_on_macos_and_windows_while_linux_only_filtered() {
        let server = MockServer::start().await;
        let forge = Forge {
            host: "git.example.org".into(),
            base: format!("{}/api/v1", server.uri()),
            token: None,
        };
        let untagged = json!({"name":"untagged","owner":{"login":"alice"},"stars_count":10});
        let linux_only = json!({
            "name":"wayland-tool",
            "owner":{"login":"bob"},
            "description":"Wayland app for Linux",
            "stars_count":5
        });
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/search"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data":[untagged, linux_only]})),
            )
            .mount(&server)
            .await;

        for platform in ["macos", "windows"] {
            let filter = CatalogFilter {
                platform: platform.into(),
                ..Default::default()
            };
            let (page, _) = forge
                .search(&filter, &SearchWindowCursor::default(), false)
                .await
                .unwrap();
            let names: Vec<_> = page.items.iter().map(|a| a.repo.as_str()).collect();
            assert_eq!(names, vec!["untagged"]);
        }

        let linux_filter = CatalogFilter {
            platform: "linux".into(),
            ..Default::default()
        };
        let (linux_page, _) = forge
            .search(&linux_filter, &SearchWindowCursor::default(), false)
            .await
            .unwrap();
        assert_eq!(linux_page.items.len(), 2);
    }
    #[tokio::test]
    #[ignore = "requires Codeberg"]
    async fn live_codeberg() {
        let forge = Forge::new(CODEBERG, &AppConfig::default()).unwrap();
        let filter = CatalogFilter {
            query: "forgejo/forgejo".into(),
            ..Default::default()
        };
        let (p, _) = forge
            .search(&filter, &SearchWindowCursor::default(), true)
            .await
            .unwrap();
        let app = &p.items[0];
        assert_eq!(app.full_name(), "codeberg.org/forgejo/forgejo");
        let details = forge.fetch_details(app).await.unwrap();
        assert!(!details.readme.is_empty());
        assert!(!details.releases.is_empty());
    }
}
