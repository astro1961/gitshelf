use crate::terminal::executable;
use crate::{
    catalog::{CatalogFilter, SEARCH_PER_PAGE, SearchWindowCursor},
    db::StoreDb,
    github::{PagedRepos, infer_category},
    models::AppSummary,
    sources::{Details, SourceProvider},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::PathBuf,
    process::Command,
    sync::{Arc, Mutex},
    time::Instant,
};

pub const AUR: &str = "aur.archlinux.org";
const RPC: &str = "https://aur.archlinux.org/rpc/v5";
const PICKS: &[&str] = &[
    // AUR helpers & Arch essentials
    "yay",
    "paru",
    "downgrade",
    "bauh",
    "octopi",
    "pamac-aur",
    "snap-pac",
    "timeshift-autosnap",
    // Browsers
    "google-chrome",
    "brave-bin",
    "zen-browser-bin",
    "librewolf-bin",
    "floorp-bin",
    "vivaldi-ffmpeg-codecs",
    "microsoft-edge-stable-bin",
    "waterfox-bin",
    "mullvad-browser-bin",
    "ungoogled-chromium-bin",
    // Dev & Editors
    "visual-studio-code-bin",
    "vscodium-bin",
    "cursor-bin",
    "sublime-text-4",
    "android-studio",
    "postman-bin",
    "insomnia-bin",
    "bruno-bin",
    "jetbrains-toolbox",
    "github-desktop-bin",
    "gitkraken",
    "warp-terminal-bin",
    "wezterm-git",
    "beekeeper-studio-bin",
    "yaak-bin",
    // AI & Local LLMs
    "lmstudio",
    "jan-appimage",
    "gpt4all-chat",
    "anythingllm-desktop-bin",
    "cherry-studio-bin",
    // Notes, Office & Reading
    "obsidian-appimage",
    "onlyoffice-bin",
    "wps-office",
    "logseq-desktop-bin",
    "anytype-bin",
    "notion-app-electron",
    "joplin-appimage",
    "zotero-bin",
    "anki-bin",
    "foliate-git",
    // Social & Chat
    "vesktop-bin",
    "slack-desktop",
    "zoom",
    "teams-for-linux-bin",
    "whatsapp-for-linux",
    "beeper-latest-bin",
    "ferdium-bin",
    // Media & Creative
    "spotify",
    "spicetify-cli",
    "tidal-hifi-bin",
    "freetube-bin",
    "stremio",
    "davinci-resolve",
    "figma-linux-bin",
    "upscayl-bin",
    "plex-desktop",
    // Privacy, Network & Remote
    "localsend-bin",
    "rustdesk-bin",
    "mullvad-vpn-bin",
    "proton-vpn-gtk-app",
    "nordvpn-bin",
    "tailscale-systray-git",
    "1password",
    "ente-auth-bin",
    // Gaming & Utilities
    "heroic-games-launcher-bin",
    "proton-ge-custom-bin",
    "protonup-qt-bin",
    "prismlauncher-qt5-bin",
    "ventoy-bin",
    "balena-etcher",
    "google-earth-pro",
    "ulauncher",
    "albert",
    "peazip-qt-bin",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Package {
    name: String,
    version: String,
    description: Option<String>,
    package_base: String,
    maintainer: Option<String>,
    num_votes: u64,
    popularity: f64,
    last_modified: i64,
    out_of_date: Option<i64>,
    #[serde(default)]
    license: Vec<String>,
    #[serde(default)]
    depends: Vec<String>,
    #[serde(default)]
    make_depends: Vec<String>,
    #[serde(default)]
    keywords: Vec<String>,
}
#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    results: Vec<Package>,
    error: Option<String>,
}
fn valid(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"@._+-".contains(&c))
}
impl Package {
    fn category(&self) -> String {
        let desc = self.description.as_deref().unwrap_or_default();
        infer_category(&self.keywords, &format!("{} {desc}", self.name))
    }

