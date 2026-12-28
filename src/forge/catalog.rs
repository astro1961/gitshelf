// The repository search service can be throttled independently of direct lookups.
use super::{CODEBERG, Forge, SearchLimited};
use crate::{
    catalog::{CatalogFilter, SearchWindowCursor},
    db::StoreDb,
    github::PagedRepos,
    models::AppSummary,
    sources::SourceProvider,
};
use anyhow::{Result, bail};
use chrono::{Local, Utc};

const FRESH: i64 = 15 * 60;
const STALE: i64 = 7 * 24 * 60 * 60;

// No requests are made for these entries until a user opens a card.
// Public API snapshot, 2026-12-17.
struct Pick {
    key: &'static str,
    stars: u64,
    forks: u64,
    updated: &'static str,
    category: &'static str,
    platforms: &'static [&'static str],
    description: &'static str,
}

const PICKS: &[Pick] = &[
    Pick {
        key: "forgejo/forgejo",
        stars: 5946,
        forks: 1067,
        updated: "2026-12-16T21:15:57Z",
        category: "dev",
        platforms: &["linux", "macos", "windows"],
        description: "Сервер для совместной работы над Git-проектами",
    },
    Pick {
        key: "dnkl/foot",
        stars: 2399,
        forks: 268,
        updated: "2026-12-14T14:18:08Z",
        category: "dev",
        platforms: &["linux"],
        description: "Терминал для Wayland",
    },
    Pick {
        key: "dnkl/fuzzel",
        stars: 1013,
        forks: 89,
        updated: "2026-12-14T13:49:30Z",
        category: "utils",
        platforms: &["linux"],
        description: "Запуск приложений и поиск в Wayland",
    },
    Pick {
        key: "kramo/cartridges",
        stars: 73,
        forks: 15,
        updated: "2026-09-03T11:03:02Z",
        category: "media",
        platforms: &["linux"],
        description: "Библиотека игр и лаунчер для Linux",
    },
    Pick {
        key: "mikf/gallery-dl",
        stars: 621,
        forks: 117,
        updated: "2026-12-16T16:46:35Z",
        category: "network",
        platforms: &["linux", "macos", "windows"],
        description: "Загрузка галерей и подборок изображений из терминала",
    },
    Pick {
        key: "ravachol/kew",
        stars: 301,
        forks: 44,
        updated: "2026-12-11T20:56:30Z",
        category: "media",
        platforms: &["linux"],
        description: "Музыкальный проигрыватель для терминала",
    },
    Pick {
        key: "LGFae/awww",
        stars: 490,
        forks: 29,
        updated: "2026-12-01T00:26:01Z",
        category: "utils",
        platforms: &["linux"],
        description: "Управление обоями в Wayland",
    },
    Pick {
        key: "dnkl/fnott",
        stars: 195,
        forks: 31,
        updated: "2026-12-14T13:53:04Z",
        category: "utils",
        platforms: &["linux"],
        description: "Уведомления рабочего стола Wayland",
    },
    Pick {
        key: "forgejo-contrib/forgejo-cli",
        stars: 592,
        forks: 96,
        updated: "2026-12-15T16:31:08Z",
        category: "dev",
        platforms: &["linux", "macos", "windows"],
        description: "Клиент командной строки для Forgejo",
    },
    Pick {
        key: "fairyglade/ly",
        stars: 782,
        forks: 85,
        updated: "2026-12-16T00:05:32Z",
        category: "utils",
        platforms: &["linux"],
        description: "Текстовый экран входа в систему",
    },
    Pick {
        key: "naev/naev",
        stars: 82,
        forks: 27,
        updated: "2026-12-16T02:32:50Z",
        category: "media",
        platforms: &["linux", "macos", "windows"],
        description: "Космическая ролевая игра",
    },
];

pub(super) const LOCAL_TAG: &str = "Codeberg";

