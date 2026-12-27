use crate::models::AppSummary;

const SEED_CATALOG_JSON: &str = include_str!("../data/catalog.json");

pub fn load_seed_catalog() -> Vec<AppSummary> {
    serde_json::from_str(SEED_CATALOG_JSON).unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct CatalogFilter {
    pub nav_section: String, // "discover" | "new" | "popular" | "starred" | "installed"
    pub platform: String,    // "all" | "linux" | "windows" | "macos" | "android"
    pub category: String, // "all" | "ai" | "dev" | "privacy" | "network" | "media" | "games" | "reading" | "social" | "utils"
    pub sort_by: String,  // "popular" | "stars" | "updated"
    pub query: String,
}

impl Default for CatalogFilter {
    fn default() -> Self {
        Self {
            nav_section: "discover".into(),
            platform: crate::asset_ranker::HostEnv::detect().platform_id().into(),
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
            if filter.category != "all" && !app.category.eq_ignore_ascii_case(&filter.category) {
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

    sort_catalog(&mut out, &filter.sort_by);
    out
}

pub fn sort_catalog(apps: &mut [AppSummary], mode: &str) {
    use std::cmp::Reverse;
    match mode {
        "stars" => apps.sort_by_key(|a| Reverse(a.stars)),
        "updated" => apps.sort_by_cached_key(|a| {
            Reverse(chrono::DateTime::parse_from_rfc3339(&a.pushed_at).ok())
        }),
        _ => apps.sort_by_key(|a| {
            Reverse(u128::from(a.stars) + 10 * u128::from(a.forks) + u128::from(a.downloads / 1000))
        }),
    }
}

pub fn category_label(id: &str) -> &'static str {
    match id {
        "all" => "Все категории",
        "ai" => "ИИ и агенты",
        "dev" => "Разработка / CLI",
        "privacy" => "Приватность",
        "network" => "Сеть и файлы",
        "media" => "Медиа и графика",
        "games" => "Игры",
        "reading" => "Чтение и заметки",
        "social" => "Соцсети и чаты",
        "utils" => "Утилиты",
        _ => "Другое",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSearchPlan {
    pub query: String,
    pub sort: &'static str, // "stars" | "updated"
    pub supports_star_cursor: bool,
    pub filter_non_apps: bool,
}

/// Builds a GitHub Search Repositories query plan for the active filter and optional star cursor.
/// Keeps boolean operators <= 4 to stay safely under GitHub Search API's 5-operator cap.
pub fn build_github_search_plan(
    filter: &CatalogFilter,
    live_search: bool,
    star_cursor: Option<u64>,
) -> Option<CatalogSearchPlan> {
    if matches!(
        filter.nav_section.as_str(),
        "installed" | "starred" | "settings"
    ) {
        return None;
    }

    let trimmed = filter.query.trim();
    if live_search || !trimmed.is_empty() {
        if trimmed.is_empty() {
            return None;
        }
        let sort = match filter.sort_by.as_str() {
            "updated" => "updated",
            _ => "stars",
        };
        let supports_star_cursor = sort == "stars";
        let mut q = trimmed.to_string();
        let lower_q = trimmed.to_ascii_lowercase();
        let has_repo_or_owner_qual =
            lower_q.contains("repo:") || lower_q.contains("user:") || lower_q.contains("org:");
        if !has_repo_or_owner_qual && !lower_q.contains("topic:") {
            match filter.platform.as_str() {
                "linux" => q.push_str(" topic:linux"),
                "windows" => q.push_str(" topic:windows"),
                "macos" => q.push_str(" topic:macos"),
                "android" => q.push_str(" topic:android"),
                _ => {}
            }
        }
        let existing_bool_ops = trimmed
            .split_whitespace()
            .filter(|tok| matches!(*tok, "OR" | "NOT") || tok.starts_with('-'))
            .count();
        let category_clause = match filter.category.as_str() {
            "ai" => Some(("ai OR llm OR ollama", 2usize)),
            "dev" => Some(("cli OR terminal OR editor", 2)),
            "privacy" => Some(("privacy OR vpn OR password", 2)),
            "network" => Some(("network OR torrent OR remote-desktop OR proxy", 3)),
            "media" => Some(("video OR audio OR music OR player", 3)),
            "games" => Some(("game OR gaming OR emulator OR launcher", 3)),
            "reading" => Some(("notes OR markdown OR ebook OR reader", 3)),
            "social" => Some(("chat OR matrix OR telegram OR messenger", 3)),
            "utils" => Some(("utility OR file-manager OR monitor OR launcher", 3)),
            _ => None,
        };
        if !has_repo_or_owner_qual
            && let Some((clause, ops)) = category_clause
            && existing_bool_ops + ops <= 4
        {
            q.push(' ');
            q.push_str(clause);
        }
        if supports_star_cursor && let Some(max_stars) = star_cursor {
            q.push_str(&format!(" stars:0..{max_stars}"));
        }
        return Some(CatalogSearchPlan {
            query: q,
            sort,
            supports_star_cursor,
            filter_non_apps: false,
        });
    }

    let mut parts: Vec<String> = vec![
        "archived:false".into(),
        "fork:false".into(),
        "-topic:awesome-list".into(),
    ];

    match filter.platform.as_str() {
        "linux" => parts.push("topic:linux".into()),
        "windows" => parts.push("topic:windows".into()),
        "macos" => parts.push("topic:macos".into()),
        "android" => parts.push("topic:android".into()),
        _ => {
            if filter.category == "all" {
                parts.push("app OR cli".into());
            }
        }
    }

    // Note: GitHub Search REST API does NOT support parentheses around OR groups
    // (parentheses are treated as literals and return total_count: 0).
    // Keep total boolean operators (NOT + OR) <= 4 (GitHub's hard cap is 5).
    match filter.category.as_str() {
        "ai" => parts.push("ai OR llm OR ollama".into()),
        "dev" => parts.push("cli OR terminal OR editor".into()),
        "privacy" => parts.push("privacy OR vpn OR password".into()),
        "network" => parts.push("network OR torrent OR remote-desktop OR proxy".into()),
        "media" => parts.push("video OR audio OR music OR player".into()),
        "games" => parts.push("game OR gaming OR emulator OR launcher".into()),
        "reading" => parts.push("notes OR markdown OR ebook OR reader".into()),
        "social" => parts.push("chat OR matrix OR telegram OR messenger".into()),
        "utils" => parts.push("utility OR file-manager OR monitor OR launcher".into()),
        _ => {}
    }

    let (sort, supports_star_cursor) = match filter.nav_section.as_str() {
        "new" => {
            let cutoff = (chrono::Utc::now() - chrono::Duration::days(90))
                .format("%Y-%m-%d")
                .to_string();
            parts.push(format!("created:>{cutoff}"));
            parts.push("stars:>20".into());
            if filter.sort_by == "updated" {
                ("updated", false)
            } else {
                if let Some(max) = star_cursor {
                    if max <= 20 {
                        return None;
                    }
                    parts.pop();
                    parts.push(format!("stars:21..{max}"));
                }
                ("stars", true)
            }
        }
        "popular" if filter.sort_by == "updated" => {
            parts.push("stars:>100".into());
            ("updated", false)
        }
        "popular" => {
            if let Some(max_stars) = star_cursor {
                if max_stars < 10 {
                    return None;
                }
                parts.push(format!("stars:10..{max_stars}"));
            } else {
                parts.push("stars:>100".into());
            }
            ("stars", true)
        }
        _ => {
            if filter.sort_by == "updated" {
                parts.push("stars:>50".into());
                ("updated", false)
            } else {
                if let Some(max_stars) = star_cursor {
                    if max_stars < 10 {
                        return None;
                    }
                    parts.push(format!("stars:10..{max_stars}"));
                } else {
                    parts.push("stars:>50".into());
                }
                ("stars", true)
            }
        }
    };

    Some(CatalogSearchPlan {
        query: parts.join(" "),
        sort,
        supports_star_cursor,
        filter_non_apps: true,
    })
}

pub const SEARCH_PER_PAGE: u32 = 100;
pub const SEARCH_WINDOW_CAP: u32 = 1000;

/// Tracks pagination across GitHub Search API's 1000-result cap using inclusive star windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchWindowCursor {
    pub next_page: u32,
    pub star_cursor: Option<u64>,
    pub created_ranges: Vec<(i64, i64)>,
    pub window_min_stars: Option<u64>,
    pub has_more: bool,
}

impl Default for SearchWindowCursor {
    fn default() -> Self {
        Self {
            next_page: 1,
            star_cursor: None,
            created_ranges: Vec::new(),
            window_min_stars: None,
            has_more: true,
        }
    }
}

impl SearchWindowCursor {
    pub fn reset(&mut self, has_more: bool) {
        self.next_page = 1;
        self.created_ranges.clear();
        self.star_cursor = None;
        self.window_min_stars = None;
        self.has_more = has_more;
    }

    pub fn search_plan(&self, filter: &CatalogFilter, live: bool) -> Option<CatalogSearchPlan> {
        let mut plan = build_github_search_plan(filter, live, self.star_cursor)?;
        if let Some(&(start, end)) = self.created_ranges.last() {
            let date = |t| {
                chrono::DateTime::from_timestamp(t, 0)
                    .unwrap()
                    .format("%Y-%m-%dT%H:%M:%SZ")
                    .to_string()
            };
            let (base, _) = plan.query.rsplit_once(" stars:")?;
            plan.query = format!(
                "{base} stars:{} created:{}..{}",
                self.star_cursor?,
                date(start),
                date(end)
            );
        }
        Some(plan)
    }

    fn split_dates(&mut self, start: i64, end: i64) {
        let mid = start + (end - start) / 2;
        self.created_ranges.push((start, mid));
        self.created_ranges.push((mid + 1, end));
    }

    /// Advances pagination after fetching `self.next_page` of `per_page` items.
    ///
    /// Rules:
    /// - Within the 1000-result window: increments `next_page` while `has_next_page` holds.
    /// - At the 1000-result cap (for star-sorted feeds): opens the next window inclusively at
    ///   `<= window_min_stars` (deduplication by `owner/repo` removes boundary overlap).
    /// - If a full 1000-result window did not decrease the upper star bound (`min >= prev`),
    ///   exhaust disjoint creation-time ranges before lowering the star bound.
    #[allow(clippy::too_many_arguments)]
    pub fn advance_search_page(
        &mut self,
        filter: &CatalogFilter,
        live_search: bool,
        supports_star_cursor: bool,
        per_page: u32,
        raw_count: usize,
        page_min_stars: Option<u64>,
        has_next_page: bool,
    ) {
        if let Some(ms) = page_min_stars {
            self.window_min_stars = Some(match self.window_min_stars {
                Some(cur) => cur.min(ms),
                None => ms,
            });
        }

        let fetched_in_window = self.next_page.saturating_mul(per_page);
        if has_next_page && fetched_in_window < SEARCH_WINDOW_CAP {
            self.next_page = self.next_page.saturating_add(1);
            self.has_more = true;
            return;
        }

        let reached_window_cap =
            fetched_in_window >= SEARCH_WINDOW_CAP && (raw_count > 0 || self.next_page > 1);
        let next = if let Some((start, end)) = self.created_ranges.pop() {
            if reached_window_cap && start < end {
                self.split_dates(start, end);
            }
            if self.created_ranges.is_empty() {
                self.star_cursor.and_then(|n| n.checked_sub(1))
            } else {
                self.star_cursor
            }
        } else if supports_star_cursor && reached_window_cap {
            self.window_min_stars.and_then(|min| {
                if self.star_cursor == Some(min) {
                    if filter.nav_section == "new"
                        || filter
                            .query
                            .split_whitespace()
                            .any(|q| q.starts_with("created:"))
                    {
                        return min.checked_sub(1);
                    }
                    self.split_dates(0, chrono::Utc::now().timestamp());
                }
                Some(min)
            })
        } else {
            None
        };
        if let Some(bound) = next
            && build_github_search_plan(filter, live_search, Some(bound)).is_some()
        {
            self.star_cursor = Some(bound);
            self.next_page = 1;
            self.window_min_stars = None;
            self.has_more = true;
            return;
        }
        self.has_more = false;
    }
}

/// Appends new apps into `target`, deduplicating by `owner/repo` (case-insensitive)
/// against both `existing_seen` and `target`. Returns the newly added apps.
pub fn merge_unique_apps(
    existing_seen: &mut std::collections::HashSet<String>,
    target: &mut Vec<AppSummary>,
    incoming: Vec<AppSummary>,
) -> Vec<AppSummary> {
    let mut added = Vec::new();
    for app in incoming {
        let key = app.full_name().to_lowercase();
        if existing_seen.insert(key) {
            added.push(app.clone());
            target.push(app);
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_discovery_and_cursor_queries_within_operator_budget() {
        let f = CatalogFilter {
            platform: "linux".into(),
            ..Default::default()
        };
        let plan = build_github_search_plan(&f, false, None).unwrap();
        assert_eq!(plan.sort, "stars");
        assert!(plan.supports_star_cursor);
        assert!(plan.query.contains("topic:linux"));
        assert!(plan.query.contains("stars:>50"));

        let next_window = build_github_search_plan(&f, false, Some(420)).unwrap();
        assert!(next_window.query.contains("stars:10..420"));
        assert!(!next_window.query.contains("stars:>50"));

        // Exhausted cursor returns None
        assert!(build_github_search_plan(&f, false, Some(5)).is_none());

        // New releases section filters by repository creation date (not just recent pushes)
        let new_filter = CatalogFilter {
            nav_section: "new".into(),
            ..Default::default()
        };
        let new_plan = build_github_search_plan(&new_filter, false, None).unwrap();
        assert!(new_plan.query.contains("created:>"));
        assert!(!new_plan.query.contains("pushed:>"));
        assert!(new_plan.query.contains("stars:>20"));
        assert_eq!(new_plan.sort, "stars");
        assert!(new_plan.supports_star_cursor);

        // Installed / starred do not use search plan
        let mut inst = f.clone();
        inst.nav_section = "installed".into();
        assert!(build_github_search_plan(&inst, false, None).is_none());

        // All platform + category combinations must avoid parentheses (unsupported by GitHub REST Search)
        // and stay <= 4 boolean operators (OR / -).
        for plat in ["all", "linux", "windows", "macos", "android"] {
            for cat in [
                "all", "ai", "dev", "privacy", "network", "media", "games", "reading", "social",
                "utils",
            ] {
                let cf = CatalogFilter {
                    platform: plat.into(),
                    category: cat.into(),
                    ..Default::default()
                };
                let p = build_github_search_plan(&cf, false, None).unwrap();
                assert!(
                    !p.query.contains('(') && !p.query.contains(')'),
                    "query for {plat}/{cat} contains unsupported parentheses: {}",
                    p.query
                );
                let or_cnt = p.query.matches(" OR ").count();
                let not_cnt = p.query.matches(" -").count();
                assert!(
                    or_cnt + not_cnt <= 4,
                    "query for {plat}/{cat} exceeded operator budget: {}",
                    p.query
                );
            }
        }
    }

    #[test]
    fn merge_unique_apps_deduplicates_case_insensitively() {
        let seed = load_seed_catalog();
        assert!(!seed.is_empty());
        let first = seed[0].clone();
        let mut dup = first.clone();
        dup.owner = dup.owner.to_uppercase();

        let mut seen = std::collections::HashSet::new();
        seen.insert(first.full_name().to_lowercase());
        let mut remote = Vec::new();

        let second = seed[1].clone();
        let added = merge_unique_apps(&mut seen, &mut remote, vec![dup, second.clone(), second]);
        assert_eq!(added.len(), 1);
        assert_eq!(remote.len(), 1);
        assert_eq!(remote[0].full_name(), seed[1].full_name());
    }

    #[test]
    fn cursor_transitions_cleanly_at_1000_boundary_including_tail_and_stall() {
        let f = CatalogFilter::default();
        let mut cur = SearchWindowCursor::default();

        // Pages 1..9 advance within window (100 per page)
        for p in 1..=9 {
            assert_eq!(cur.next_page, p);
            cur.advance_search_page(
                &f,
                false,
                true,
                SEARCH_PER_PAGE,
                100,
                Some(5000 - p as u64 * 100),
                true,
            );
            assert!(cur.has_more);
            assert_eq!(cur.star_cursor, None);
        }

        // Page 10 hits 1000 cap -> switches to next window inclusively at min_stars (4000)
        assert_eq!(cur.next_page, 10);
        cur.advance_search_page(&f, false, true, SEARCH_PER_PAGE, 100, Some(4000), false);
        assert!(cur.has_more);
        assert_eq!(cur.next_page, 1);
        assert_eq!(cur.star_cursor, Some(4000));

        // Simulate a stalled full window where every repo in the 1000 window still has 4000 stars
        for p in 1..=9 {
            assert_eq!(cur.next_page, p);
            cur.advance_search_page(&f, false, true, SEARCH_PER_PAGE, 100, Some(4000), true);
        }
        cur.advance_search_page(&f, false, true, SEARCH_PER_PAGE, 100, Some(4000), false);
        let query = cur.search_plan(&f, false).unwrap().query;
        assert!(query.contains("stars:4000 created:"));
        assert_eq!(cur.created_ranges.len(), 2);
        assert_eq!(cur.created_ranges[0].1 + 1, cur.created_ranges[1].0);
        for _ in 0..2 {
            cur.advance_search_page(&f, false, true, 100, 0, None, false);
        }
        assert!(cur.has_more);
        assert_eq!(cur.next_page, 1);
        assert_eq!(cur.star_cursor, Some(3999));

        // Tail page under 1000 (e.g. only 42 results total) stops cleanly without opening new window
        let mut short_cur = SearchWindowCursor::default();
        short_cur.advance_search_page(&f, false, true, SEARCH_PER_PAGE, 42, Some(500), false);
        assert!(!short_cur.has_more);
        assert_eq!(short_cur.star_cursor, None);

        // Non-100 page size (e.g. 30/page, 34th page has 10 items at 1020 >= 1000) still transitions
        let mut tail_cap = SearchWindowCursor {
            next_page: 34,
            star_cursor: None,
            created_ranges: Vec::new(),
            window_min_stars: Some(250),
            has_more: true,
        };
        tail_cap.advance_search_page(&f, false, true, 30, 10, Some(240), false);
        assert!(tail_cap.has_more);
        assert_eq!(tail_cap.next_page, 1);
        assert_eq!(tail_cap.star_cursor, Some(240));
    }

    #[test]
    fn cursor_stops_cleanly_at_zero_and_below_min_threshold() {
        let f = CatalogFilter {
            query: "tiny-tool".into(),
            ..Default::default()
        };

        // Live search stalled at 0 stars -> must stop
        let mut cur = SearchWindowCursor {
            next_page: 10,
            star_cursor: Some(0),
            created_ranges: Vec::new(),
            window_min_stars: Some(0),
            has_more: true,
        };
        cur.advance_search_page(&f, true, true, SEARCH_PER_PAGE, 100, Some(0), false);
        assert_eq!(cur.created_ranges.len(), 2);
        for _ in 0..2 {
            cur.advance_search_page(&f, true, true, SEARCH_PER_PAGE, 1, Some(0), false);
        }
        assert!(!cur.has_more);

        // Discovery feed reaching < 10 stars -> plan returns None -> stops cleanly
        let disc = CatalogFilter::default();
        let mut dcur = SearchWindowCursor {
            next_page: 10,
            star_cursor: Some(10),
            created_ranges: Vec::new(),
            window_min_stars: Some(10),
            has_more: true,
        };
        dcur.advance_search_page(&disc, false, true, SEARCH_PER_PAGE, 100, Some(10), false);
        assert_eq!(dcur.created_ranges.len(), 2);
        for _ in 0..2 {
            dcur.advance_search_page(&disc, false, true, SEARCH_PER_PAGE, 1, Some(10), false);
        }
        assert!(!dcur.has_more);
    }

    #[test]
    fn github_live_text_search_applies_platform_and_category_within_operator_budget() {
        let linux_games = CatalogFilter {
            query: "demo".into(),
            platform: "linux".into(),
            category: "games".into(),
            ..Default::default()
        };
        let win_dev = CatalogFilter {
            query: "demo".into(),
            platform: "windows".into(),
            category: "dev".into(),
            ..Default::default()
        };
        let p_lg = build_github_search_plan(&linux_games, true, None).unwrap();
        let p_wd = build_github_search_plan(&win_dev, true, None).unwrap();
        assert_ne!(p_lg.query, p_wd.query);
        assert!(p_lg.query.contains("topic:linux"));
        assert!(p_lg.query.contains("game OR gaming"));
        assert!(p_wd.query.contains("topic:windows"));
        assert!(p_wd.query.contains("cli OR terminal"));

        // Must stay within GitHub's boolean operator cap (<= 4) even if user supplies ORs
        let heavy_user = CatalogFilter {
            query: "foo OR bar OR baz".into(),
            platform: "linux".into(),
            category: "games".into(),
            ..Default::default()
        };
        let p_heavy = build_github_search_plan(&heavy_user, true, None).unwrap();
        assert!(p_heavy.query.contains("topic:linux"));
        let bool_ops = p_heavy
            .query
            .split_whitespace()
            .filter(|t| matches!(*t, "OR" | "NOT") || t.starts_with('-'))
            .count();
        assert!(bool_ops <= 4, "too many boolean ops: {}", p_heavy.query);
    }
}