    fn summary(&self) -> AppSummary {
        let desc = self.description.as_deref().unwrap_or_default();
        let warn = if self.out_of_date.is_some() {
            "⚠ Устарел · "
        } else if self.maintainer.is_none() {
            "Без сопровождающего · "
        } else {
            ""
        };
        AppSummary {
            owner: AUR.into(),
            repo: self.name.clone(),
            name: self.name.clone(),
            category: self.category(),
            description: format!("{warn}{desc}"),
            platforms: vec!["linux".into()],
            stars: self.num_votes,
            forks: 0,
            open_issues: 0,
            downloads: 0,
            latest_version: self.version.clone(),
            best_format: "AUR".into(),
            license: if self.license.is_empty() {
                "—".into()
            } else {
                self.license.join(", ")
            },
            pushed_at: chrono::DateTime::from_timestamp(self.last_modified, 0)
                .map(|t| t.to_rfc3339())
                .unwrap_or_default(),
            default_branch: String::new(),
            is_new: false,
            avatar_url: String::new(),
        }
    }
    fn details(&self) -> Details {
        let mut readme = format!(
            "## Пакет AUR\n\n- База пакета: `{}`\n- Сопровождающий: {}\n- Голоса: {}\n- Лицензия: {}\n",
            self.package_base,
            self.maintainer.as_deref().unwrap_or("нет"),
            self.num_votes,
            self.summary().license
        );
        for (heading, items) in [
            ("Зависимости", &self.depends),
            ("Для сборки", &self.make_depends),
        ] {
            if !items.is_empty() {
                readme.push_str(&format!("\n## {heading}\n\n`{}`\n", items.join("`, `")));
            }
        }
        Details {
            app: self.summary(),
            releases: vec![],
            readme,
            starred: false,
            partial_error: None,
        }
    }
}

struct Cache {
    time: Instant,
    packages: Arc<Vec<Package>>,
}

const MAX_RAM_CACHE_QUERIES: usize = 16;

#[derive(Default, Clone)]
pub struct Aur(Arc<Mutex<HashMap<String, Cache>>>);
impl Aur {
    async fn request(names: &[&str], query: Option<&str>) -> Result<Vec<Package>> {
        let http = crate::shared_http()?;
        let req = if let Some(q) = query {
            let mut url = url::Url::parse(&format!("{RPC}/search"))?;
            url.path_segments_mut().unwrap().push(q);
            http.get(url).query(&[("by", "name-desc")])
        } else {
            http.get(format!("{RPC}/info"))
                .query(&names.iter().map(|s| ("arg[]", s)).collect::<Vec<_>>())
        };
        let reply: Reply = req
            .header(
                "User-Agent",
                concat!("GitShelf/", env!("CARGO_PKG_VERSION")),
            )
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        if let Some(error) = reply.error {
            anyhow::bail!("AUR: {error}")
        }
        ensure!(
            reply
                .results
                .iter()
                .all(|p| valid(&p.name) && valid(&p.package_base)),
            "Некорректное имя пакета AUR"
        );
        Ok(reply.results)
    }
    async fn packages_cached(
        &self,
        db: Option<&StoreDb>,
        q: &str,
        force_refresh: bool,
    ) -> Result<Arc<Vec<Package>>> {
        let key = q.to_ascii_lowercase();
        if !force_refresh {
            let guard = self.0.lock().unwrap();
            if let Some(cache) = guard.get(&key)
                && cache.time.elapsed().as_secs() < 300
            {
                return Ok(cache.packages.clone());
            }
            // For 1-char queries, filter cached PICKS locally when available
            // instead of returning an empty screen or hitting /info with a single letter.
            if q.chars().count() == 1
                && let Some(picks) = guard.get("")
                && picks.time.elapsed().as_secs() < 300
            {
                let filtered: Vec<Package> = picks
                    .packages
                    .iter()
                    .filter(|p| {
                        p.name.to_ascii_lowercase().contains(&key)
                            || p.description
                                .as_deref()
                                .is_some_and(|d| d.to_ascii_lowercase().contains(&key))
                    })
                    .cloned()
                    .collect();
                if !filtered.is_empty() {
                    return Ok(Arc::new(filtered));
                }
            }
        }
        let db_key = format!("aur:v1:q:{key}");
        if !force_refresh
            && let Some(db) = db
            && let Ok(Some(raw)) = db.get_search_cache_async(db_key.clone(), 300).await
            && let Ok(cached_pkgs) = serde_json::from_str::<Vec<Package>>(&raw)
        {
            let packages = Arc::new(cached_pkgs);
            self.store_ram_cache(key, packages.clone());
            return Ok(packages);
        }
        let data = if q.is_empty() {
            let chunks = PICKS.chunks(50).map(|chunk| Self::request(chunk, None));
            futures_util::future::try_join_all(chunks)
                .await?
                .into_iter()
                .flatten()
                .collect()
        } else if q.chars().count() < 2 {
            Self::request(&[q], None).await?
        } else {
            Self::request(&[], Some(q)).await?
        };
        if let Some(db) = db
            && let Ok(raw) = serde_json::to_string(&data)
        {
            let _ = db.put_search_cache_async(db_key, raw).await;
        }
        let packages = Arc::new(data);
        self.store_ram_cache(key, packages.clone());
        Ok(packages)
    }

