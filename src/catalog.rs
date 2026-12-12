use crate::models::AppSummary;

const SEED_CATALOG_JSON: &str = include_str!("../data/catalog.json");

pub fn load_seed_catalog() -> Vec<AppSummary> {
    serde_json::from_str(SEED_CATALOG_JSON).unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct CatalogFilter {
    pub nav_section: String, // "discover" | "new" | "popular" | "starred" | "installed"
    pub platform: String,    // "all" | "linux" | "windows" | "macos" | "android"
    pub category: String,    // "all" | "ai" | "dev" | "privacy" | "network" | "media" | "reading" | "social" | "utils"
    pub sort_by: String,     // "popular" | "stars" | "updated"
    pub query: String,
}

impl Default for CatalogFilter {
    fn default() -> Self {
        Self {
            nav_section: "discover".into(),
            platform: "linux".into(),
            category: "all".into(),
            sort_by: "popular".into(),
            query: String::new(),
        }
    }
}

pub fn filter_catalog(apps: &[AppSummary], filter: &CatalogFilter) -> Vec<AppSummary> {
    let q = filter.query.trim().to_lowercase();
    let mut out: Vec<AppSummary> = apps
        .iter()
        .filter(|app| {
            if filter.nav_section == "new" && !app.is_new {
                return false;
            }
            if filter.platform != "all"
                && !app.platforms.is_empty()
                && !app
                    .platforms
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&filter.platform))
            {
                return false;
            }
            if filter.category != "all"
                && !app.category.eq_ignore_ascii_case(&filter.category)
            {
                return false;
            }
            if !q.is_empty() {
                let hay = format!(
                    "{} {} {} {} {}",
                    app.name, app.owner, app.repo, app.description, app.category
                )
                .to_lowercase();
                if !hay.contains(&q) {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    match filter.nav_section.as_str() {
        "popular" => out.sort_by_key(|a| std::cmp::Reverse(a.stars)),
        "new" => out.sort_by(|a, b| b.pushed_at.cmp(&a.pushed_at)),
        _ => match filter.sort_by.as_str() {
            "stars" => out.sort_by_key(|a| std::cmp::Reverse(a.stars)),
            "updated" => out.sort_by(|a, b| b.pushed_at.cmp(&a.pushed_at)),
            _ => out.sort_by(|a, b| {
                let score_a = a.stars.saturating_mul(2) + (a.downloads / 1000);
                let score_b = b.stars.saturating_mul(2) + (b.downloads / 1000);
                score_b.cmp(&score_a)
            }),
        },
    }

    out
}

pub fn category_label(id: &str) -> &'static str {
    match id {
        "all" => "Все категории",
        "ai" => "ИИ и агенты",
        "dev" => "Разработка / CLI",
        "privacy" => "Приватность",
        "network" => "Сеть и файлы",
        "media" => "Медиа и графика",
        "reading" => "Чтение и заметки",
        "social" => "Соцсети и чаты",
        "utils" => "Утилиты",
        _ => "Другое",
    }
}