fn picks(query: &str) -> PagedRepos {
    let query = query.to_lowercase();
    let items: Vec<_> = PICKS
        .iter()
        .filter(|p| {
            format!("{} {}", p.key, p.description)
                .to_lowercase()
                .contains(&query)
        })
        .map(|p| {
            let (owner, repo) = p.key.split_once('/').unwrap();
            AppSummary {
                owner: format!("{CODEBERG}/{owner}"),
                repo: repo.into(),
                name: repo.into(),
                description: p.description.into(),
                category: p.category.into(),
                platforms: p.platforms.iter().map(|plat| (*plat).into()).collect(),
                stars: p.stars,
                forks: p.forks,
                open_issues: 0,
                downloads: 0,
                latest_version: String::new(),
                best_format: LOCAL_TAG.into(),
                license: "—".into(),
                pushed_at: p.updated.into(),
                default_branch: String::new(),
                is_new: false,
                avatar_url: String::new(),
            }
        })
        .collect();
    PagedRepos {
        raw_count: items.len(),
        total_count: Some(items.len() as u64),
        items,
        has_next_page: false,
        min_stars: None,
    }
}

impl Forge {
    pub async fn catalog_page(
        &self,
        db: &StoreDb,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
    ) -> Result<(PagedRepos, String)> {
        if self.direct_path(&filter.query).is_some() {
            return Ok((self.search(filter, cursor, true).await?.0, String::new()));
        }
        // Serialize search requests so a rapid navigation change observes the
        // previous response's Retry-After before issuing another request.
        static SEARCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _guard = SEARCH.lock().await;
        let key = format!(
            "forge:v1:{}:{}:{}:{}",
            self.base,
            cursor.next_page,
            filter.sort_by == "updated",
            filter.query.trim()
        );
        let pause_key = format!("forge:retry:{}", self.base);
        let cached = |ttl| {
            db.get_search_cache(&key, ttl)
                .ok()
                .flatten()
                .and_then(|json| serde_json::from_str::<PagedRepos>(&json).ok())
        };
        let mut notice = String::new();
        let mut page = if let Some(page) = cached(FRESH) {
            page
        } else {
            let mut until = db
                .get_search_cache(&pause_key, i64::MAX)?
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0);
            let mut result = None;
            if until <= Utc::now().timestamp() {
                // The API query does not depend on local category/platform filters.
                let all = CatalogFilter {
                    platform: "all".into(),
                    category: "all".into(),
                    ..filter.clone()
                };
                match self.search(&all, cursor, false).await {
                    Ok((page, _)) => {
                        db.put_search_cache(&key, &serde_json::to_string(&page)?)?;
                        result = Some(page);
                    }
                    Err(err) => match err.downcast_ref::<SearchLimited>() {
                        Some(limit) => {
                            until = limit.0;
                            db.put_search_cache(&pause_key, &until.to_string())?;
                        }
                        None => return Err(err),
                    },
                }
            }
            if let Some(page) = result {
                page
            } else {
                let retry = chrono::DateTime::from_timestamp(until, 0)
                    .unwrap_or(chrono::DateTime::<Utc>::MAX_UTC)
                    .with_timezone(&Local)
                    .format("%d.%m %H:%M:%S")
                    .to_string();
                let hint = format!(
                    "Поиск ограничен (429). Повторите после {retry} или введите owner/repo."
                );
                if let Some(page) = cached(STALE) {
                    notice = format!("Из кэша. {hint}");
                    page
                } else if self.host == CODEBERG && cursor.next_page == 1 {
                    let page = picks(filter.query.trim());
                    if page.items.is_empty() {
                        bail!("{hint}")
                    }
                    notice = format!("Локальная подборка Codeberg. {hint}");
                    page
                } else {
                    bail!("{hint}")
                }
            }
        };
        page.items.retain(|app| {
            (filter.category == "all" || filter.category == app.category)
                && (filter.platform == "all"
                    || app.platforms.is_empty()
                    || app
                        .platforms
                        .iter()
                        .any(|p| p.eq_ignore_ascii_case(&filter.platform)))
        });
        Ok((page, notice))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forge::retry_at;
    use serde_json::json;
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};

    #[test]
    fn local_picks_have_three_distinct_orders() {
        let orders = ["popular", "stars", "updated"].map(|mode| {
            let mut apps = picks("").items;
            crate::catalog::sort_catalog(&mut apps, mode);
            apps.into_iter().map(|a| a.repo).collect::<Vec<_>>()
        });
        assert_ne!(orders[0], orders[1]);
        assert_ne!(orders[1], orders[2]);
        assert_ne!(orders[0], orders[2]);
    }

    #[test]
    fn retry_after_formats() {
        assert_eq!(retry_at(Some("120"), 100), 220);
        assert_eq!(
            retry_at(Some("Wed, 21 Oct 2015 07:28:00 GMT"), 100),
            1445412480
        );
        assert_eq!(retry_at(None, 100), 400);
        assert_eq!(retry_at(Some("invalid"), 100), 400);
    }

    fn provider(server: &MockServer) -> Forge {
        Forge {
            host: CODEBERG.into(),
            base: format!("{}/api/v1", server.uri()),
            token: None,
        }
    }

    #[tokio::test]
    async fn pause_survives_restart_and_allows_direct_lookup() {
        let server = MockServer::start().await;
        let forge = provider(&server);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cache.db");
        let db = StoreDb::open(&file).unwrap();
        Mock::given(path("/api/v1/repos/search"))
            .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "120"))
            .expect(1)
            .mount(&server)
            .await;
        let mut filter = CatalogFilter {
            platform: "all".into(),
            ..Default::default()
        };
        let cursor = SearchWindowCursor::default();
        let (page, msg) = forge.catalog_page(&db, &filter, &cursor).await.unwrap();
        assert!(msg.contains("Локальная") && !page.has_next_page && !page.items.is_empty());
        drop(db);
        let db = StoreDb::open(&file).unwrap();
        filter.query = "foot".into();
        let (page, _) = forge.catalog_page(&db, &filter, &cursor).await.unwrap();
        assert_eq!(page.items[0].full_name(), "codeberg.org/dnkl/foot");
        filter.query = "unknown-project".into();
        assert!(
            forge
                .catalog_page(&db, &filter, &cursor)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("owner/repo")
        );
        Mock::given(path("/api/v1/repos/dnkl/foot"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    json!({"name":"foot","owner":{"login":"dnkl"},"stars_count":42}),
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        filter.query = "dnkl/foot".into();
        let (page, msg) = forge.catalog_page(&db, &filter, &cursor).await.unwrap();
        assert!(msg.is_empty());
        assert_eq!(page.items[0].stars, 42);
    }

    #[tokio::test]
    async fn reuse_fresh_results_and_fall_back_to_stale_on_429() {
        let server = MockServer::start().await;
        let forge = provider(&server);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cache.db");
        let db = StoreDb::open(&file).unwrap();
        let filter = CatalogFilter::default();
        let cursor = SearchWindowCursor::default();
        Mock::given(path("/api/v1/repos/search"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"data":[{"name":"demo","owner":{"login":"alice"}}]})),
            )
            .expect(1)
            .mount(&server)
            .await;
        for _ in 0..2 {
            let (page, msg) = forge.catalog_page(&db, &filter, &cursor).await.unwrap();
            assert!(msg.is_empty());
            assert_eq!(page.items[0].repo, "demo");
        }
        server.verify().await;
        server.reset().await;
        rusqlite::Connection::open(&file)
            .unwrap()
            .execute("UPDATE search_cache SET updated_at=updated_at-1000", [])
            .unwrap();
        Mock::given(path("/api/v1/repos/search"))
            .respond_with(ResponseTemplate::new(429))
            .expect(1)
            .mount(&server)
            .await;
        let (page, msg) = forge.catalog_page(&db, &filter, &cursor).await.unwrap();
        assert!(msg.contains("кэша"));
        assert_eq!(page.items[0].repo, "demo");
    }

    #[tokio::test]
    async fn catalog_page_keeps_untagged_and_filters_linux_only_on_macos_and_windows() {
        let server = MockServer::start().await;
        let forge = provider(&server);
        let dir = tempfile::tempdir().unwrap();
        let db = StoreDb::open(&dir.path().join("cache.db")).unwrap();
        let cursor = SearchWindowCursor::default();
        Mock::given(path("/api/v1/repos/search"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [
                    {"name": "untagged", "owner": {"login": "alice"}},
                    {"name": "linux-app", "owner": {"login": "bob"}, "description": "Linux only tool"}
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;

        for platform in ["macos", "windows"] {
            let filter = CatalogFilter {
                platform: platform.into(),
                ..Default::default()
            };
            let (page, msg) = forge.catalog_page(&db, &filter, &cursor).await.unwrap();
            assert!(msg.is_empty());
            let names: Vec<_> = page.items.iter().map(|a| a.repo.as_str()).collect();
            assert_eq!(names, vec!["untagged"]);
        }

        let linux_filter = CatalogFilter {
            platform: "linux".into(),
            ..Default::default()
        };
        let (linux_page, _) = forge
            .catalog_page(&db, &linux_filter, &cursor)
            .await
            .unwrap();
        assert_eq!(linux_page.items.len(), 2);
    }
}