    fn store_ram_cache(&self, key: String, packages: Arc<Vec<Package>>) {
        let mut guard = self.0.lock().unwrap();
        if guard.len() >= MAX_RAM_CACHE_QUERIES
            && !guard.contains_key(&key)
            && let Some(oldest) = guard
                .iter()
                .filter(|(k, _)| !k.is_empty())
                .min_by_key(|(_, c)| c.time)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest);
        }
        guard.insert(
            key,
            Cache {
                time: Instant::now(),
                packages,
            },
        );
    }

    pub async fn search_cached(
        &self,
        db: &StoreDb,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        force_refresh: bool,
    ) -> Result<(PagedRepos, bool)> {
        let q = filter.query.trim();
        let data = self.packages_cached(Some(db), q, force_refresh).await?;
        Ok((Self::slice_page(&data, filter, cursor, q), false))
    }

    pub async fn fetch_details_cached(&self, db: &StoreDb, app: &AppSummary) -> Result<Details> {
        let db_key = format!("aur:v1:info:{}", app.repo);
        if let Ok(Some(raw)) = db.get_search_cache_async(db_key.clone(), 600).await
            && let Ok(pkg) = serde_json::from_str::<Package>(&raw)
            && pkg.name == app.repo
        {
            return Ok(pkg.details());
        }
        let data = Self::request(&[&app.repo], None).await?;
        let pkg = data
            .into_iter()
            .find(|p| p.name == app.repo)
            .context("Пакет больше не найден в AUR")?;
        if let Ok(raw) = serde_json::to_string(&pkg) {
            let _ = db.put_search_cache_async(db_key, raw).await;
        }
        Ok(pkg.details())
    }

    fn slice_page(
        data: &[Package],
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        q: &str,
    ) -> PagedRepos {
        let mut rows: Vec<_> = data
            .iter()
            .filter(|p| filter.category == "all" || p.category() == filter.category)
            .collect();
        rows.sort_by(|a, b| {
            b.name
                .eq_ignore_ascii_case(q)
                .cmp(&a.name.eq_ignore_ascii_case(q))
                .then_with(|| match filter.sort_by.as_str() {
                    "stars" => b.num_votes.cmp(&a.num_votes),
                    "updated" => b.last_modified.cmp(&a.last_modified),
                    _ => b.popularity.total_cmp(&a.popularity),
                })
                .then_with(|| a.name.cmp(&b.name))
        });
        let start = cursor.next_page.saturating_sub(1) as usize * SEARCH_PER_PAGE as usize;
        let items: Vec<_> = rows
            .iter()
            .skip(start)
            .take(SEARCH_PER_PAGE as usize)
            .map(|p| p.summary())
            .collect();
        PagedRepos {
            raw_count: items.len(),
            total_count: Some(rows.len() as u64),
            has_next_page: start + items.len() < rows.len(),
            items,
            min_stars: None,
        }
    }
}
impl SourceProvider for Aur {
    async fn search(
        &self,
        filter: &CatalogFilter,
        cursor: &SearchWindowCursor,
        _: bool,
    ) -> Result<(PagedRepos, bool)> {
        let q = filter.query.trim();
        let data = self.packages_cached(None, q, false).await?;
        Ok((Self::slice_page(&data, filter, cursor, q), false))
    }
    async fn fetch_details(&self, app: &AppSummary) -> Result<Details> {
        let data = Self::request(&[&app.repo], None).await?;
        Ok(data
            .iter()
            .find(|p| p.name == app.repo)
            .context("Пакет больше не найден в AUR")?
            .details())
    }
}

