// Public GitLab v4 projects. Keep the full namespace, including subgroups.
use crate::{
    catalog::{CatalogFilter, SEARCH_PER_PAGE, SearchWindowCursor},
    config::AppConfig,
    github::{PagedRepos, infer_category, infer_format_tag, infer_platforms},
    models::{AppSummary, ReleaseAsset, ReleaseInfo},
    sources::{Details, SourceProvider},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use url::Url;

const DEFAULT: &str = "gitlab.com";
pub struct GitLab {
    host: String,
    api: String,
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
            avatar_url: self.avatar_url.unwrap_or_default(),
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
    links: Vec<Link>,
}
#[derive(Deserialize)]
struct Link {
    id: u64,
    url: String,
    direct_asset_url: Option<String>,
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
        // Only explicit Generic Package Registry links from the same server.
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
    fn new(host: &str) -> Result<Self> {
        let url = Url::parse(&format!("https://{host}"))?;
        ensure!(
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.as_str() == format!("https://{host}/"),
            "Укажите имя сервера GitLab без пути"
        );
        Ok(Self {
            host: host.into(),
            api: format!("https://{host}/api/v4/projects"),
        })
    }
    pub fn configured() -> Result<Self> {
        Self::from_config(&AppConfig::load())
    }
    pub fn from_config(cfg: &AppConfig) -> Result<Self> {
        let host = cfg.gitlab_host.trim();
        if host.is_empty() {
            return Self::new(DEFAULT);
        }
        ensure!(
            host != "codeberg.org" && host != cfg.forge_host,
            "Для GitLab нужен отдельный сервер"
        );
        Self::new(host)
    }
    pub fn for_owner(owner: &str) -> Option<Self> {
        Self::for_owner_with_config(owner, &AppConfig::load())
    }
    pub fn for_owner_with_config(owner: &str, cfg: &AppConfig) -> Option<Self> {
        let (host, _) = owner.split_once('/')?;
        if host == DEFAULT {
            return Self::new(DEFAULT).ok();
        }
        Self::from_config(cfg).ok().filter(|g| g.host == host)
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
    pub async fn releases(&self, owner: &str, repo: &str) -> Result<Vec<ReleaseInfo>> {
        let project = self.project(owner, repo)?;
        let resp = crate::shared_http()?
            .get(format!("{project}/releases?per_page=30"))
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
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
    async fn readme(&self, project: &str) -> Result<String> {
        Ok(crate::shared_http()?
            .get(format!("{project}/repository/files/README.md/raw?ref=HEAD"))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?)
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
            let p = client
                .get(format!("{}/{}", self.api, encode(path)))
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
            let mut req = client.get(&self.api).query(&[
                ("visibility", "public"),
                ("archived", "false"),
                ("order_by", sort),
                ("sort", "desc"),
                ("page", &cursor.next_page.to_string()),
                ("per_page", &SEARCH_PER_PAGE.to_string()),
            ]);
            if !q.is_empty() {
                req = req.query(&[("search", q)]);
            }
            let res = req.send().await?.error_for_status()?;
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
                || ((filter.platform == "all" || app.platforms.contains(&filter.platform))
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
        let project = self.project(&app.owner, &app.repo)?;
        let (releases, readme) =
            tokio::join!(self.releases(&app.owner, &app.repo), self.readme(&project));
        Ok(Details {
            app: app.clone(),
            readme: readme.unwrap_or_default(),
            releases: releases?,
            starred: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{path, query_param},
    };
    #[tokio::test]
    async fn public_search_and_nested_project() {
        let server = MockServer::start().await;
        let lab = GitLab {
            host: "git.example.org".into(),
            api: format!("{}/api/v4/projects", server.uri()),
        };
        let project = json!({"name":"Tool","path_with_namespace":"group/sub/tool","star_count":42,"forks_count":3});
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
        let base = "/api/v4/projects/group%2Fsub%2Ftool";
        Mock::given(path(base))
            .respond_with(ResponseTemplate::new(200).set_body_json(project))
            .expect(1)
            .mount(&server)
            .await;
        f.query = "https://git.example.org/group/sub/tool.git".into();
        let (p, _) = lab.search(&f, &cursor, true).await.unwrap();
        assert!(!p.has_next_page);
        Mock::given(path(format!("{base}/repository/files/README.md/raw")))
            .and(query_param("ref", "HEAD"))
            .respond_with(ResponseTemplate::new(200).set_body_string("# Tool"))
            .mount(&server)
            .await;
        Mock::given(path(format!("{base}/releases"))).respond_with(ResponseTemplate::new(200).set_body_json(json!([{"tag_name":"v1","released_at":"2026-12-01T00:00:00Z","description":"[App](https://git.example.org/api/v4/projects/2/packages/generic/app/v1/app.AppImage)","assets":{"links":[{"id":4,"url":"https://example.org/tool-linux.tar.gz"},{"id":5,"url":"http://example.org/file"},{"id":6,"url":"https://git.example.org/group/sub/tool/-/archive/v1/sources.zip"}]}}]))).mount(&server).await;
        let details = lab.fetch_details(&p.items[0]).await.unwrap();
        assert_eq!(details.readme, "# Tool");
        assert_eq!(details.releases[0].assets.len(), 2);
        assert_eq!(details.releases[0].assets[1].name, "app.AppImage");
        assert!(lab.project("other.org/group", "tool").is_err());
        assert!(!valid("group/../tool"));
    }
    #[tokio::test]
    #[ignore = "requires gitlab.com"]
    async fn live_gitlab() {
        let lab = GitLab::new(DEFAULT).unwrap();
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
