use crate::{
    catalog::{CatalogFilter, SEARCH_PER_PAGE, SearchWindowCursor},
    db::StoreDb,
    github::{GitHubClient, PagedRepos},
    models::{AppSummary, ReleaseAsset, ReleaseInfo},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const FLATHUB: &str = "flathub.org";
const API: &str = "https://flathub.org/api/v2";
const FLATHUB_SEARCH_TTL_SECS: i64 = 600;
const FLATHUB_DETAIL_TTL_SECS: i64 = 1800;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Details {
    pub app: AppSummary,
    pub releases: Vec<ReleaseInfo>,
    pub readme: String,
    pub starred: bool,
    #[serde(default)]
    pub partial_error: Option<String>,
}

#[allow(async_fn_in_trait)]
pub trait SourceProvider {
    async fn search(
        &self,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        live: bool,
    ) -> Result<(PagedRepos, bool)>;
    async fn fetch_details(&self, app: &AppSummary) -> Result<Details>;
}

impl SourceProvider for GitHubClient {
    async fn search(
        &self,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        live: bool,
    ) -> Result<(PagedRepos, bool)> {
        let plan = cursor
            .search_plan(filter, live)
            .context("Нет следующей страницы")?;
        Ok((
            self.search_repositories_page(
                &plan.query,
                plan.sort,
                cursor.next_page,
                SEARCH_PER_PAGE,
                plan.filter_non_apps,
            )
            .await?,
            plan.supports_star_cursor,
        ))
    }
    async fn fetch_details(&self, app: &AppSummary) -> Result<Details> {
        let (o, r) = (&app.owner, &app.repo);
        let (repo, releases, readme, starred) = tokio::join!(
            self.fetch_repository(o, r),
            self.fetch_releases(o, r),
            self.fetch_readme(o, r, &app.default_branch),
            self.is_starred(o, r)
        );
        // Distinguish complete upstream failure (e.g. 503/offline without cache) from an empty repo.
        if repo.is_err()
            && readme.is_err()
            && let Err(rel_err) = releases
        {
            return Err(rel_err.context(format!("Не удалось загрузить карточку {o}/{r}")));
        }
        let partial_error = match (&releases, &readme) {
            (Err(e), _) => Some(e.to_string()),
            (Ok(_), Err(e)) if !e.to_string().contains("HTTP 404") => Some(e.to_string()),
            _ => None,
        };
        Ok(Details {
            app: repo.unwrap_or_else(|_| app.clone()),
            releases: releases.unwrap_or_default(),
            readme: readme.unwrap_or_default(),
            starred: starred.unwrap_or_default(),
            partial_error,
        })
    }
}

pub struct Flathub;
fn valid(id: &str) -> bool {
    id.split('.').count() >= 3
        && id.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
}
fn field(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_owned()
}
fn summary(v: &Value, id: &str) -> AppSummary {
    let verified = v["verification_verified"] == true
        || v["metadata"]["flathub::verification::verified"] == true;
    let category = match v["main_categories"].as_str().unwrap_or_default() {
        "game" | "games" => "games",
        "graphics" | "audiovideo" | "audio" | "video" => "media",
        "development" => "dev",
        "network" => "network",
        "office" => "reading",
        _ => "utils",
    };
    AppSummary {
        owner: FLATHUB.into(),
        repo: id.into(),
        name: field(v, "name"),
        description: format!(
            "{}{}",
            if verified {
                "✓ Разработчик подтверждён · "
            } else {
                ""
            },
            field(v, "summary")
        ),
        category: category.into(),
        platforms: vec!["linux".into()],
        stars: 0,
        forks: 0,
        open_issues: 0,
        downloads: v["installs_last_month"].as_u64().unwrap_or_default(),
        latest_version: "stable".into(),
        best_format: "Flatpak".into(),
        license: field(v, "project_license"),
        pushed_at: String::new(),
        default_branch: "stable".into(),
        is_new: false,
        avatar_url: field(v, "icon"),
    }
}

fn page(v: Value, filter: &CatalogFilter, n: u32) -> Result<PagedRepos> {
    let hits = v["hits"].as_array().context("Некорректный ответ Flathub")?;
    ensure!(
        v["page"].as_u64() == Some(n.into()),
        "Неожиданная страница Flathub"
    );
    let items = hits
        .iter()
        .filter_map(|hit| {
            let id = hit["app_id"].as_str()?;
            if !valid(id) || hit["type"] != "desktop-application" {
                return None;
            }
            let app = summary(hit, id);
            (filter.category == "all" || app.category == filter.category).then_some(app)
        })
        .collect();
    Ok(PagedRepos {
        items,
        total_count: v["totalHits"].as_u64(),
        raw_count: hits.len(),
        has_next_page: v["totalPages"].as_u64().unwrap_or(0) > u64::from(n),
        min_stars: None,
    })
}

async fn metadata(id: &str) -> Result<Value> {
    ensure!(valid(id), "Некорректный ID Flathub");
    let data: Value = crate::shared_http()?
        .get(format!("{API}/appstream/{id}"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    ensure!(data["id"] == id, "ID Flathub не совпадает");
    Ok(data)
}

fn stable(v: &Value) -> Option<&Value> {
    v["releases"]
        .as_array()?
        .iter()
        .find(|r| r["type"] != "development" && r["version"].is_string())
}
pub async fn latest(id: &str) -> Result<String> {
    let data = metadata(id).await?;
    Ok(field(
        stable(&data).context("Нет версии Flathub")?,
        "version",
    ))
}
fn details(v: &Value, id: &str) -> Details {
    let mut app = summary(v, id);
    let mut readme = field(v, "description");
    for screenshot in v["screenshots"].as_array().into_iter().flatten().take(6) {
        let url = field(&screenshot["sizes"][0], "src");
        if url.starts_with("https://dl.flathub.org/") {
            readme.push_str(&format!("\n\n![{}]({url})", app.name));
        }
    }
    let release = stable(v).unwrap_or(&Value::Null);
    if let Some(version) = release["version"].as_str() {
        app.latest_version = version.into();
    }
    if let Some(date) = release["timestamp"]
        .as_str()
        .and_then(|s| s.parse().ok())
        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
    {
        app.pushed_at = date.to_rfc3339();
    }
    let info = ReleaseInfo {
        id: 1,
        tag_name: app.latest_version.clone(),
        name: app.name.clone(),
        body: field(release, "description"),
        prerelease: false,
        draft: false,
        published_at: app.pushed_at.clone(),
        html_url: format!("https://flathub.org/apps/{id}"),
        assets: vec![ReleaseAsset {
            id: 1,
            name: format!("{id}.flatpakref"),
            size: 0,
            download_count: 0,
            browser_download_url: format!("https://dl.flathub.org/repo/appstream/{id}.flatpakref"),
            content_type: "application/vnd.flatpak.ref".into(),
            digest: None,
        }],
    };
    Details {
        app,
        releases: vec![info],
        readme,
        starred: false,
        partial_error: None,
    }
}
impl Flathub {
    pub async fn search_cached(
        &self,
        db: &StoreDb,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        force_refresh: bool,
    ) -> Result<(PagedRepos, bool)> {
        let q = filter.query.trim();
        let n = cursor.next_page;
        let cache_key = format!("flathub:v1:search:{}:{n}", q.to_ascii_lowercase());
        if !force_refresh
            && let Ok(Some(raw)) = db
                .get_search_cache_async(cache_key.clone(), FLATHUB_SEARCH_TTL_SECS)
                .await
            && let Ok(data) = serde_json::from_str::<Value>(&raw)
            && let Ok(paged) = page(data, filter, n)
        {
            return Ok((paged, false));
        }
        let data: Value = crate::shared_http()?
            .post(format!("{API}/search"))
            .json(&json!({"query": q, "page": n}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let paged = page(data.clone(), filter, n)?;
        if let Ok(raw) = serde_json::to_string(&data) {
            let _ = db.put_search_cache_async(cache_key, raw).await;
        }
        Ok((paged, false))
    }

    pub async fn fetch_details_cached(&self, db: &StoreDb, app: &AppSummary) -> Result<Details> {
        let cache_key = format!("flathub:v1:appstream:{}", app.repo);
        if let Ok(Some(raw)) = db
            .get_search_cache_async(cache_key.clone(), FLATHUB_DETAIL_TTL_SECS)
            .await
            && let Ok(data) = serde_json::from_str::<Value>(&raw)
            && data["id"] == app.repo
        {
            return Ok(details(&data, &app.repo));
        }
        let data = metadata(&app.repo).await?;
        if let Ok(raw) = serde_json::to_string(&data) {
            let _ = db.put_search_cache_async(cache_key, raw).await;
        }
        Ok(details(&data, &app.repo))
    }
}

impl SourceProvider for Flathub {
    async fn search(
        &self,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        _: bool,
    ) -> Result<(PagedRepos, bool)> {
        let n = cursor.next_page;
        let data = crate::shared_http()?
            .post(format!("{API}/search"))
            .json(&json!({"query":filter.query.trim(),"page":n}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok((page(data, filter, n)?, false))
    }
    async fn fetch_details(&self, app: &AppSummary) -> Result<Details> {
        Ok(details(&metadata(&app.repo).await?, &app.repo))
    }
}

#[test]
fn flathub_mapping() {
    let hit = json!({"app_id":"org.test.App","type":"desktop-application","name":"Example","verification_verified":true,"main_categories":"graphics"});
    let p = page(
        json!({"page":1,"totalPages":2,"hits":[hit]}),
        &CatalogFilter::default(),
        1,
    )
    .unwrap();
    assert!(p.has_next_page);
    assert_eq!(p.items[0].full_name(), "flathub.org/org.test.App");
    assert_eq!(p.items[0].category, "media");
    assert!(!valid("../org.test.App"));
    let d = details(&json!({"releases":[{"version":"2.1"}]}), "org.test.App");
    assert_eq!(d.releases[0].tag_name, "2.1");
    assert!(
        d.releases[0].assets[0]
            .browser_download_url
            .ends_with("/org.test.App.flatpakref")
    );
}

#[tokio::test]
#[ignore = "requires live Flathub API"]
async fn live_flathub() {
    let filter = CatalogFilter {
        query: "gimp".into(),
        ..Default::default()
    };
    let (result, _) = Flathub
        .search(&filter, &SearchWindowCursor::default(), true)
        .await
        .unwrap();
    let hit = result
        .items
        .iter()
        .find(|a| a.repo == "org.gimp.GIMP")
        .unwrap();
    let data = Flathub.fetch_details(hit).await.unwrap();
    assert!(!data.readme.is_empty());
    let url = &data.releases[0].assets[0].browser_download_url;
    let body = crate::shared_http()
        .unwrap()
        .get(url)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let spec = crate::installer::parse_flatpakref(&body).unwrap();
    assert_eq!(spec.name, hit.repo);
    assert_eq!(spec.branch.as_deref(), Some("stable"));
}