pub async fn latest_version(name: &str) -> Result<String> {
    let data = Aur::request(&[name], None).await?;
    data.into_iter()
        .find(|p| p.name == name)
        .map(|p| p.version)
        .context("Пакет AUR не найден")
}

/// Fetches latest versions for multiple AUR packages in parallel 50-name RPC batches.
pub async fn latest_versions(names: &[&str]) -> Result<HashMap<String, String>> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let chunks = names.chunks(50).map(|chunk| Aur::request(chunk, None));
    let batches = futures_util::future::try_join_all(chunks).await?;
    let mut map = HashMap::with_capacity(names.len());
    for pkg in batches.into_iter().flatten() {
        map.insert(pkg.name, pkg.version);
    }
    Ok(map)
}

fn helper() -> Option<&'static str> {
    ["paru", "yay"]
        .into_iter()
        .find(|name| executable(name).is_some())
}
pub struct Status {
    pub versions: String,
    pub action: String,
    pub enabled: bool,
}
pub async fn status(app: &AppSummary) -> Status {
    let mut versions = format!("AUR  {}", app.latest_version);
    let mut action = "УСТАНОВИТЬ";
    let mut enabled = true;
    if let Some(pacman) = executable("pacman") {
        match tokio::process::Command::new(pacman)
            .args(["-Q", "--", &app.repo])
            .output()
            .await
        {
            Ok(out) if out.status.success() => {
                let local = String::from_utf8_lossy(&out.stdout)
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("—")
                    .to_owned();
                versions.push_str(&format!("    ·    Установлено  {local}"));
                let cmp = tokio::process::Command::new("vercmp")
                    .args([&local, &app.latest_version])
                    .output()
                    .await
                    .ok()
                    .filter(|o| o.status.success())
                    .and_then(|o| {
                        String::from_utf8_lossy(&o.stdout)
                            .trim()
                            .parse::<i32>()
                            .ok()
                    });
                action = "ОБНОВИТЬ";
                if cmp.is_some_and(|n| n >= 0) || local == app.latest_version {
                    enabled = false;
                    action = "УСТАНОВЛЕНО";
                }
            }
            Ok(out) if out.status.code() == Some(1) => versions.push_str("    ·    Не установлен"),
            _ => versions.push_str("    ·    Локальная версия неизвестна"),
        }
    } else {
        enabled = false;
        action = "НЕТ PACMAN";
    }
    let label = if enabled {
        if let Some(name) = helper() {
            format!("{action} · {name}")
        } else {
            enabled = false;
            "НУЖЕН PARU ИЛИ YAY".into()
        }
    } else {
        action.into()
    };
    Status {
        versions,
        action: label,
        enabled,
    }
}

fn install_command(name: &str, terminal: PathBuf, helper: PathBuf) -> Result<Command> {
    ensure!(valid(name), "Недопустимое имя пакета AUR");
    let mut cmd = crate::terminal::command(terminal, true)?;
    cmd.arg(helper).args(["-S", "--aur", "--needed", name]);
    Ok(cmd)
}
pub fn handoff(name: &str) -> Result<()> {
    let helper = helper()
        .and_then(executable)
        .context("Установите paru или yay")?;
    let terminal = crate::terminal::find()?;
    let mut child = install_command(name, terminal, helper)?
        .spawn()
        .context("Не удалось открыть терминал")?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn package(name: &str, votes: u64) -> Package {
        serde_json::from_value(json!({
            "Name":name, "PackageBase":name, "Version":"1:2.3-1",
            "NumVotes":votes, "Popularity":votes as f64, "LastModified":1720000000,
            "License":["MIT"], "OutOfDate":1720000010, "Depends":["libfoo>=1"], "MakeDepends":["cargo"]
        })).unwrap()
    }
    #[test]
    fn details_are_package_specific() {
        let details = package("pkg++", 42).details();
        assert_eq!(details.app.full_name(), "aur.archlinux.org/pkg++");
        assert!(details.app.effective_avatar_url().is_empty());
        assert!(details.app.description.contains("Устарел"));
        assert_eq!(details.app.latest_version, "1:2.3-1");
        assert!(details.readme.contains("libfoo>=1") && details.readme.contains("cargo"));
        assert!(details.releases.is_empty());
    }
    #[tokio::test]
    async fn exact_match_precedes_popularity_and_pages_do_not_overlap() {
        let aur = Aur::default();
        let mut rows: Vec<_> = (1..=100)
            .map(|n| package(&format!("demo-{n}"), n))
            .collect();
        rows.push(package("demo", 0));
        aur.0.lock().unwrap().insert(
            "demo".into(),
            Cache {
                packages: Arc::new(rows),
                time: Instant::now(),
            },
        );
        let filter = CatalogFilter {
            query: "demo".into(),
            ..Default::default()
        };
        let mut cursor = SearchWindowCursor::default();
        let (first, stars) = aur.search(&filter, &cursor, true).await.unwrap();
        assert!(!stars && first.has_next_page);
        assert_eq!(first.items[0].name, "demo");
        assert_eq!(first.items[1].name, "demo-100");
        cursor.next_page = 2;
        let (last, _) = aur.search(&filter, &cursor, true).await.unwrap();
        assert!(!last.has_next_page);
        assert_eq!(last.items.len(), 1);
        assert_eq!(last.items[0].name, "demo-1");
    }
    #[test]
    fn interactive_command_uses_only_separate_arguments() {
        for name in [
            "",
            "-S",
            "--noconfirm",
            "../demo",
            "pkg;exit",
            "pkg name",
            "$(foo)",
            "pkg\n",
        ] {
            assert!(install_command(name, "kitty".into(), "yay".into()).is_err());
        }
        for helper in ["paru", "yay"] {
            let cmd =
                install_command("app++-bin", "xdg-terminal-exec".into(), helper.into()).unwrap();
            assert_eq!(
                cmd.get_args().collect::<Vec<_>>(),
                [
                    "--hold",
                    "--",
                    helper,
                    "-S",
                    "--aur",
                    "--needed",
                    "app++-bin"
                ]
            );
        }
    }
    #[tokio::test]
    #[ignore = "requires live AUR RPC"]
    async fn live_aur() {
        let aur = Aur::default();
        let mut filter = CatalogFilter::default();
        let cursor = SearchWindowCursor::default();
        let (picks, _) = aur.search(&filter, &cursor, false).await.unwrap();
        assert!(picks.items.iter().any(|a| a.name == "yay"));
        filter.query = "yay".into();
        let (page, _) = aur.search(&filter, &cursor, true).await.unwrap();
        assert_eq!(page.items[0].name, "yay");
        let details = aur.fetch_details(&page.items[0]).await.unwrap();
        assert!(details.readme.contains("pacman"));
        let status = status(&details.app).await;
        assert!(status.versions.contains(&details.app.latest_version));
        println!("{}", status.versions);
    }
}
