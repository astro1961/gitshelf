mod touchpad;
use gitshelf::aur::{self, AUR, Aur};
use gitshelf::forge::Forge;
use gitshelf::gitlab::GitLab;
use gitshelf::sources::{FLATHUB, Flathub, SourceProvider};
use anyhow::Result;
use gitshelf::asset_ranker::{HostEnv, detect_supported_platforms, select_release_assets};
use gitshelf::catalog::{
    CatalogFilter, SEARCH_PER_PAGE, SearchWindowCursor, build_github_search_plan, filter_catalog,
    load_seed_catalog, merge_unique_apps, sort_catalog,
};
use gitshelf::config::{AppConfig, TranslateProviderKind};
use gitshelf::db::{NewsBatch, StoreDb};
use gitshelf::github::GitHubClient;
use gitshelf::image_cache::{DecodedRgba, ImageCache};
use gitshelf::installer::{
    AppInstaller, InstallOutcome, InstallPaths, is_direct_managed_install,
};
use gitshelf::models::{
    AppSummary, AssetKind, InstalledApp, RankedAsset, ReadmeBlock, ReadmeBlockKind, ReadmeDocument,
    ReleaseInfo, format_bytes, format_compact_count, format_relative_date,
};
use gitshelf::readme_parser::{RepoContext, parse_readme};
use gitshelf::theme::{OmarchyTheme, spawn_theme_watcher};
use gitshelf::translate::TranslateEngine;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

slint::include_modules!();

const SHORT_FEED_PREFETCH_THRESHOLD: usize = 15;
const MAX_MEM_ICONS: usize = 320;
const INITIAL_README_BLOCKS_LIMIT: usize = 100;

struct IconMemCache {
    map: HashMap<String, DecodedRgba>,
    order: VecDeque<String>,
}

impl IconMemCache {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, key: String, val: DecodedRgba) {
        if !self.map.contains_key(&key) {
            while self.map.len() >= MAX_MEM_ICONS {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                } else {
                    break;
                }
            }
            self.order.push_back(key.clone());
        }
        self.map.insert(key, val);
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

#[derive(Clone)]
struct IconLoader {
    cache: ImageCache,
    mem: Arc<Mutex<IconMemCache>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    /// Maps lowercase `owner/repo` -> current row index in `catalog_items` for O(1) icon patching.
    row_index: Arc<Mutex<HashMap<String, usize>>>,
    sem: Arc<tokio::sync::Semaphore>,
}

impl IconLoader {
    fn new(cache: ImageCache) -> Self {
        Self {
            cache,
            mem: Arc::new(Mutex::new(IconMemCache::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            row_index: Arc::new(Mutex::new(HashMap::new())),
            sem: Arc::new(tokio::sync::Semaphore::new(8)),
        }
    }

    fn get_image(&self, full_name: &str) -> Option<slint::Image> {
        let key = full_name.to_lowercase();
        self.mem
            .lock()
            .unwrap()
            .map
            .get(&key)
            .map(|rgba| rgba.to_slint_image())
    }

    fn clear_memory(&self) {
        self.mem.lock().unwrap().clear();
    }

    fn set_catalog_index(&self, items: &[UiAppItem]) {
        let mut idx = self.row_index.lock().unwrap();
        idx.clear();
        idx.reserve(items.len());
        for (i, item) in items.iter().enumerate() {
            idx.insert(item.full_name.to_string().to_lowercase(), i);
        }
    }

    fn append_catalog_index(&self, start_idx: usize, items: &[UiAppItem]) {
        let mut idx = self.row_index.lock().unwrap();
        idx.reserve(items.len());
        for (offset, item) in items.iter().enumerate() {
            idx.insert(item.full_name.to_string().to_lowercase(), start_idx + offset);
        }
    }

    fn prefetch(
        &self,
        rt: &Runtime,
        win_weak: slint::Weak<MainWindow>,
        targets: Vec<(String, String)>,
    ) {
        if targets.is_empty() {
            return;
        }
        let mut to_fetch = Vec::new();
        {
            let mem = self.mem.lock().unwrap();
            let mut inflight = self.in_flight.lock().unwrap();
            for (full_lower, url) in targets {
                if url.is_empty()
                    || mem.map.contains_key(&full_lower)
                    || inflight.contains(&full_lower)
                {
                    continue;
                }
                inflight.insert(full_lower.clone());
                to_fetch.push((full_lower, url));
            }
        }
        if to_fetch.is_empty() {
            return;
        }

        let cache = self.cache.clone();
        let mem = self.mem.clone();
        let inflight = self.in_flight.clone();
        let row_index = self.row_index.clone();
        let sem = self.sem.clone();

        rt.spawn(async move {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(String, DecodedRgba)>();

            // Flush decoded icons to UI in small batches so we never spam the event loop
            let w_flush = win_weak.clone();
            let row_idx_flush = row_index.clone();
            let flusher = tokio::spawn(async move {
                let mut batch: Vec<(String, DecodedRgba)> = Vec::new();
                loop {
                    let wait_ms = if batch.is_empty() { 60_000 } else { 60 };
                    match tokio::time::timeout(
                        std::time::Duration::from_millis(wait_ms),
                        rx.recv(),
                    )
                    .await
                    {
                        Ok(Some(item)) => {
                            batch.push(item);
                            if batch.len() >= 6 {
                                let send_batch = std::mem::take(&mut batch);
                                let w = w_flush.clone();
                                let ridx = row_idx_flush.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = w.upgrade() {
                                        apply_icons_batch_ui(&win, &send_batch, &ridx);
                                    }
                                });
                            }
                        }
                        Ok(None) => {
                            if !batch.is_empty() {
                                let send_batch = std::mem::take(&mut batch);
                                let w = w_flush.clone();
                                let ridx = row_idx_flush.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = w.upgrade() {
                                        apply_icons_batch_ui(&win, &send_batch, &ridx);
                                    }
                                });
                            }
                            break;
                        }
                        Err(_) => {
                            if !batch.is_empty() {
                                let send_batch = std::mem::take(&mut batch);
                                let w = w_flush.clone();
                                let ridx = row_idx_flush.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = w.upgrade() {
                                        apply_icons_batch_ui(&win, &send_batch, &ridx);
                                    }
                                });
                            }
                        }
                    }
                }
            });

            let mut handles = Vec::with_capacity(to_fetch.len());
            for (key, url) in to_fetch {
                let cache_c = cache.clone();
                let mem_c = mem.clone();
                let inflight_c = inflight.clone();
                let sem_c = sem.clone();
                let tx_c = tx.clone();
                handles.push(tokio::spawn(async move {
                    let _permit = sem_c.acquire().await;
                    if let Ok(decoded) = cache_c.fetch_rgba(&url, 96).await {
                        mem_c.lock().unwrap().insert(key.clone(), decoded.clone());
                        let _ = tx_c.send((key.clone(), decoded));
                    }
                    inflight_c.lock().unwrap().remove(&key);
                }));
            }
            drop(tx);
            for h in handles {
                let _ = h.await;
            }
            let _ = flusher.await;
        });
    }
}

fn apply_icons_batch_ui(
    win: &MainWindow,
    batch: &[(String, DecodedRgba)],
    row_index: &Arc<Mutex<HashMap<String, usize>>>,
) {
    if batch.is_empty() {
        return;
    }
    let idx_snapshot: Vec<(String, Option<usize>, slint::Image)> = {
        let index = row_index.lock().unwrap();
        batch
            .iter()
            .map(|(k, rgba)| (k.clone(), index.get(k).copied(), rgba.to_slint_image()))
            .collect()
    };

    let model = win.get_catalog_items();
    let gmodel = win.get_catalog_grid_rows();
    let vec_items = model.as_any().downcast_ref::<VecModel<UiAppItem>>();
    let vec_rows = gmodel.as_any().downcast_ref::<VecModel<UiAppGridRow>>();

    // Track modified grid rows to update each touched row at most once
    let mut dirty_grid_rows: HashMap<usize, UiAppGridRow> = HashMap::new();

    for (key, maybe_idx, img) in &idx_snapshot {
        if let Some(idx) = *maybe_idx {
            if let Some(vi) = vec_items
                && let Some(mut row) = vi.row_data(idx)
                && !row.has_icon
                && row.full_name.as_str().eq_ignore_ascii_case(key)
            {
                row.icon = img.clone();
                row.has_icon = true;
                vi.set_row_data(idx, row);
            }
            if let Some(vr) = vec_rows {
                let grid_row_idx = idx / 3;
                let slot = idx % 3;
                let entry = dirty_grid_rows
                    .entry(grid_row_idx)
                    .or_insert_with(|| vr.row_data(grid_row_idx).unwrap_or_default());
                match slot {
                    0 if !entry.item0.has_icon
                        && entry.item0.full_name.as_str().eq_ignore_ascii_case(key) =>
                    {
                        entry.item0.icon = img.clone();
                        entry.item0.has_icon = true;
                    }
                    1 if entry.has1
                        && !entry.item1.has_icon
                        && entry.item1.full_name.as_str().eq_ignore_ascii_case(key) =>
                    {
                        entry.item1.icon = img.clone();
                        entry.item1.has_icon = true;
                    }
                    2 if entry.has2
                        && !entry.item2.has_icon
                        && entry.item2.full_name.as_str().eq_ignore_ascii_case(key) =>
                    {
                        entry.item2.icon = img.clone();
                        entry.item2.has_icon = true;
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some(vr) = vec_rows {
        for (grid_row_idx, row_data) in dirty_grid_rows {
            if grid_row_idx < vr.row_count() {
                vr.set_row_data(grid_row_idx, row_data);
            }
        }
    }

    if win.get_detail_open() && !win.get_detail_has_icon() {
        let sel = win.get_selected_full_name().to_string().to_lowercase();
        if let Some((_, _, img)) = idx_snapshot.iter().find(|(k, _, _)| k == &sel) {
            win.set_detail_icon(img.clone());
            win.set_detail_has_icon(true);
        }
    }
}

const MAX_INLINE_IMAGES_PER_VIEW: usize = 16;
const MAX_MEM_README_IMAGES: usize = 120;

/// Async cached inline README image loader (disk via ImageCache + bounded in-memory RGBA cache).
#[derive(Clone)]
struct ReadmeImageLoader {
    cache: ImageCache,
    handle: tokio::runtime::Handle,
    /// url -> Some(decoded) on success, None on failure
    mem: Arc<Mutex<HashMap<String, Option<DecodedRgba>>>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    sem: Arc<tokio::sync::Semaphore>,
}

impl ReadmeImageLoader {
    fn new(cache: ImageCache, handle: tokio::runtime::Handle) -> Self {
        Self {
            cache,
            handle,
            mem: Arc::new(Mutex::new(HashMap::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            sem: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }

    fn get_cached(&self, url: &str) -> Option<Option<DecodedRgba>> {
        self.mem.lock().unwrap().get(url).cloned()
    }

    fn clear_memory(&self) {
        self.mem.lock().unwrap().clear();
    }

    fn prefetch_urls(&self, weak: slint::Weak<MainWindow>, urls: Vec<String>) {
        let mut to_fetch = Vec::new();
        {
            let mem = self.mem.lock().unwrap();
            let mut inflight = self.in_flight.lock().unwrap();
            for url in urls {
                if url.is_empty() || mem.contains_key(&url) || inflight.contains(&url) {
                    continue;
                }
                inflight.insert(url.clone());
                to_fetch.push(url);
            }
        }
        if to_fetch.is_empty() {
            return;
        }

        let cache = self.cache.clone();
        let mem = self.mem.clone();
        let inflight = self.in_flight.clone();
        let sem = self.sem.clone();

        for url in to_fetch {
            let cache_c = cache.clone();
            let mem_c = mem.clone();
            let inflight_c = inflight.clone();
            let sem_c = sem.clone();
            let weak_c = weak.clone();
            self.handle.spawn(async move {
                let _permit = sem_c.acquire().await;
                let fetched = cache_c.fetch_rgba(&url, 1280).await.ok();
                {
                    let mut m = mem_c.lock().unwrap();
                    if m.len() >= MAX_MEM_README_IMAGES {
                        m.clear();
                    }
                    m.insert(url.clone(), fetched.clone());
                }
                inflight_c.lock().unwrap().remove(&url);

                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = weak_c.upgrade() {
                        apply_readme_image_ui(&win, &url, fetched.as_ref());
                    }
                });
            });
        }
    }
}

fn compute_inline_image_height(width: u32, height: u32) -> i32 {
    if width == 0 || height == 0 {
        return 220;
    }
    const TARGET_WIDTH: f32 = 740.0;
    let w = width as f32;
    let h = height as f32;
    let scaled_h = if w > TARGET_WIDTH {
        h * (TARGET_WIDTH / w)
    } else {
        h
    };
    scaled_h.round().clamp(64.0, 380.0) as i32
}

fn apply_readme_image_ui(win: &MainWindow, url: &str, decoded: Option<&DecodedRgba>) {
    let model = win.get_detail_readme_blocks();
    let Some(vec_model) = model.as_any().downcast_ref::<VecModel<UiReadmeBlock>>() else {
        return;
    };
    let slint_img = decoded.map(|d| d.to_slint_image());
    let img_height = decoded
        .map(|d| compute_inline_image_height(d.width, d.height))
        .unwrap_or(0);
    let img_state = if decoded.is_some() { 1 } else { 2 };

    for idx in 0..vec_model.row_count() {
        if let Some(mut row) = vec_model.row_data(idx) {
            if row.kind == "image" && row.url.as_str() == url {
                if let Some(ref img) = slint_img {
                    row.img = img.clone();
                }
                row.img_state = img_state;
                row.img_height = img_height;
                vec_model.set_row_data(idx, row);
            }
        }
    }
}

struct FeedState {
    generation: u64,
    cursor: SearchWindowCursor,
    live_search: bool,
    loading_more: bool,
    load_error: Option<String>,
    notice: String,
    remote_apps: Vec<AppSummary>,
    seen_keys: HashSet<String>,
    scroll_reset_seq: i32,
}

impl Default for FeedState {
    fn default() -> Self {
        Self {
            generation: 0,
            cursor: SearchWindowCursor::default(),
            live_search: false,
            loading_more: false,
            load_error: None,
            notice: String::new(),
            remote_apps: Vec::new(),
            seen_keys: HashSet::new(),
            scroll_reset_seq: 0,
        }
    }
}

#[derive(Clone)]
struct ActiveInstall {
    op_id: u64,
    full_name: String,
    progress: f32,
    stage: String,
    cancel: CancellationToken,
}

struct AppState {
    config: AppConfig,
    host: HostEnv,
    seed_apps: Vec<AppSummary>,
    unread_new: i32,
    feed: FeedState,
    starred_apps: Vec<AppSummary>,
    installed_map: HashMap<String, InstalledApp>,
    filter: CatalogFilter,

    // Currently opened app detail state
    detail_generation: u64,
    current_app: Option<AppSummary>,
    releases: Vec<ReleaseInfo>,
    channel: String, // stable | prerelease | all
    filtered_releases: Vec<ReleaseInfo>,
    selected_release_idx: usize,
    ranked_assets: Vec<RankedAsset>,
    selected_asset_idx: usize,
    show_all_platforms: bool,

    readme_doc: ReadmeDocument,
    changelog_blocks: Vec<ReadmeBlock>,
    readme_tab: String, // overview | changelog | full
    readme_expanded_all: bool,
    translated: bool,
    translated_blocks: Option<Vec<ReadmeBlock>>,
    active_install: Option<ActiveInstall>,
    next_install_op_id: u64,
    device_verification_uri: String,
    is_light_theme: bool,
}

impl AppState {
    fn new(config: AppConfig, installed: Vec<InstalledApp>, is_light_theme: bool) -> Self {
        let seed_apps = load_seed_catalog();
        let installed_map = installed
            .into_iter()
            .map(|a| (a.full_name.to_lowercase(), a))
            .collect();
        let mut s = Self {
            config,
            host: HostEnv::detect(),
            seed_apps,
            unread_new: 0,
            feed: FeedState::default(),
            starred_apps: Vec::new(),
            installed_map,
            filter: CatalogFilter::default(),
            detail_generation: 0,
            current_app: None,
            releases: Vec::new(),
            channel: "stable".into(),
            filtered_releases: Vec::new(),
            selected_release_idx: 0,
            ranked_assets: Vec::new(),
            selected_asset_idx: 0,
            show_all_platforms: false,
            readme_doc: ReadmeDocument::default(),
            changelog_blocks: Vec::new(),
            readme_tab: "overview".into(),
            readme_expanded_all: false,
            translated: false,
            translated_blocks: None,
            active_install: None,
            next_install_op_id: 1,
            device_verification_uri: String::new(),
            is_light_theme,
        };
        s.reset_feed(false);
        s
    }

    fn active_install_for(&self, full_name: &str) -> Option<&ActiveInstall> {
        self.active_install
            .as_ref()
            .filter(|ai| ai.full_name.eq_ignore_ascii_case(full_name))
    }

    fn start_install(&mut self, full_name: String) -> Option<(u64, CancellationToken)> {
        if self.active_install.is_some() {
            return None;
        }
        let op_id = self.next_install_op_id;
        self.next_install_op_id = self.next_install_op_id.wrapping_add(1);
        let cancel = CancellationToken::new();
        self.active_install = Some(ActiveInstall {
            op_id,
            full_name,
            progress: 0.0,
            stage: "ПОДГОТОВКА…".into(),
            cancel: cancel.clone(),
        });
        Some((op_id, cancel))
    }

    fn update_install_progress(&mut self, op_id: u64, progress: f32, stage: &str) -> bool {
        if let Some(ref mut ai) = self.active_install
            && ai.op_id == op_id
        {
            ai.progress = progress;
            ai.stage = stage.to_string();
            return self
                .current_app
                .as_ref()
                .map(|a| a.full_name().eq_ignore_ascii_case(&ai.full_name))
                .unwrap_or(false);
        }
        false
    }

    fn finish_install(&mut self, op_id: u64) {
        if self
            .active_install
            .as_ref()
            .map(|ai| ai.op_id == op_id)
            .unwrap_or(false)
        {
            self.active_install = None;
        }
    }

    fn reset_feed(&mut self, live_search: bool) {
        self.feed.generation = self.feed.generation.wrapping_add(1);
        self.feed.live_search = live_search;
        self.feed.loading_more = false;
        self.feed.load_error = None;
        self.feed.notice.clear();
        self.feed.remote_apps.clear();
        self.feed.seen_keys.clear();
        self.feed.scroll_reset_seq = self.feed.scroll_reset_seq.wrapping_add(1);

        match self.filter.nav_section.as_str() {
            "forge" | "gitlab" => self.feed.cursor.reset(true),
            "aur" | "flathub" => self.feed.cursor.reset(matches!(self.filter.platform.as_str(), "all" | "linux")),
            "installed" | "settings" => {
                self.feed.cursor.reset(false);
            }
            "starred" => {
                for a in &self.starred_apps {
                    self.feed.seen_keys.insert(a.full_name().to_lowercase());
                }
                self.feed.cursor.reset(true);
            }
            _ => {
                if !live_search {
                    for a in filter_catalog(&self.seed_apps, &self.filter) {
                        self.feed.seen_keys.insert(a.full_name().to_lowercase());
                    }
                }
                let has_more =
                    build_github_search_plan(&self.filter, live_search, None).is_some();
                self.feed.cursor.reset(has_more);
            }
        }
    }

    fn sync_news(&mut self, db: &StoreDb, viewing: bool) -> Result<()> {
        let pending = db.unread_news(viewing)?;
        if !viewing {
            self.unread_new = pending.len() as i32;
            return Ok(());
        }
        self.unread_new = 0;
        // Newly discovered repositories may no longer be on page one.
        // Show them even offline, without duplicating seed or fetched cards.
        if !self.feed.live_search && self.filter.query.is_empty() {
            let candidates = filter_catalog(&pending, &self.filter);
            let mut added = Vec::new();
            merge_unique_apps(&mut self.feed.seen_keys, &mut added, candidates);
            self.feed.remote_apps.splice(..0, added);
        }
        Ok(())
    }

    fn reset_starred_feed(&mut self) {
        self.starred_apps.clear();
        self.reset_feed(false);
    }

    fn visible_apps(&self) -> Vec<AppSummary> {
        let mut apps = match self.filter.nav_section.as_str() {
            "aur" | "flathub" => return self.feed.remote_apps.clone(),
            "forge" | "gitlab" => self.feed.remote_apps.clone(),
            "starred" => filter_catalog(&self.starred_apps, &self.filter),
            "installed" => {
                let mut list: Vec<AppSummary> = self
                    .installed_map
                    .values()
                    .map(|inst| {
                        if let Some(seed) = self
                            .seed_apps
                            .iter()
                            .find(|s| s.full_name().eq_ignore_ascii_case(&inst.full_name))
                        {
                            seed.clone()
                        } else {
                            let (owner, repo) = inst
                                .full_name
                                .rsplit_once('/')
                                .unwrap_or(("local", &inst.name));
                            AppSummary {
                                owner: owner.into(),
                                repo: repo.into(),
                                name: inst.name.clone(),
                                description: format!("Установлено: {}", inst.exec_path),
                                category: "utils".into(),
                                platforms: vec!["linux".into()],
                                stars: 0,
                                forks: 0,
                                open_issues: 0,
                                downloads: 0,
                                latest_version: inst.version.clone(),
                                best_format: inst.install_kind.clone(),
                                license: "OSS".into(),
                                pushed_at: inst.installed_at.clone(),
                                default_branch: "main".into(),
                                is_new: false,
                                avatar_url: String::new(),
                            }
                        }
                    })
                    .collect();
                list.sort_by_key(|a| a.name.to_lowercase());
                list
            }
            _ => {
                if self.feed.live_search {
                    self.feed.remote_apps.clone()
                } else {
                    let mut list = filter_catalog(&self.seed_apps, &self.filter);
                    list.extend(self.feed.remote_apps.iter().cloned());
                    list
                }
            }
        };
        sort_catalog(&mut apps, &self.filter.sort_by);
        apps
    }

    fn active_raw_blocks(&self) -> &[ReadmeBlock] {
        match self.readme_tab.as_str() {
            "changelog" => &self.changelog_blocks,
            "full" => &self.readme_doc.full_blocks,
            _ => &self.readme_doc.overview_blocks,
        }
    }

    fn find_app(&self, full_name: &str) -> Option<AppSummary> {
        if let Some(a) = self
            .feed
            .remote_apps
            .iter()
            .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
        {
            return Some(a.clone());
        }
        if let Some(a) = self
            .starred_apps
            .iter()
            .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
        {
            return Some(a.clone());
        }
        if self.filter.nav_section == "installed" {
            return self.visible_apps().into_iter().find(|a| a.full_name().eq_ignore_ascii_case(full_name));
        }
        self.seed_apps
            .iter()
            .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
            .cloned()
    }
}

fn apply_theme_to_window(win: &MainWindow, theme: &OmarchyTheme) {
    let p = win.global::<Palette>();
    p.set_theme_name(theme.name.clone().into());
    p.set_is_light(theme.is_light);
    p.set_bg(theme.background.to_slint_color());
    p.set_dark_bg(theme.dark_background.to_slint_color());
    p.set_darker_bg(theme.darker_background.to_slint_color());
    p.set_lighter_bg(theme.lighter_background.to_slint_color());
    p.set_selection(theme.selection.to_slint_color());
    p.set_muted(theme.muted.to_slint_color());
    p.set_fg(theme.foreground.to_slint_color());
    p.set_dark_fg(theme.dark_foreground.to_slint_color());
    p.set_bright_fg(theme.bright_foreground.to_slint_color());
    p.set_accent(theme.accent.to_slint_color());
    p.set_accent_fg(theme.accent_foreground.to_slint_color());
    p.set_green(theme.green.to_slint_color());
    p.set_yellow(theme.yellow.to_slint_color());
    p.set_cyan(theme.cyan.to_slint_color());
    p.set_magenta(theme.magenta.to_slint_color());
    p.set_red(theme.red.to_slint_color());
}

fn to_ui_app_item(
    app: &AppSummary,
    idx: usize,
    installed: Option<&InstalledApp>,
    icon: Option<slint::Image>,
) -> UiAppItem {
    let has_icon = icon.is_some();
    UiAppItem {
        full_name: app.full_name().into(),
        owner: app.owner.clone().into(),
        name: app.name.clone().into(),
        initials: app.initials().into(),
        description: app.description.clone().into(),
        category: app.category.clone().into(),
        stars_text: format_compact_count(app.stars).into(),
        downloads_text: if app.downloads > 0 {
            format_compact_count(app.downloads).into()
        } else {
            "—".into()
        },
        version: if app.latest_version.is_empty() {
            "latest".into()
        } else {
            app.latest_version.clone().into()
        },
        format_tag: app.best_format.clone().into(),
        installed: installed.is_some(),
        has_update: installed.map(|i| i.has_update()).unwrap_or(false),
        accent_index: (idx % 6) as i32,
        icon: icon.unwrap_or_default(),
        has_icon,
    }
}

fn to_ui_readme_blocks(
    blocks: &[ReadmeBlock],
    is_light: bool,
    loader: Option<&ReadmeImageLoader>,
) -> (ModelRc<UiReadmeBlock>, Vec<String>) {
    let mut items = Vec::with_capacity(blocks.len());
    let mut urls_to_fetch = Vec::new();
    let mut seen_urls = HashSet::new();
    let mut img_count = 0usize;

    for b in blocks {
        if b.kind == ReadmeBlockKind::Image {
            let resolved_url = if is_light { &b.url } else { &b.dark_url };
            // Skip theme-only images targeting the opposite theme (#gh-dark-mode-only / #gh-light-mode-only)
            if resolved_url.is_empty() {
                continue;
            }
            let (img, img_state, img_height) =
                if let Some(cached) = loader.and_then(|l| l.get_cached(resolved_url)) {
                    match cached {
                        Some(decoded) => (
                            decoded.to_slint_image(),
                            1,
                            compute_inline_image_height(decoded.width, decoded.height),
                        ),
                        None => (slint::Image::default(), 2, 0),
                    }
                } else if img_count < MAX_INLINE_IMAGES_PER_VIEW {
                    if seen_urls.insert(resolved_url.clone()) {
                        urls_to_fetch.push(resolved_url.clone());
                    }
                    (slint::Image::default(), 0, 84)
                } else {
                    (slint::Image::default(), 2, 0)
                };
            img_count += 1;

            items.push(UiReadmeBlock {
                kind: "image".into(),
                level: b.level,
                text: b.text.clone().into(),
                secondary: b.secondary.clone().into(),
                url: resolved_url.clone().into(),
                checked: b.checked,
                expanded: false,
                img,
                img_state,
                img_height,
            });
            continue;
        }

        let kind = match b.kind {
            ReadmeBlockKind::Heading => "heading",
            ReadmeBlockKind::Paragraph => "paragraph",
            ReadmeBlockKind::CodeBlock => "code",
            ReadmeBlockKind::Callout => "callout",
            ReadmeBlockKind::Blockquote => "quote",
            ReadmeBlockKind::ListItem => "list",
            ReadmeBlockKind::TableRow => "table",
            ReadmeBlockKind::Details => "details",
            ReadmeBlockKind::Image => "image",
            ReadmeBlockKind::BadgeStrip => "badge",
            ReadmeBlockKind::HorizontalRule => "hr",
        };
        items.push(UiReadmeBlock {
            kind: kind.into(),
            level: b.level,
            text: b.text.clone().into(),
            secondary: b.secondary.clone().into(),
            url: b.url.clone().into(),
            checked: b.checked,
            expanded: false,
            img: slint::Image::default(),
            img_state: 0,
            img_height: 0,
        });
    }

    (ModelRc::from(Rc::new(VecModel::from(items))), urls_to_fetch)
}

fn apply_readme_blocks_ui(
    win: &MainWindow,
    blocks: &[ReadmeBlock],
    is_light: bool,
    expanded_all: bool,
    loader: &ReadmeImageLoader,
) {
    let (visible_slice, hidden_count) =
        if !expanded_all && blocks.len() > INITIAL_README_BLOCKS_LIMIT {
            (
                &blocks[..INITIAL_README_BLOCKS_LIMIT],
                (blocks.len() - INITIAL_README_BLOCKS_LIMIT) as i32,
            )
        } else {
            (blocks, 0)
        };
    let (model, to_fetch) = to_ui_readme_blocks(visible_slice, is_light, Some(loader));
    win.set_detail_readme_blocks(model);
    win.set_detail_readme_hidden_count(hidden_count);
    if !to_fetch.is_empty() {
        loader.prefetch_urls(win.as_weak(), to_fetch);
    }
}

struct FeedFlagsSnapshot {
    loading_more: bool,
    has_more: bool,
    load_error: String,
    notice: String,
}

struct CatalogUiSnapshot {
    items: Vec<UiAppItem>,
    grid_rows: Vec<UiAppGridRow>,
    missing_icons: Vec<(String, String)>,
    scroll_reset_seq: i32,
    flags: FeedFlagsSnapshot,
    new_count: i32,
    updates_count: i32,
    page_title: &'static str,
}

fn build_grid_rows(items: &[UiAppItem]) -> Vec<UiAppGridRow> {
    let mut rows = Vec::with_capacity(items.len().div_ceil(3));
    for chunk in items.chunks(3) {
        let item0 = chunk[0].clone();
        let (has1, item1) = if chunk.len() > 1 {
            (true, chunk[1].clone())
        } else {
            (false, UiAppItem::default())
        };
        let (has2, item2) = if chunk.len() > 2 {
            (true, chunk[2].clone())
        } else {
            (false, UiAppItem::default())
        };
        rows.push(UiAppGridRow {
            item0,
            has1,
            item1,
            has2,
            item2,
        });
    }
    rows
}

fn snapshot_feed_flags(state: &AppState) -> FeedFlagsSnapshot {
    FeedFlagsSnapshot {
        loading_more: state.feed.loading_more,
        has_more: state.feed.cursor.has_more,
        load_error: state.feed.load_error.clone().unwrap_or_default(),
        notice: state.feed.notice.clone(),
    }
}

fn snapshot_catalog_ui(state: &AppState, icons: Option<&IconLoader>) -> CatalogUiSnapshot {
    let apps = state.visible_apps();
    let mut missing_icons = Vec::new();
    let items: Vec<UiAppItem> = apps
        .iter()
        .enumerate()
        .map(|(i, a)| {
            let key = a.full_name().to_lowercase();
            let inst = state.installed_map.get(&key);
            let img = icons.and_then(|ic| ic.get_image(&key));
            if img.is_none() {
                let url = a.effective_avatar_url();
                if !url.is_empty() {
                    missing_icons.push((key, url));
                }
            }
            to_ui_app_item(a, i, inst, img)
        })
        .collect();
    let grid_rows = build_grid_rows(&items);
    let new_count = state.unread_new;
    let updates_count = state
        .installed_map
        .values()
        .filter(|i| i.has_update())
        .count() as i32;
    let page_title = match state.filter.nav_section.as_str() {
        "gitlab" => "GITLAB",
        "forge" => if state.config.forge_host.is_empty() { "CODEBERG" } else { "FORGEJO / GITEA" },
        "aur" => "AUR",
        "flathub" => "FLATHUB",
        "new" => "НОВЫЕ РЕЛИЗЫ",
        "popular" => "ПОПУЛЯРНОЕ",
        "starred" => "МОИ ЗВЁЗДЫ",
        "installed" => "УСТАНОВЛЕННЫЕ",
        _ => "ОБЗОР",
    };
    CatalogUiSnapshot {
        items,
        grid_rows,
        missing_icons,
        scroll_reset_seq: state.feed.scroll_reset_seq,
        flags: snapshot_feed_flags(state),
        new_count,
        updates_count,
        page_title,
    }
}

fn apply_feed_flags_ui(win: &MainWindow, flags: &FeedFlagsSnapshot) {
    win.set_catalog_loading_more(flags.loading_more);
    win.set_catalog_has_more(flags.has_more);
    win.set_catalog_load_error(flags.load_error.clone().into());
    win.set_catalog_notice(flags.notice.clone().into());
}

fn apply_catalog_snapshot_ui(
    win: &MainWindow,
    snap: CatalogUiSnapshot,
    icons: Option<(&IconLoader, &Runtime)>,
) {
    let missing = snap.missing_icons;
    if let Some((loader, _)) = icons {
        loader.set_catalog_index(&snap.items);
    }
    win.set_catalog_items(ModelRc::from(Rc::new(VecModel::from(snap.items))));
    win.set_catalog_grid_rows(ModelRc::from(Rc::new(VecModel::from(snap.grid_rows))));
    win.set_catalog_scroll_reset(snap.scroll_reset_seq);
    apply_feed_flags_ui(win, &snap.flags);
    win.set_new_count(snap.new_count);
    win.set_updates_count(snap.updates_count);
    win.set_page_title(snap.page_title.into());
    if let Some((loader, rt)) = icons {
        loader.prefetch(rt, win.as_weak(), missing);
    }
}

fn append_catalog_batch_ui(
    win: &MainWindow,
    new_items: Vec<UiAppItem>,
    flags: &FeedFlagsSnapshot,
    icons: &IconLoader,
) {
    if !new_items.is_empty() {
        let items_model = win.get_catalog_items();
        let grid_model = win.get_catalog_grid_rows();
        if let (Some(vec_items), Some(vec_rows)) = (
            items_model.as_any().downcast_ref::<VecModel<UiAppItem>>(),
            grid_model.as_any().downcast_ref::<VecModel<UiAppGridRow>>(),
        ) {
            let prev_len = vec_items.row_count();
            icons.append_catalog_index(prev_len, &new_items);
            let rem = prev_len % 3;
            let mut consumed = 0usize;
            if rem != 0 && vec_rows.row_count() > 0 {
                let last_idx = vec_rows.row_count() - 1;
                if let Some(mut last_row) = vec_rows.row_data(last_idx) {
                    if rem == 1 {
                        last_row.has1 = true;
                        last_row.item1 = new_items[0].clone();
                        consumed = 1;
                        if new_items.len() >= 2 {
                            last_row.has2 = true;
                            last_row.item2 = new_items[1].clone();
                            consumed = 2;
                        }
                    } else if rem == 2 {
                        last_row.has2 = true;
                        last_row.item2 = new_items[0].clone();
                        consumed = 1;
                    }
                    vec_rows.set_row_data(last_idx, last_row);
                }
            }
            if consumed < new_items.len() {
                let extra_rows = build_grid_rows(&new_items[consumed..]);
                if !extra_rows.is_empty() {
                    vec_rows.extend(extra_rows);
                }
            }
            vec_items.extend(new_items);
        }
    }
    apply_feed_flags_ui(win, flags);
}

fn refresh_catalog_badges_from_state(
    win: &MainWindow,
    state_arc: &Arc<Mutex<AppState>>,
    icons: &IconLoader,
    rt: &Runtime,
) {
    let (full_snap, badge_map, updates_count) = {
        let s = state_arc.lock().unwrap();
        if s.filter.nav_section == "installed" {
            (Some(snapshot_catalog_ui(&s, Some(icons))), HashMap::new(), 0)
        } else {
            let map: HashMap<String, (bool, bool)> = s
                .installed_map
                .iter()
                .map(|(k, v)| (k.clone(), (true, v.has_update())))
                .collect();
            let upd_cnt = s
                .installed_map
                .values()
                .filter(|i| i.has_update())
                .count() as i32;
            (None, map, upd_cnt)
        }
    };
    if let Some(snap) = full_snap {
        apply_catalog_snapshot_ui(win, snap, Some((icons, rt)));
        return;
    }

    let lookup = |full_name: &SharedString| -> (bool, bool) {
        badge_map
            .get(&full_name.to_string().to_lowercase())
            .copied()
            .unwrap_or((false, false))
    };

    let model = win.get_catalog_items();
    if let Some(vec_model) = model.as_any().downcast_ref::<VecModel<UiAppItem>>() {
        for idx in 0..vec_model.row_count() {
            if let Some(mut row) = vec_model.row_data(idx) {
                let (new_inst, new_upd) = lookup(&row.full_name);
                if row.installed != new_inst || row.has_update != new_upd {
                    row.installed = new_inst;
                    row.has_update = new_upd;
                    vec_model.set_row_data(idx, row);
                }
            }
        }
    }

    let gmodel = win.get_catalog_grid_rows();
    if let Some(vec_rows) = gmodel.as_any().downcast_ref::<VecModel<UiAppGridRow>>() {
        for idx in 0..vec_rows.row_count() {
            if let Some(mut r) = vec_rows.row_data(idx) {
                let mut changed = false;
                let (i0, u0) = lookup(&r.item0.full_name);
                if r.item0.installed != i0 || r.item0.has_update != u0 {
                    r.item0.installed = i0;
                    r.item0.has_update = u0;
                    changed = true;
                }
                if r.has1 {
                    let (i1, u1) = lookup(&r.item1.full_name);
                    if r.item1.installed != i1 || r.item1.has_update != u1 {
                        r.item1.installed = i1;
                        r.item1.has_update = u1;
                        changed = true;
                    }
                }
                if r.has2 {
                    let (i2, u2) = lookup(&r.item2.full_name);
                    if r.item2.installed != i2 || r.item2.has_update != u2 {
                        r.item2.installed = i2;
                        r.item2.has_update = u2;
                        changed = true;
                    }
                }
                if changed {
                    vec_rows.set_row_data(idx, r);
                }
            }
        }
    }

    win.set_updates_count(updates_count);
}

fn refresh_releases_ui(
    win: &MainWindow,
    state: &mut AppState,
    readme_images: &ReadmeImageLoader,
) {
    let platforms = detect_supported_platforms(&state.releases);
    let plat_opts: Vec<SharedString> = if !platforms.is_empty() {
        platforms.into_iter().map(Into::into).collect()
    } else if let Some(ref app) = state.current_app {
        app.platforms
            .iter()
            .map(|p| p.to_uppercase().into())
            .collect()
    } else {
        Vec::new()
    };
    win.set_detail_supported_platforms(ModelRc::from(Rc::new(VecModel::from(plat_opts))));

    let filtered: Vec<ReleaseInfo> = state
        .releases
        .iter()
        .filter(|r| match state.channel.as_str() {
            "stable" => !r.prerelease,
            "prerelease" => r.prerelease,
            _ => true,
        })
        .cloned()
        .collect();

    state.filtered_releases = if filtered.is_empty() && state.channel == "stable" {
        state.releases.clone()
    } else {
        filtered
    };
    state.selected_release_idx = state
        .selected_release_idx
        .min(state.filtered_releases.len().saturating_sub(1));

    let ver_opts: Vec<SharedString> = state
        .filtered_releases
        .iter()
        .map(|r| r.tag_name.clone().into())
        .collect();
    win.set_detail_versions(ModelRc::from(Rc::new(VecModel::from(ver_opts))));
    win.set_detail_version_index(state.selected_release_idx as i32);

    refresh_selected_release_assets(win, state, readme_images);
}

fn refresh_selected_release_assets(
    win: &MainWindow,
    state: &mut AppState,
    readme_images: &ReadmeImageLoader,
) {
    let header = if state.show_all_platforms {
        "ФАЙЛ РЕЛИЗА (ВСЕ ПЛАТФОРМЫ)".to_string()
    } else {
        format!("ФАЙЛ ДЛЯ ТЕКУЩЕЙ СИСТЕМЫ ({})", state.host.label())
    };
    win.set_detail_asset_header(header.into());
    win.set_detail_show_all_platforms(state.show_all_platforms);

    let Some(rel) = state.filtered_releases.get(state.selected_release_idx).cloned() else {
        state.ranked_assets.clear();
        win.set_detail_assets(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
        win.set_detail_install_label("НЕТ РЕЛИЗОВ".into());
        win.set_detail_asset_badge("НЕТ РЕЛИЗОВ".into());
        win.set_detail_install_target("—".into());
        return;
    };

    state.ranked_assets = select_release_assets(
        &rel.assets,
        &state.host,
        state.config.install.hide_foreign_linux_pkgs,
        state.show_all_platforms,
    );
    state.selected_asset_idx = 0;

    let opts: Vec<SharedString> = state
        .ranked_assets
        .iter()
        .map(|r| {
            format!(
                "{}  [{}] · {}",
                r.asset.name,
                r.badge,
                if r.asset.size == 0 { "—".to_string() } else { format_bytes(r.asset.size) }
            )
            .into()
        })
        .collect();
    win.set_detail_assets(ModelRc::from(Rc::new(VecModel::from(opts))));
    win.set_detail_asset_index(0);

    // Parse release notes into Changelog blocks using the exact same Storefront README parser
    if let Some(ref app) = state.current_app {
        let ctx = RepoContext::new(&app.owner, &app.repo, &app.default_branch);
        let parsed = parse_readme(&rel.body, &ctx);
        state.changelog_blocks = parsed.full_blocks;
        if state.readme_tab == "changelog" {
            apply_readme_blocks_ui(
                win,
                &state.changelog_blocks,
                state.is_light_theme,
                state.readme_expanded_all,
                readme_images,
            );
        }
    }

    update_selected_asset_cta(win, state);
}

fn update_selected_asset_cta(win: &MainWindow, state: &AppState) {
    let version = state
        .filtered_releases
        .get(state.selected_release_idx)
        .map(|r| r.tag_name.as_str())
        .unwrap_or("");

    if let Some(r) = state.ranked_assets.get(state.selected_asset_idx) {
        let managed = is_direct_managed_install(r);
        let action_verb = if managed { "УСТАНОВИТЬ" } else { "СКАЧАТЬ" };
        win.set_detail_install_label(
            format!("{action_verb} {version} · {}", if r.asset.size == 0 { "—".to_string() } else { format_bytes(r.asset.size) }).into(),
        );
        win.set_detail_asset_badge(format!("{version} · {}", r.badge).into());

        let target = if !managed {
            format!("~/Downloads/{}", r.asset.name)
        } else {
            match r.kind {
                AssetKind::AppImage => "Super + Space (.desktop)".to_string(),
                AssetKind::Archive | AssetKind::Binary => {
                    let name = state
                        .current_app
                        .as_ref()
                        .map(|a| a.repo.to_lowercase())
                        .unwrap_or_else(|| "app".into());
                    format!("~/.local/bin/{name}")
                }
                AssetKind::Flatpak => "flatpak --user".to_string(),
                _ => format!("~/Downloads/{}", r.asset.name),
            }
        };
        let target = if r.badge.contains("32-BIT") {
            format!("{target} · Могут понадобиться 32-битные библиотеки")
        } else {
            target
        };
        win.set_detail_install_target(target.into());
    } else {
        let has_other_os = state
            .filtered_releases
            .get(state.selected_release_idx)
            .map(|rel| !select_release_assets(&rel.assets, &state.host, false, true).is_empty())
            .unwrap_or(false);
        if has_other_os && !state.show_all_platforms {
            win.set_detail_install_label("НЕТ ПОД LINUX".into());
            win.set_detail_asset_badge("ТОЛЬКО ДРУГИЕ ОС".into());
            win.set_detail_install_target("Вкл. «ВСЕ ПЛАТФОРМЫ»".into());
        } else {
            win.set_detail_install_label("НЕТ ФАЙЛОВ".into());
            win.set_detail_asset_badge("SOURCE ONLY".into());
            win.set_detail_install_target("—".into());
        }
    }
}

fn sync_settings_to_ui(win: &MainWindow, cfg: &AppConfig, db: &StoreDb) {
    win.set_set_tr_provider(cfg.translation.provider.as_id().into());
    win.set_set_tr_api_key(cfg.translation.api_key.clone().into());
    win.set_set_tr_target_lang(cfg.translation.target_lang.clone().into());
    win.set_set_tr_endpoint(cfg.translation.endpoint.clone().into());
    win.set_set_tr_model(cfg.translation.model.clone().into());
    win.set_set_tr_auto(cfg.translation.auto_translate);
    win.set_set_tr_protect_code(cfg.translation.protect_code_blocks);

    win.set_set_gh_token(cfg.github_token.clone().into());
    win.set_touchpad_speed(cfg.ui.touchpad_speed.clamp(40, 300));
    win.set_forge_host(cfg.forge_host.clone().into());
    win.set_set_gh_client_id(cfg.github_client_id.clone().into());
    win.set_set_cache_size(format_bytes(db.cache_size_bytes()).into());

    win.set_set_inst_desktop(cfg.install.create_desktop_entry);
    win.set_set_inst_symlink(cfg.install.symlink_cli_binaries);
    win.set_set_inst_hide_foreign(cfg.install.hide_foreign_linux_pkgs);

    let badge = if cfg.translation.provider == TranslateProviderKind::Disabled {
        "TR: OFF".into()
    } else {
        format!(
            "{}: {}",
            cfg.translation.provider.display_name(),
            cfg.translation.target_lang.to_uppercase()
        )
    };
    win.set_translator_badge(badge.into());
}

fn open_external_url(url: &str) {
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

fn copy_to_clipboard(text: &str) {
    use std::io::Write;
    for (cmd, args) in [("wl-copy", &[][..]), ("xclip", &["-selection", "clipboard"][..])] {
        if let Ok(mut child) = std::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            return;
        }
    }
}

/// Headless software-renderer screenshot mode for automated visual verification of the real Slint UI.
#[cfg(feature = "screenshots")]
fn make_sample_readme_banner() -> DecodedRgba {
    let w = 720u32;
    let h = 210u32;
    let mut bytes = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let border = x < 2 || x >= w - 2 || y < 2 || y >= h - 2;
            let header = y >= 2 && y < 28;
            let bar1 = y >= 54 && y < 74 && x >= 32 && x < 540;
            let bar2 = y >= 92 && y < 112 && x >= 32 && x < 210;
            let bar3 = y >= 134 && y < 154 && x >= 32 && x < 620;
            let bar4 = y >= 166 && y < 182 && x >= 32 && x < 160;
            let grid = !header && (x % 36 == 0 || y % 36 == 0);
            let (r, g, b) = if border {
                (0x89, 0xb4, 0xfa)
            } else if header {
                (0x1e, 0x1e, 0x2e)
            } else if bar1 {
                (0x45, 0x47, 0x5a)
            } else if bar2 {
                (0xa6, 0xe3, 0xa1)
            } else if bar3 {
                (0x45, 0x47, 0x5a)
            } else if bar4 {
                (0x94, 0xe2, 0xd5)
            } else if grid {
                (0x1b, 0x1b, 0x29)
            } else {
                (0x11, 0x11, 0x1b)
            };
            bytes[idx] = r;
            bytes[idx + 1] = g;
            bytes[idx + 2] = b;
            bytes[idx + 3] = 255;
        }
    }
    DecodedRgba {
        width: w,
        height: h,
        bytes,
    }
}

#[cfg(feature = "screenshots")]
fn run_headless_screenshot(out_path: &str, view: &str) -> Result<()> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};

    struct HeadlessPlatform {
        window: Rc<MinimalSoftwareWindow>,
    }
    impl Platform for HeadlessPlatform {
        fn create_window_adapter(
            &self,
        ) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.window.clone())
        }
    }

    let sw_win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let w = 1440u32;
    let h = 860u32;
    sw_win.set_size(slint::PhysicalSize::new(w, h));
    slint::platform::set_platform(Box::new(HeadlessPlatform {
        window: sw_win.clone(),
    }))
    .map_err(|e| anyhow::anyhow!("set_platform failed: {e}"))?;

    let main_win = MainWindow::new()?;
    let theme = OmarchyTheme::load_live();
    apply_theme_to_window(&main_win, &theme);

    let cfg = AppConfig::default();
    let dir = std::env::temp_dir().join("gitshelf_headless_check.db");
    let db = StoreDb::open(&dir)?;
    let mut state = AppState::new(cfg.clone(), Vec::new(), theme.is_light);
    state.installed_map.insert(
        "rtk-ai/rtk".into(),
        InstalledApp {
            full_name: "rtk-ai/rtk".into(),
            name: "rtk".into(),
            version: "v1.3.0".into(),
            asset_id: 1,
            asset_name: "rtk-x86_64-unknown-linux-gnu.tar.gz".into(),
            install_kind: "Архив".into(),
            exec_path: "~/.local/bin/rtk".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-12-12T10:00:00Z".into(),
            latest_available: "v1.3.0".into(),
        },
    );
    state.installed_map.insert(
        "localsend/localsend".into(),
        InstalledApp {
            full_name: "localsend/localsend".into(),
            name: "LocalSend".into(),
            version: "v1.16.0".into(),
            asset_id: 2,
            asset_name: "LocalSend-linux-x86_64.AppImage".into(),
            install_kind: "AppImage".into(),
            exec_path: "~/.local/share/gitshelf/apps/localsend".into(),
            desktop_path: String::new(),
            files: vec![],
            installed_at: "2026-12-01T10:00:00Z".into(),
            latest_available: "v1.17.0".into(),
        },
    );

    main_win.set_host_label(state.host.label().into());
    main_win.set_authenticated(true);
    main_win.set_profile_login("astro1961".into());
    main_win.set_profile_initials("AS".into());
    main_win.set_rate_limit_text("GH API 4980/5000".into());
    sync_settings_to_ui(&main_win, &cfg, &db);
    let headless_icons = ImageCache::new().ok().map(IconLoader::new);
    if let Some(ref ic) = headless_icons
        && let Ok(rt_h) = Runtime::new()
    {
        let visible = state.visible_apps();
        rt_h.block_on(async {
            let mut tasks = Vec::new();
            for app in visible.into_iter().take(15) {
                let key = app.full_name().to_lowercase();
                let url = app.effective_avatar_url();
                let cache_c = ic.cache.clone();
                let mem_c = ic.mem.clone();
                tasks.push(tokio::spawn(async move {
                    if let Ok(Ok(rgba)) = tokio::time::timeout(
                        std::time::Duration::from_secs(4),
                        cache_c.fetch_rgba(&url, 96),
                    )
                    .await
                    {
                        mem_c.lock().unwrap().insert(key, rgba);
                    }
                }));
            }
            for t in tasks {
                let _ = t.await;
            }
        });
    }
    apply_catalog_snapshot_ui(
        &main_win,
        snapshot_catalog_ui(&state, headless_icons.as_ref()),
        None,
    );
    if view == "detail"
        && let Some(ref ic) = headless_icons
        && let Some(img) = ic.get_image("rtk-ai/rtk")
    {
        main_win.set_detail_icon(img);
        main_win.set_detail_has_icon(true);
    }

    match view {
        "list" => {
            main_win.set_sidebar_collapsed(true);
            main_win.set_view_mode("list".into());
            main_win.set_status_text("LIST VIEW".into());
        }
        "aur" => {
            let rows = [("paru", "2.1.0-1"), ("yay", "13.1.0-1")].into_iter()
                .map(|(name, version)| UiAppItem {
                    full_name: format!("{AUR}/{name}").into(),
                    owner: AUR.into(),
                    name: name.into(),
                    version: version.into(),
                    initials: name[..2].to_uppercase().into(),
                    format_tag: "AUR".into(),
                    stars_text: "—".into(),
                    ..Default::default()
                }).collect::<Vec<_>>();
            main_win.set_catalog_items(ModelRc::from(Rc::new(VecModel::from(rows))));
            main_win.set_active_nav("aur".into());
            main_win.set_page_title("AUR".into());
            main_win.set_sidebar_collapsed(true);
            main_win.set_detail_open(true);
            main_win.set_selected_full_name(format!("{AUR}/paru").into());
            main_win.set_detail_name("paru".into());
            main_win.set_detail_owner(AUR.into());
            main_win.set_detail_initials("PA".into());
            main_win.set_detail_description("Feature packed AUR helper".into());
            main_win.set_detail_license("GPL-3.0-or-later".into());
            main_win.set_detail_asset_badge("AUR".into());
            main_win.set_detail_install_target("AUR  2.1.0-1    ·    Не установлен".into());
            main_win.set_detail_install_label("УСТАНОВИТЬ · yay".into());
            main_win.set_aur_enabled(true);
            let doc = parse_readme("## Пакет AUR\n\n- База пакета: `paru`\n- Лицензия: GPL-3.0-or-later\n\n## Зависимости\n\n`pacman`, `git`", &RepoContext::new(AUR, "paru", ""));
            let (model, _) = to_ui_readme_blocks(&doc.overview_blocks, theme.is_light, None);
            main_win.set_detail_readme_blocks(model);
        }
        "detail" => {
            main_win.set_sidebar_collapsed(true);
            main_win.set_detail_open(true);
            main_win.set_selected_full_name("rtk-ai/rtk".into());
            main_win.set_detail_name("rtk".into());
            main_win.set_detail_owner("rtk-ai".into());
            main_win.set_detail_initials("RT".into());
            main_win.set_detail_description(
                "CLI proxy that reduces LLM token consumption by 60-90% on common dev commands. Single Rust binary, zero dependencies.".into(),
            );
            main_win.set_detail_supported_platforms(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("LINUX"),
                SharedString::from("WINDOWS"),
                SharedString::from("MACOS"),
            ]))));
            main_win.set_detail_asset_header("ФАЙЛ ДЛЯ ТЕКУЩЕЙ СИСТЕМЫ (ARCH · x86_64)".into());
            main_win.set_detail_license("MIT".into());
            main_win.set_detail_pushed("2 дн. назад".into());
            main_win.set_detail_stars("90k".into());
            main_win.set_detail_forks("5.1k".into());
            main_win.set_detail_issues("142".into());
            main_win.set_detail_starred(true);
            main_win.set_detail_asset_badge("v1.3.0 · ARCH MATCH".into());
            main_win.set_detail_install_label("УСТАНОВИТЬ v1.3.0 · 4.8 MB".into());
            main_win.set_detail_install_target("~/.local/bin/rtk".into());
            main_win.set_detail_versions(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("v1.3.0"),
                SharedString::from("v1.2.4"),
            ]))));
            main_win.set_detail_assets(ModelRc::from(Rc::new(VecModel::from(vec![
                SharedString::from("rtk-x86_64-unknown-linux-gnu.tar.gz  [BEST] · 4.8 MB"),
                SharedString::from("rtk-x86_64-unknown-linux-musl.tar.gz  [TAR.GZ] · 4.9 MB"),
            ]))));

            let sample_md = r#"
# rtk — Rust Token Killer

> [!NOTE]
> Нативный Storefront-рендер README (`comrak` + `scraper`): бейджи shields.io не ломают ширину, скриншоты встроены прямо в текст, а код защищён от искажений при переводе.

![rtk Terminal Dashboard — 84% экономии токенов](https://gitshelf.local/rtk-preview.png)

```bash
rtk init --global && rtk gain
```

| Команда | Обычный вывод | Через rtk | Экономия |
| --- | --- | --- | --- |
| git log / diff | ~4 200 tokens | ~680 tokens | -84% |
| cargo test / pytest | ~6 800 tokens | ~950 tokens | -86% |

- [x] Единый статический Rust-бинарник для Linux x86_64
- [x] Автоматический симлинк в `~/.local/bin/rtk`
- [ ] Поддержка пользовательских фильтров

<details>
<summary>Как работает фильтрация вывода?</summary>
rtk перехватывает stdout популярных CLI-инструментов и сжимает повторяющиеся строки без потери ошибок.
</details>
"#;
            let doc = parse_readme(sample_md, &RepoContext::new("rtk-ai", "rtk", "main"));
            let (model, _) = to_ui_readme_blocks(&doc.overview_blocks, theme.is_light, None);
            if let Some(vec_model) = model.as_any().downcast_ref::<VecModel<UiReadmeBlock>>() {
                let sample_banner = make_sample_readme_banner();
                let banner_h = compute_inline_image_height(sample_banner.width, sample_banner.height);
                for idx in 0..vec_model.row_count() {
                    if let Some(mut row) = vec_model.row_data(idx) {
                        if row.kind == "image" {
                            row.img = sample_banner.to_slint_image();
                            row.img_state = 1;
                            row.img_height = banner_h;
                            vec_model.set_row_data(idx, row);
                        }
                    }
                }
            }
            main_win.set_detail_readme_blocks(model);
            main_win.set_status_text("DETAIL VIEW".into());
        }
        "settings" => {
            main_win.set_active_nav("settings".into());
            main_win.set_set_tr_provider("deepl".into());
            main_win.set_set_tr_endpoint("https://api-free.deepl.com/v2/translate".into());
            main_win.set_set_tr_test_result("✓ DeepL готов к работе".into());
            main_win.set_status_text("SETTINGS".into());
        }
        _ => {
            main_win.set_status_text("DISCOVERY GRID".into());
        }
    }

    main_win.show()?;
    sw_win.request_redraw();
    let mut pixels = vec![slint::Rgb8Pixel::new(0, 0, 0); (w * h) as usize];
    sw_win.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w as usize);
    });

    let mut raw = Vec::with_capacity((w * h * 3) as usize);
    for p in pixels {
        raw.push(p.r);
        raw.push(p.g);
        raw.push(p.b);
    }
    let img = image::RgbImage::from_raw(w, h, raw)
        .ok_or_else(|| anyhow::anyhow!("failed creating rgb image"))?;
    img.save(out_path)?;
    let _ = std::fs::remove_file(&dir);
    println!("Saved real Slint screenshot ({view}) to {out_path}");
    Ok(())
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "gitshelf=info".into()),
        )
        .init();

    // Check CLI headless screenshot mode: `gitshelf --screenshot out.png [--view grid|list|detail|aur|settings]`
    let args: Vec<String> = std::env::args().collect();
    #[cfg(not(feature = "screenshots"))]
    if args.iter().any(|a| a == "--screenshot") {
        anyhow::bail!("Для --screenshot соберите GitShelf с --features screenshots");
    }
    #[cfg(feature = "screenshots")]
    if let Some(pos) = args.iter().position(|a| a == "--screenshot") {
        let out_path = args
            .get(pos + 1)
            .cloned()
            .unwrap_or_else(|| "/tmp/gitshelf.png".into());
        let view = args
            .iter()
            .position(|a| a == "--view")
            .and_then(|p| args.get(p + 1))
            .map(|s| s.as_str())
            .unwrap_or("grid");
        return run_headless_screenshot(&out_path, view);
    }

    let rt = Arc::new(Runtime::new()?);
    let config = AppConfig::load();
    let speed = Rc::new(std::cell::Cell::new(config.ui.touchpad_speed.clamp(40, 300)));
    slint::BackendSelector::new()
        .with_winit_custom_application_handler(touchpad::TouchpadSpeed(speed.clone()))
        .select()?;
    let db = StoreDb::open_default()?;
    let installed = db.list_installed().unwrap_or_default();
    let theme = OmarchyTheme::load_live();

    let gh = GitHubClient::new(db.clone(), config.effective_github_token())?;
    let translator = TranslateEngine::new(db.clone())?;
    let installer = AppInstaller::new(db.clone(), InstallPaths::default_user())?;
    let image_cache = ImageCache::new()?;
    let icon_loader = IconLoader::new(image_cache.clone());
    let readme_images = ReadmeImageLoader::new(image_cache.clone(), rt.handle().clone());

    let mut initial = AppState::new(config.clone(), installed, theme.is_light);
    db.record_news(&initial.seed_apps, NewsBatch::Seed)?;
    initial.sync_news(&db, false)?;
    let state = Arc::new(Mutex::new(initial));

    let win = MainWindow::new()?;
    apply_theme_to_window(&win, &theme);

    // Live Omarchy theme watcher
    let win_weak_theme = win.as_weak();
    let state_theme = state.clone();
    let readme_imgs_theme = readme_images.clone();
    let _theme_watcher = spawn_theme_watcher(move |new_theme| {
        let active_blocks = {
            let mut st = state_theme.lock().unwrap();
            let light_changed = st.is_light_theme != new_theme.is_light;
            st.is_light_theme = new_theme.is_light;
            if light_changed && st.current_app.is_some() {
                let expanded = st.readme_expanded_all;
                if st.translated {
                    st.translated_blocks.clone().map(|b| (b, expanded))
                } else {
                    Some((st.active_raw_blocks().to_vec(), expanded))
                }
            } else {
                None
            }
        };
        let weak = win_weak_theme.clone();
        let imgs = readme_imgs_theme.clone();
        let is_light = new_theme.is_light;
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(w) = weak.upgrade() {
                apply_theme_to_window(&w, &new_theme);
                if let Some((blocks, expanded)) = active_blocks {
                    apply_readme_blocks_ui(&w, &blocks, is_light, expanded, &imgs);
                }
            }
        });
    });

    // Initial UI sync
    {
        let (host_label, collapsed, view_mode, cfg_snap, cat_snap) = {
            let st = state.lock().unwrap();
            (
                st.host.label(),
                st.config.ui.sidebar_collapsed,
                st.config.ui.view_mode.clone(),
                st.config.clone(),
                snapshot_catalog_ui(&st, Some(&icon_loader)),
            )
        };
        win.set_host_label(host_label.into());
        win.set_sidebar_collapsed(collapsed);
        win.set_view_mode(view_mode.into());
        sync_settings_to_ui(&win, &cfg_snap, &db);
        apply_catalog_snapshot_ui(&win, cat_snap, Some((&icon_loader, &rt)));
    }

    // One independent refresh at startup and on each manual check. Read the
    // count on the UI thread so an earlier request cannot undo a later visit.
    let refresh_news = {
        let gh = gh.clone();
        let db = db.clone();
        let state = state.clone();
        let icons = icon_loader.clone();
        let weak = win.as_weak();
        let runtime = rt.clone();
        move || {
            let (gh, db, state) = (gh.clone(), db.clone(), state.clone());
            let (icons, weak, rt) = (icons.clone(), weak.clone(), runtime.clone());
            runtime.spawn(async move {
                if let Err(err) = gh.refresh_news().await {
                    tracing::warn!("Не удалось проверить новинки: {err}");
                    return;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak.upgrade() else { return };
                    let viewing = w.get_active_nav() == "new";
                    let mut s = state.lock().unwrap();
                    let before = s.feed.remote_apps.len();
                    if let Err(err) = s.sync_news(&db, viewing) {
                        tracing::warn!("Не удалось прочитать новинки: {err}");
                        return;
                    }
                    let count = s.unread_new;
                    let snapshot = (viewing && s.feed.remote_apps.len() != before)
                        .then(|| snapshot_catalog_ui(&s, Some(&icons)));
                    drop(s);
                    if let Some(snapshot) = snapshot {
                        apply_catalog_snapshot_ui(&w, snapshot, Some((&icons, &rt)));
                    } else {
                        w.set_new_count(count);
                    }
                });
            });
        }
    };
    refresh_news();

    // Background startup: verify GitHub profile (if token present) & check updates
    {
        let gh_c = gh.clone();
        let db_c = db.clone();
        let st_c = state.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let weak = win.as_weak();
        rt.spawn(async move {
            if let Ok(prof) = gh_c.fetch_profile().await {
                let initials: String = prof
                    .login
                    .chars()
                    .take(2)
                    .collect::<String>()
                    .to_uppercase();
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        win.set_authenticated(prof.authenticated);
                        if prof.authenticated {
                            win.set_profile_login(prof.login.into());
                            win.set_profile_initials(
                                if initials.is_empty() { "GH".into() } else { initials.into() },
                            );
                        }
                        win.set_rate_limit_text(
                            format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit).into(),
                        );
                    }
                });
            }
            if let Ok(upd) = gh_c.check_updates_for_installed().await {
                if let Ok(list) = db_c.list_installed() {
                    let mut st = st_c.lock().unwrap();
                    st.installed_map = list
                        .into_iter()
                        .map(|a| (a.full_name.to_lowercase(), a))
                        .collect();
                }
                let st_ref = st_c.clone();
                let ic_ref = ic_c.clone();
                let rt_ref = rt_c.clone();
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(win) = w.upgrade() {
                        refresh_catalog_badges_from_state(&win, &st_ref, &ic_ref, &rt_ref);
                        if upd > 0 {
                            win.set_toast_message(format!("Доступно обновлений: {upd}").into());
                        }
                    }
                });
            }
        });
    }

    // Helper: load app details asynchronously when selected
    let load_app_detail = {
        let rt = rt.clone();
        let gh = gh.clone();
        let tr = translator.clone();
        let readme_imgs = readme_images.clone();
        let icons = icon_loader.clone();
        let state = state.clone();
        let weak = win.as_weak();

        move |full_name: String| {
            let (app, detail_gen) = {
                let mut st = state.lock().unwrap();
                let Some(found) = st.find_app(&full_name) else {
                    return;
                };
                st.detail_generation = st.detail_generation.wrapping_add(1);
                let gen_id = st.detail_generation;
                st.current_app = Some(found.clone());
                st.releases.clear();
                st.filtered_releases.clear();
                st.ranked_assets.clear();
                st.show_all_platforms = false;
                st.readme_doc = ReadmeDocument::default();
                st.changelog_blocks.clear();
                st.readme_tab = "overview".into();
                st.readme_expanded_all = false;
                st.translated = false;
                st.translated_blocks = None;
                (found, gen_id)
            };

            if let Some(w) = weak.upgrade() {
                let (inst_present, inst_update, inst_ver, host_hdr, active_inst) = {
                    let st = state.lock().unwrap();
                    let inst = st.installed_map.get(&app.full_name().to_lowercase());
                    (
                        inst.is_some(),
                        inst.map(|i| i.has_update()).unwrap_or(false),
                        inst.map(|i| i.version.clone()).unwrap_or_default(),
                        format!("ФАЙЛ ДЛЯ ТЕКУЩЕЙ СИСТЕМЫ ({})", st.host.label()),
                        st.active_install_for(&app.full_name()).cloned(),
                    )
                };
                let initial_plats: Vec<SharedString> = app
                    .platforms
                    .iter()
                    .map(|p| p.to_uppercase().into())
                    .collect();
                let cached_icon = icons.get_image(&app.full_name());
                let has_icon = cached_icon.is_some();
                w.set_detail_open(true);
                w.set_selected_full_name(app.full_name().into());
                w.set_detail_name(app.name.clone().into());
                w.set_detail_owner(app.owner.clone().into());
                w.set_aur_enabled(false);
                w.set_detail_gitlab(GitLab::for_owner(&app.owner).is_some());
                w.set_detail_forge(app.owner.contains('/'));
                w.set_detail_initials(app.initials().into());
                w.set_detail_icon(cached_icon.unwrap_or_default());
                w.set_detail_has_icon(has_icon);
                if !has_icon {
                    let url = app.effective_avatar_url();
                    if !url.is_empty() {
                        icons.prefetch(
                            &rt,
                            weak.clone(),
                            vec![(app.full_name().to_lowercase(), url)],
                        );
                    }
                }
                w.set_detail_description(app.description.clone().into());
                w.set_detail_supported_platforms(ModelRc::from(Rc::new(VecModel::from(
                    initial_plats,
                ))));
                w.set_detail_license(app.license.clone().into());
                w.set_detail_pushed(format_relative_date(&app.pushed_at).into());
                w.set_detail_stars(format_compact_count(app.stars).into());
                w.set_detail_forks(format_compact_count(app.forks).into());
                w.set_detail_issues(format_compact_count(app.open_issues).into());
                w.set_detail_installed(inst_present);
                w.set_detail_has_update(inst_update);
                w.set_detail_installed_version(inst_ver.into());
                if let Some(ai) = active_inst {
                    w.set_detail_installing(true);
                    w.set_detail_install_progress(ai.progress);
                    w.set_detail_install_stage(ai.stage.into());
                } else {
                    w.set_detail_installing(false);
                    w.set_detail_install_progress(0.0);
                    w.set_detail_install_stage("".into());
                }
                w.set_detail_star_busy(false);
                w.set_detail_translating(false);
                w.set_detail_show_all_platforms(false);
                w.set_detail_asset_header(host_hdr.into());
                w.set_detail_versions(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
                w.set_detail_assets(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
                w.set_detail_asset_badge("ЗАГРУЗКА…".into());
                w.set_detail_install_label("ЗАГРУЗКА…".into());
                w.set_detail_install_target("—".into());
                w.set_detail_readme_tab("overview".into());
                w.set_detail_readme_loading(true);
                w.set_detail_readme_hidden_count(0);
                w.set_detail_translated(false);
                w.set_detail_readme_blocks(ModelRc::from(Rc::new(
                    VecModel::<UiReadmeBlock>::default(),
                )));
                w.set_status_text(format!("LOADING {}", app.name).into());
            }

            let gh_c = gh.clone();
            let tr_c = tr.clone();
            let readme_imgs_c = readme_imgs.clone();
            let st_c = state.clone();
            let w_weak = weak.clone();
            let owner = app.owner.clone();
            let repo = app.repo.clone();
            let target_full = app.full_name();

            rt.spawn(async move {
                let result = if owner == AUR {
                    Aur::default().fetch_details(&app).await
                } else if owner == FLATHUB {
                    Flathub.fetch_details(&app).await
                } else if let Some(lab) = GitLab::for_owner(&owner) {
                    lab.fetch_details(&app).await
                } else if owner.contains('/') {
                    match Forge::for_owner(&owner) {
                        Ok(forge) => forge.fetch_details(&app).await,
                        Err(err) => Err(err),
                    }
                } else {
                    gh_c.fetch_details(&app).await
                };
                let details = match result {
                    Ok(data) => data,
                    Err(err) => {
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_weak.upgrade()
                                && st_c.lock().unwrap().detail_generation == detail_gen
                            {
                                w.set_detail_readme_loading(false);
                                w.set_status_text("ERROR".into());
                                if owner == AUR {
                                    w.set_detail_asset_badge("AUR".into());
                                    w.set_detail_install_label("НЕТ ДАННЫХ".into());
                                    w.set_detail_install_target("Не удалось загрузить сведения о пакете".into());
                                }
                                w.set_toast_message(format!("{owner}: {err}").into());
                            }
                        });
                        return;
                    }
                };
                let (rem, lim) = gh_c.rate_limit();
                let aur_status = if owner == AUR {
                    Some(aur::status(&details.app).await)
                } else {
                    None
                };
                let parsed_doc = parse_readme(&details.readme, &RepoContext::new(&owner, &repo, &details.app.default_branch));
                let releases = details.releases;
                let starred = details.starred;

                let (auto_tr, tr_cfg) = {
                    let mut st = st_c.lock().unwrap();
                    if st.detail_generation != detail_gen {
                        return;
                    }
                    st.current_app = Some(details.app);
                    st.releases = releases;
                    st.readme_doc = parsed_doc.clone();
                    (
                        st.config.translation.auto_translate
                            && st.config.translation.provider != TranslateProviderKind::Disabled,
                        st.config.translation.clone(),
                    )
                };

                // Update UI with releases + parsed README (inline images load asynchronously in place)
                let w1 = w_weak.clone();
                let st1 = st_c.clone();
                let imgs1 = readme_imgs_c.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w1.upgrade() {
                        let mut st = st1.lock().unwrap();
                        if st.detail_generation == detail_gen {
                            if let Some(ref cur) = st.current_app {
                                w.set_detail_description(cur.description.clone().into());
                                w.set_detail_stars(format_compact_count(cur.stars).into());
                                w.set_detail_forks(format_compact_count(cur.forks).into());
                                w.set_detail_issues(format_compact_count(cur.open_issues).into());
                                w.set_detail_license(cur.license.clone().into());
                                w.set_detail_pushed(format_relative_date(&cur.pushed_at).into());
                            }
                            w.set_detail_starred(starred);
                            w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                            if let Some(status) = aur_status {
                                w.set_detail_asset_badge("AUR".into());
                                w.set_detail_install_target(status.versions.into());
                                w.set_detail_install_label(status.action.into());
                                w.set_aur_enabled(status.enabled);
                            } else {
                                refresh_releases_ui(&w, &mut st, &imgs1);
                            }
                            let active_blocks = st.active_raw_blocks().to_vec();
                            let cur_light = st.is_light_theme;
                            let expanded = st.readme_expanded_all;
                            drop(st);
                            apply_readme_blocks_ui(&w, &active_blocks, cur_light, expanded, &imgs1);
                            w.set_detail_readme_loading(false);
                            w.set_status_text("READY".into());
                        }
                    }
                });

                // Auto-translate if enabled in settings
                if auto_tr {
                    let raw_blocks = parsed_doc.overview_blocks.clone();
                    if let Ok(translated) = tr_c
                        .translate_blocks(&format!("{target_full}:overview"), &raw_blocks, &tr_cfg)
                        .await
                    {
                        let w_tr = w_weak.clone();
                        let st_tr = st_c.clone();
                        let imgs_tr = readme_imgs_c.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_tr.upgrade() {
                                let should_apply = {
                                    let mut st = st_tr.lock().unwrap();
                                    if st.detail_generation == detail_gen && st.readme_tab == "overview" {
                                        st.translated = true;
                                        st.translated_blocks = Some(translated.clone());
                                        Some((st.is_light_theme, st.readme_expanded_all))
                                    } else {
                                        None
                                    }
                                };
                                if let Some((cur_light, expanded)) = should_apply {
                                    w.set_detail_translated(true);
                                    apply_readme_blocks_ui(&w, &translated, cur_light, expanded, &imgs_tr);
                                }
                            }
                        });
                    }
                }
            });
        }
    };

    // Helper: load next page for infinite scroll (Discovery / New / Popular / Search / Starred)
    let load_next_page = {
        let db = db.clone();
        let aur = Aur::default();
        let rt = rt.clone();
        let gh = gh.clone();
        let icons = icon_loader.clone();
        let state = state.clone();
        let weak = win.as_weak();

        move || {
            let feed_gen = {
                let mut s = state.lock().unwrap();
                if s.feed.loading_more || !s.feed.cursor.has_more {
                    return;
                }
                s.feed.loading_more = true;
                s.feed.load_error = None;
                s.feed.generation
            };

            if let Some(w) = weak.upgrade() {
                w.set_catalog_loading_more(true);
                w.set_catalog_load_error("".into());
                w.set_status_text("LOADING MORE…".into());
            }

            let gh_c = gh.clone();
            let db = db.clone();
            let aur = aur.clone();
            let ic_c = icons.clone();
            let rt_c = rt.clone();
            let st_c = state.clone();
            let w_weak = weak.clone();

            rt.spawn(async move {
                const MAX_EMPTY_HOPS: u8 = 3;
                for hop in 0..MAX_EMPTY_HOPS {
                    let (nav, filter, page, cursor, live_search) = {
                        let s = st_c.lock().unwrap();
                        if s.feed.generation != feed_gen {
                            return;
                        }
                        (
                            s.filter.nav_section.clone(),
                            s.filter.clone(),
                            s.feed.cursor.next_page,
                            s.feed.cursor.clone(),
                            s.feed.live_search,
                        )
                    };

                    let mut notice = String::new();
                    let (res, supports_star_cursor) = if nav == "starred" {
                        (
                            gh_c.fetch_user_starred_page(page, SEARCH_PER_PAGE).await,
                            false,
                        )
                    } else {
                        let result = if nav == "aur" {
                            aur.search(&filter, &cursor, live_search).await
                        } else if nav == "flathub" {
                            Flathub.search(&filter, &cursor, live_search).await
                        } else if nav == "gitlab" {
                            match GitLab::configured() {
                                Ok(lab) => lab.search(&filter, &cursor, live_search).await,
                                Err(err) => Err(err),
                            }
                        } else if nav == "forge" {
                            match Forge::configured() {
                                Ok(forge) => forge.catalog_page(&db, &filter, &cursor).await.map(|(page, info)| {
                                    notice = info;
                                    (page, false)
                                }),
                                Err(err) => Err(err),
                            }
                        } else {
                            gh_c.search(&filter, &cursor, live_search).await
                        };
                        match result {
                            Ok((page, supports)) => (Ok(page), supports),
                            Err(err) => (Err(err), false),
                        }
                    };

                    let (rem, lim) = gh_c.rate_limit();

                    match res {
                        Ok(paged) => {
                            let (visible_added, should_continue, show_starred_guest_hint) = {
                                let mut s = st_c.lock().unwrap();
                                if s.feed.generation != feed_gen {
                                    return;
                                }

                                if !notice.is_empty() {
                                    s.feed.notice = notice;
                                }
                                if nav == "new" && filter.query.is_empty()
                                    && let Err(err) = db.record_news(&paged.items, NewsBatch::ViewedPage)
                                {
                                    tracing::warn!("Не удалось сохранить страницу новинок: {err}");
                                }
                                let raw_count = paged.raw_count;
                                let min_stars = paged.min_stars;
                                let has_next = paged.has_next_page;

                                let added = if nav == "starred" {
                                    let mut seen = std::mem::take(&mut s.feed.seen_keys);
                                    let newly =
                                        merge_unique_apps(&mut seen, &mut s.starred_apps, paged.items);
                                    s.feed.seen_keys = seen;
                                    if has_next && raw_count > 0 {
                                        s.feed.cursor.next_page =
                                            s.feed.cursor.next_page.saturating_add(1);
                                        s.feed.cursor.has_more = true;
                                    } else {
                                        s.feed.cursor.has_more = false;
                                    }
                                    filter_catalog(&newly, &s.filter)
                                } else {
                                    let mut seen = std::mem::take(&mut s.feed.seen_keys);
                                    let newly = merge_unique_apps(
                                        &mut seen,
                                        &mut s.feed.remote_apps,
                                        paged.items,
                                    );
                                    s.feed.seen_keys = seen;

                                    let filter_snap = s.filter.clone();
                                    let is_live = s.feed.live_search;
                                    if matches!(nav.as_str(), "aur" | "flathub" | "forge" | "gitlab") {
                                        s.feed.cursor.has_more = has_next;
                                        s.feed.cursor.next_page += 1;
                                    } else {
                                        s.feed.cursor.advance_search_page(
                                            &filter_snap,
                                            is_live,
                                            supports_star_cursor,
                                            SEARCH_PER_PAGE,
                                            raw_count,
                                            min_stars,
                                            has_next,
                                        );
                                    }
                                    newly
                                };

                                let should_continue = added.is_empty()
                                    && s.feed.cursor.has_more
                                    && hop + 1 < MAX_EMPTY_HOPS;
                                if !should_continue {
                                    s.feed.loading_more = false;
                                }
                                let guest_hint = nav == "starred"
                                    && s.starred_apps.is_empty()
                                    && gh_c.current_token().is_none();
                                (added, should_continue, guest_hint)
                            };

                            if should_continue {
                                continue;
                            }

                            let st_ui = st_c.clone();
                            let ic_ui = ic_c.clone();
                            let rt_ui = rt_c.clone();
                            let w_ui = w_weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_ui.upgrade() {
                                    let s = st_ui.lock().unwrap();
                                    if s.feed.generation != feed_gen {
                                        return;
                                    }
                                    if matches!(s.filter.nav_section.as_str(), "aur" | "flathub") {
                                        // These providers rank results before pagination.
                                        let start = w.get_catalog_items().row_count();
                                        let mut missing = Vec::new();
                                        let batch = visible_added.iter().enumerate().map(|(i, app)| {
                                            let key = app.full_name().to_lowercase();
                                            let img = ic_ui.get_image(&key);
                                            if img.is_none() {
                                                let url = app.effective_avatar_url();
                                                if !url.is_empty() {
                                                    missing.push((key.clone(), url));
                                                }
                                            }
                                            to_ui_app_item(app, start + i, s.installed_map.get(&key), img)
                                        }).collect();
                                        let flags = snapshot_feed_flags(&s);
                                        drop(s);
                                        append_catalog_batch_ui(&w, batch, &flags, &ic_ui);
                                        ic_ui.prefetch(&rt_ui, w.as_weak(), missing);
                                    } else {
                                        // A new page may outrank cards already on screen.
                                        let snap = snapshot_catalog_ui(&s, Some(&ic_ui));
                                        drop(s);
                                        apply_catalog_snapshot_ui(&w, snap, Some((&ic_ui, &rt_ui)));
                                    }
                                    w.set_searching(false);
                                    w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                                    w.set_status_text("READY".into());
                                    if show_starred_guest_hint && !w.get_authenticated() {
                                        w.set_toast_message(
                                            "Войдите в GitHub в настройках, чтобы видеть ваши звёзды"
                                                .into(),
                                        );
                                    }
                                }
                            });
                            break;
                        }
                        Err(e) => {
                            let msg = format!("{e}");
                            {
                                let mut s = st_c.lock().unwrap();
                                if s.feed.generation != feed_gen {
                                    return;
                                }
                                s.feed.loading_more = false;
                                s.feed.load_error = Some(msg.clone());
                            }
                            let st_ui = st_c.clone();
                            let w_ui = w_weak.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(w) = w_ui.upgrade() {
                                    let flags = {
                                        let s = st_ui.lock().unwrap();
                                        if s.feed.generation != feed_gen {
                                            return;
                                        }
                                        snapshot_feed_flags(&s)
                                    };
                                    apply_feed_flags_ui(&w, &flags);
                                    w.set_searching(false);
                                    w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                                    w.set_status_text("LOAD ERROR".into());
                                    w.set_toast_message(msg.into());
                                }
                            });
                            break;
                        }
                    }
                }
            });
        }
    };

    // --- Wire UI Callbacks ---

    // Infinite scroll / Load more trigger
    {
        let load_more = load_next_page.clone();
        win.on_load_more(move || {
            load_more();
        });
    }

    // Sidebar toggle
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_toggle_sidebar(move || {
            if let Some(w) = w_weak.upgrade() {
                let next = !w.get_sidebar_collapsed();
                w.set_sidebar_collapsed(next);
                let mut s = st.lock().unwrap();
                s.config.ui.sidebar_collapsed = next;
                let _ = s.config.save();
            }
        });
    }

    // Navigation section switch
    {
        let db = db.clone();
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_select_nav(move |nav| {
            let nav_str = nav.to_string();
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                w.set_active_nav(nav.clone());
                if nav_str == "settings" {
                    w.set_detail_open(false);
                    return;
                }
                let (snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    if matches!(nav_str.as_str(), "aur" | "flathub")
                        && !matches!(s.filter.platform.as_str(), "all" | "linux")
                    {
                        s.filter.platform = "linux".into();
                        w.set_selected_platform("linux".into());
                    }
                    s.filter.nav_section = nav_str.clone();
                    if nav_str == "starred" {
                        s.reset_starred_feed();
                    } else {
                        s.reset_feed(false);
                    }
                    if nav_str == "new" && let Err(err) = s.sync_news(&db, true) {
                        w.set_toast_message(format!("Не удалось сохранить просмотр: {err}").into());
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = matches!(nav_str.as_str(), "starred" | "new")
                        || (s.feed.cursor.has_more && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD);
                    (snap, fetch)
                };
                w.set_detail_open(false);
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                should_fetch
            } else {
                false
            };

            if should_fetch {
                load_more();
            }
        });
    }

    // Platform filter
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_select_platform(move |plat| {
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                let was_settings = w.get_active_nav() == "settings";
                w.set_selected_platform(plat.clone());
                if was_settings {
                    w.set_active_nav("discover".into());
                }
                let (snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    s.filter.platform = plat.to_string();
                    if was_settings {
                        s.filter.nav_section = "discover".into();
                    }
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(false);
                    } else {
                        s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = s.filter.nav_section != "starred"
                        && s.feed.cursor.has_more
                        && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD;
                    (snap, fetch)
                };
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                should_fetch
            } else {
                false
            };
            if should_fetch {
                load_more();
            }
        });
    }

    // Category filter
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_select_category(move |cat| {
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                let was_settings = w.get_active_nav() == "settings";
                w.set_selected_category(cat.clone());
                if was_settings {
                    w.set_active_nav("discover".into());
                }
                let (snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    s.filter.category = cat.to_string();
                    if was_settings {
                        s.filter.nav_section = "discover".into();
                    }
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(false);
                    } else {
                        s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = s.filter.nav_section != "starred"
                        && s.feed.cursor.has_more
                        && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD;
                    (snap, fetch)
                };
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                should_fetch
            } else {
                false
            };
            if should_fetch {
                load_more();
            }
        });
    }

    // Grid / List switcher
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_set_view_mode(move |mode| {
            if let Some(w) = w_weak.upgrade() {
                w.set_view_mode(mode.clone());
                w.set_detail_open(false);
                let mut s = st.lock().unwrap();
                s.config.ui.view_mode = mode.to_string();
                let _ = s.config.save();
            }
        });
    }

    // Sort cycle
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let load_more = load_next_page.clone();
        let w_weak = win.as_weak();
        win.on_cycle_sort(move || {
            let should_fetch = if let Some(w) = w_weak.upgrade() {
                let (next_lbl, snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    let (next_id, next_lbl) = match s.filter.sort_by.as_str() {
                        "popular" => ("stars", "STARS"),
                        "stars" => ("updated", "UPDATED"),
                        _ => ("popular", "TOP"),
                    };
                    s.filter.sort_by = next_id.into();
                    let keep_live = s.feed.live_search && !s.filter.query.trim().is_empty();
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(keep_live);
                    } else {
                        s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic));
                    let fetch = keep_live
                        || (s.filter.nav_section != "starred"
                            && s.feed.cursor.has_more
                            && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD);
                    (next_lbl, snap, fetch)
                };
                w.set_sort_label(next_lbl.into());
                apply_catalog_snapshot_ui(&w, snap, Some((&ic, &rt_c)));
                should_fetch
            } else {
                false
            };
            if should_fetch {
                load_more();
            }
        });
    }

    // Debounced local filter on typing (110ms) to avoid rebuilding the grid on every keystroke
    let search_debounce_seq = Arc::new(AtomicU64::new(0));
    {
        let st = state.clone();
        let ic = icon_loader.clone();
        let rt_c = rt.clone();
        let seq_c = search_debounce_seq.clone();
        let w_weak = win.as_weak();
        win.on_search_edited(move |q| {
            let my_seq = seq_c.fetch_add(1, Ordering::SeqCst) + 1;
            let q_str = q.to_string();
            let st_in = st.clone();
            let ic_in = ic.clone();
            let rt_in = rt_c.clone();
            let seq_in = seq_c.clone();
            let w_in = w_weak.clone();
            rt_c.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(110)).await;
                if seq_in.load(Ordering::SeqCst) != my_seq {
                    return;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if seq_in.load(Ordering::SeqCst) != my_seq {
                        return;
                    }
                    let Some(w) = w_in.upgrade() else {
                        return;
                    };
                    let snap = {
                        let mut s = st_in.lock().unwrap();
                        s.filter.query = q_str;
                        if s.filter.nav_section != "starred" {
                            s.reset_feed(false);
                        } else {
                            s.feed.scroll_reset_seq = s.feed.scroll_reset_seq.wrapping_add(1);
                        }
                        snapshot_catalog_ui(&s, Some(&ic_in))
                    };
                    apply_catalog_snapshot_ui(&w, snap, Some((&ic_in, &rt_in)));
                    if w.get_active_nav() == "flathub" || (w.get_active_nav() == "aur" && w.get_search_query().trim().is_empty()) {
                        w.invoke_load_more();
                    }
                });
            });
        });
    }

    // Live GitHub API search (or direct owner/repo open) on Enter
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let seq_c = search_debounce_seq.clone();
        let w_weak = win.as_weak();
        let loader = load_app_detail.clone();
        let load_more = load_next_page.clone();

        win.on_search_submitted(move |q| {
            // Cancel any pending local-filter debounce so Enter wins cleanly
            seq_c.fetch_add(1, Ordering::SeqCst);
            let query = q.trim().to_string();
            if query.is_empty() {
                let (snap, should_fetch) = {
                    let mut s = st.lock().unwrap();
                    s.filter.query.clear();
                    if s.filter.nav_section != "starred" {
                        s.reset_feed(false);
                    }
                    let snap = snapshot_catalog_ui(&s, Some(&ic_c));
                    let fetch = s.filter.nav_section != "starred"
                        && s.feed.cursor.has_more
                        && snap.items.len() < SHORT_FEED_PREFETCH_THRESHOLD;
                    (snap, fetch)
                };
                if let Some(w) = w_weak.upgrade() {
                    apply_catalog_snapshot_ui(&w, snap, Some((&ic_c, &rt_c)));
                }
                if should_fetch {
                    load_more();
                }
                return;
            }

            if !matches!(st.lock().unwrap().filter.nav_section.as_str(), "aur" | "flathub" | "forge" | "gitlab")
                && let Some((owner, repo)) = GitHubClient::parse_repo_input(&query) {
                let feed_gen = {
                    let mut s = st.lock().unwrap();
                    s.filter.query = query.clone();
                    s.reset_feed(true);
                    s.feed.cursor.has_more = false;
                    s.feed.generation
                };
                if let Some(w) = w_weak.upgrade() {
                    w.set_searching(true);
                    w.set_status_text("LOADING REPO…".into());
                }
                let gh_inner = gh_c.clone();
                let st_inner = st.clone();
                let ic_inner = ic_c.clone();
                let rt_inner = rt_c.clone();
                let w_inner = w_weak.clone();
                let loader_c = loader.clone();
                rt_c.spawn(async move {
                    let res = gh_inner.fetch_repository(&owner, &repo).await;
                    let (rem, lim) = gh_inner.rate_limit();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_inner.upgrade() {
                            w.set_searching(false);
                            w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                            match res {
                                Ok(app) => {
                                    let full = app.full_name();
                                    let snap = {
                                        let mut s = st_inner.lock().unwrap();
                                        if s.feed.generation != feed_gen {
                                            return;
                                        }
                                        s.feed.remote_apps = vec![app];
                                        s.feed.cursor.has_more = false;
                                        snapshot_catalog_ui(&s, Some(&ic_inner))
                                    };
                                    apply_catalog_snapshot_ui(
                                        &w,
                                        snap,
                                        Some((&ic_inner, &rt_inner)),
                                    );
                                    w.set_status_text("READY".into());
                                    loader_c(full);
                                }
                                Err(e) => {
                                    w.set_status_text("SEARCH ERROR".into());
                                    w.set_toast_message(format!("{e}").into());
                                }
                            }
                        }
                    });
                });
                return;
            }

            let (switch_to_discover, snap) = {
                let mut s = st.lock().unwrap();
                s.filter.query = query;
                let switch = s.filter.nav_section == "installed" || s.filter.nav_section == "starred";
                if switch {
                    s.filter.nav_section = "discover".into();
                }
                s.reset_feed(true);
                (switch, snapshot_catalog_ui(&s, Some(&ic_c)))
            };
            if let Some(w) = w_weak.upgrade() {
                if switch_to_discover {
                    w.set_active_nav("discover".into());
                }
                w.set_searching(true);
                apply_catalog_snapshot_ui(&w, snap, Some((&ic_c, &rt_c)));
            }
            load_more();
        });
    }

    // Select app -> collapse to 1-column rail + open detail
    {
        let loader = load_app_detail.clone();
        win.on_app_selected(move |full_name| {
            loader(full_name.to_string());
        });
    }

    // Quick action in Compact List row
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let loader = load_app_detail.clone();
        let w_weak = win.as_weak();
        win.on_app_quick_action(move |full_name| {
            let key = full_name.to_string();
            let is_inst = st
                .lock()
                .unwrap()
                .installed_map
                .contains_key(&key.to_lowercase());
            if is_inst {
                if let Err(e) = inst_c.launch_installed(&key)
                    && let Some(w) = w_weak.upgrade()
                {
                    w.set_toast_message(format!("{e}").into());
                }
            } else {
                loader(key);
            }
        });
    }

    // Close detail -> restore wide Grid / List
    {
        let w_weak = win.as_weak();
        win.on_close_detail(move || {
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_open(false);
            }
        });
    }

    // GitHub Star toggle
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_toggle_star(move || {
            let (owner, repo, target_star) = {
                let s = st.lock().unwrap();
                let Some(ref app) = s.current_app else {
                    return;
                };
                if matches!(app.owner.as_str(), FLATHUB | AUR) { return; }
                let cur_starred = w_weak
                    .upgrade()
                    .map(|w| w.get_detail_starred())
                    .unwrap_or(false);
                (app.owner.clone(), app.repo.clone(), !cur_starred)
            };
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_star_busy(true);
            }
            let target_full = format!("{owner}/{repo}");
            let gh_inner = gh_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = if owner.contains('/') {
                    match Forge::for_owner(&owner) {
                        Ok(forge) => forge.set_starred(&owner, &repo, target_star).await,
                        Err(err) => Err(err),
                    }
                } else {
                    gh_inner.set_starred(&owner, &repo, target_star).await
                };
                let (rem, lim) = gh_inner.rate_limit();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        let same_card = w
                            .get_selected_full_name()
                            .as_str()
                            .eq_ignore_ascii_case(&target_full);
                        if same_card {
                            w.set_detail_star_busy(false);
                        }
                        w.set_rate_limit_text(format!("GH API {rem}/{lim}").into());
                        match res {
                            Ok(()) => {
                                if same_card {
                                    w.set_detail_starred(target_star);
                                }
                                w.set_toast_message(
                                    if target_star {
                                        format!("★ Звезда поставлена на {owner}/{repo}")
                                    } else {
                                        format!("☆ Звезда снята с {owner}/{repo}")
                                    }
                                    .into(),
                                );
                            }
                            Err(e) => {
                                w.set_toast_message(format!("{e}").into());
                            }
                        }
                    }
                });
            });
        });
    }

    // Open GitHub in browser
    {
        let st = state.clone();
        win.on_open_github(move || {
            if let Some(ref app) = st.lock().unwrap().current_app {
                if app.owner == AUR {
                    open_external_url(&format!("https://aur.archlinux.org/packages/{}", app.repo));
                } else if app.owner == FLATHUB {
                    open_external_url(&format!("https://flathub.org/apps/{}", app.repo));
                } else if app.owner.contains('/') {
                    open_external_url(&format!("https://{}/{}", app.owner, app.repo));
                } else {
                    open_external_url(&format!("https://github.com/{}/{}", app.owner, app.repo));
                }
            }
        });
    }

    // Channel / Version / Asset selectors
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_set_channel(move |ch| {
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_channel(ch.clone());
                let mut s = st.lock().unwrap();
                s.channel = ch.to_string();
                s.selected_release_idx = 0;
                refresh_releases_ui(&w, &mut s, &imgs);
            }
        });
    }
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_version_changed(move |idx| {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.selected_release_idx = idx.max(0) as usize;
                refresh_selected_release_assets(&w, &mut s, &imgs);
            }
        });
    }
    {
        let st = state.clone();
        let w_weak = win.as_weak();
        win.on_asset_changed(move |idx| {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.selected_asset_idx = idx.max(0) as usize;
                update_selected_asset_cta(&w, &s);
            }
        });
    }
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_toggle_all_platforms(move || {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.show_all_platforms = !s.show_all_platforms;
                refresh_selected_release_assets(&w, &mut s, &imgs);
            }
        });
    }

    // Install selected release asset
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let db_c = db.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();

        win.on_install_clicked(move || {
            let package = st.lock().unwrap().current_app.as_ref()
                .filter(|app| app.owner == AUR).map(|app| app.repo.clone());
            if let Some(name) = package {
                if let Some(w) = w_weak.upgrade() && w.get_aur_enabled() {
                    match aur::handoff(&name) {
                        Ok(()) => {
                            w.set_aur_enabled(false);
                            w.set_detail_install_label("В ТЕРМИНАЛЕ".into());
                            w.set_toast_message("После завершения нажмите «Проверить версию»".into());
                        }
                        Err(err) => w.set_toast_message(err.to_string().into()),
                    }
                }
                return;
            }
            let (app, version, ranked, cfg, op_id, cancel) = {
                let mut s = st.lock().unwrap();
                let Some(app) = s.current_app.clone() else {
                    return;
                };
                let Some(rel) = s.filtered_releases.get(s.selected_release_idx).cloned() else {
                    return;
                };
                let Some(ranked) = s.ranked_assets.get(s.selected_asset_idx).cloned() else {
                    return;
                };
                let Some((op_id, cancel)) = s.start_install(app.full_name()) else {
                    drop(s);
                    if let Some(w) = w_weak.upgrade() {
                        w.set_toast_message(
                            "Уже идёт установка/скачивание — дождитесь завершения или отмените".into(),
                        );
                    }
                    return;
                };
                (
                    app,
                    rel.tag_name,
                    ranked,
                    s.config.install.clone(),
                    op_id,
                    cancel,
                )
            };

            let target_full = app.full_name();
            let managed = is_direct_managed_install(&ranked);
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_installing(true);
                w.set_detail_install_progress(0.0);
                w.set_detail_install_stage("ПОДГОТОВКА…".into());
                let st_verb = if managed { "INSTALLING" } else { "DOWNLOADING" };
                w.set_status_text(format!("{st_verb} {}", app.name).into());
            }

            let inst_inner = inst_c.clone();
            let db_inner = db_c.clone();
            let st_inner = st.clone();
            let ic_inner = ic_c.clone();
            let rt_inner = rt_c.clone();
            let w_inner = w_weak.clone();

            rt_c.spawn(async move {
                let w_prog = w_inner.clone();
                let st_prog = st_inner.clone();
                let target_prog = target_full.clone();
                let progress_cb = move |p: gitshelf::installer::InstallProgress| {
                    let frac = if p.total > 0 {
                        (p.downloaded as f32 / p.total as f32).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let stage = p.stage.clone();
                    let still_on_card = st_prog
                        .lock()
                        .unwrap()
                        .update_install_progress(op_id, frac, &stage);
                    if !still_on_card {
                        return;
                    }
                    let w_p = w_prog.clone();
                    let t_full = target_prog.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_p.upgrade()
                            && w.get_selected_full_name()
                                .as_str()
                                .eq_ignore_ascii_case(&t_full)
                        {
                            w.set_detail_install_progress(frac);
                            w.set_detail_install_stage(stage.into());
                        }
                    });
                };

                if !ranked.compatible_linux {
                    let res = inst_inner
                        .download_asset_to_downloads(&ranked, cancel, progress_cb)
                        .await;
                    st_inner.lock().unwrap().finish_install(op_id);
                    let t_full = target_full.clone();
                    let app_name = app.name.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_inner.upgrade() {
                            if w.get_selected_full_name()
                                .as_str()
                                .eq_ignore_ascii_case(&t_full)
                            {
                                w.set_detail_installing(false);
                            }
                            w.set_status_text("READY".into());
                            match res {
                                Ok(path) => {
                                    w.set_toast_message(
                                        format!("Скачано {app_name} → {}", path.display()).into(),
                                    );
                                }
                                Err(e) => {
                                    w.set_toast_message(
                                        format!("Ошибка скачивания {app_name}: {e}").into(),
                                    );
                                }
                            }
                        }
                    });
                    return;
                }

                let res = inst_inner
                    .install_asset(&app, &version, &ranked, &cfg, cancel, progress_cb)
                    .await;

                {
                    let mut s = st_inner.lock().unwrap();
                    if let Ok(list) = db_inner.list_installed() {
                        s.installed_map = list
                            .into_iter()
                            .map(|a| (a.full_name.to_lowercase(), a))
                            .collect();
                    }
                    s.finish_install(op_id);
                }

                let st_ui = st_inner.clone();
                let ic_ui = ic_inner.clone();
                let rt_ui = rt_inner.clone();
                let t_full = target_full.clone();
                let app_name = app.name.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        let same_card = w
                            .get_selected_full_name()
                            .as_str()
                            .eq_ignore_ascii_case(&t_full);
                        if same_card {
                            w.set_detail_installing(false);
                        }
                        w.set_status_text("READY".into());
                        refresh_catalog_badges_from_state(&w, &st_ui, &ic_ui, &rt_ui);
                        match res {
                            Ok(InstallOutcome::Installed(installed)) => {
                                if same_card {
                                    w.set_detail_installed(true);
                                    w.set_detail_has_update(false);
                                    w.set_detail_installed_version(
                                        installed.version.clone().into(),
                                    );
                                }
                                w.set_toast_message(
                                    format!(
                                        "Установлено {} {} → {}",
                                        installed.name, installed.version, installed.exec_path
                                    )
                                    .into(),
                                );
                            }
                            Ok(InstallOutcome::DownloadedWithHint { path, hint_cmd }) => {
                                copy_to_clipboard(&hint_cmd);
                                w.set_toast_message(
                                    format!(
                                        "Скачано → {} · Команда скопирована: {hint_cmd}",
                                        path.display()
                                    )
                                    .into(),
                                );
                            }
                            Err(e) => {
                                w.set_toast_message(
                                    format!("Ошибка установки {app_name}: {e}").into(),
                                );
                            }
                        }
                    }
                });
            });
        });
    }

    // Cancel install (only cancels if the currently opened app owns the active operation)
    {
        let st = state.clone();
        win.on_cancel_install_clicked(move || {
            let s = st.lock().unwrap();
            if let Some(ref cur) = s.current_app
                && let Some(ai) = s.active_install_for(&cur.full_name())
            {
                ai.cancel.cancel();
            }
        });
    }

    // Launch installed
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let w_weak = win.as_weak();
        win.on_launch_clicked(move || {
            if let Some(ref app) = st.lock().unwrap().current_app
                && let Err(e) = inst_c.launch_installed(&app.full_name())
                && let Some(w) = w_weak.upgrade()
            {
                w.set_toast_message(format!("{e}").into());
            }
        });
    }

    // Uninstall installed
    {
        let st = state.clone();
        let inst_c = installer.clone();
        let db_c = db.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_uninstall_clicked(move || {
            let Some(app) = st.lock().unwrap().current_app.clone() else {
                return;
            };
            match inst_c.uninstall(&app.full_name()) {
                Ok(()) => {
                    if let Ok(list) = db_c.list_installed() {
                        st.lock().unwrap().installed_map = list
                            .into_iter()
                            .map(|a| (a.full_name.to_lowercase(), a))
                            .collect();
                    }
                    if let Some(w) = w_weak.upgrade() {
                        w.set_detail_installed(false);
                        w.set_detail_has_update(false);
                        w.set_detail_installed_version("".into());
                        refresh_catalog_badges_from_state(&w, &st, &ic_c, &rt_c);
                        w.set_toast_message(format!("Удалено: {}", app.name).into());
                    }
                }
                Err(e) => {
                    if let Some(w) = w_weak.upgrade() {
                        w.set_toast_message(format!("Ошибка удаления: {e}").into());
                    }
                }
            }
        });
    }

    // README tab switching (Overview | Changelog | Full README)
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_set_readme_tab(move |tab| {
            if let Some(w) = w_weak.upgrade() {
                let (blocks, is_light) = {
                    let mut s = st.lock().unwrap();
                    s.readme_tab = tab.to_string();
                    s.readme_expanded_all = false;
                    s.translated = false;
                    s.translated_blocks = None;
                    (s.active_raw_blocks().to_vec(), s.is_light_theme)
                };
                w.set_detail_readme_tab(tab);
                w.set_detail_translated(false);
                apply_readme_blocks_ui(&w, &blocks, is_light, false, &imgs);
            }
        });
    }

    // Expand full README when progressive rendering truncated > INITIAL_README_BLOCKS_LIMIT blocks
    {
        let st = state.clone();
        let imgs = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_expand_all_readme(move || {
            if let Some(w) = w_weak.upgrade() {
                let (blocks, is_light) = {
                    let mut s = st.lock().unwrap();
                    s.readme_expanded_all = true;
                    let b = if s.translated {
                        s.translated_blocks
                            .clone()
                            .unwrap_or_else(|| s.active_raw_blocks().to_vec())
                    } else {
                        s.active_raw_blocks().to_vec()
                    };
                    (b, s.is_light_theme)
                };
                apply_readme_blocks_ui(&w, &blocks, is_light, true, &imgs);
            }
        });
    }

    // Toggle Translate / Original on README
    {
        let st = state.clone();
        let tr_c = translator.clone();
        let imgs = readme_images.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();

        win.on_toggle_translate(move || {
            let (already_tr, raw_blocks, target_app, target_tab, key, cfg) = {
                let mut s = st.lock().unwrap();
                if s.translated {
                    s.translated = false;
                    let orig = s.active_raw_blocks().to_vec();
                    let is_light = s.is_light_theme;
                    let expanded = s.readme_expanded_all;
                    drop(s);
                    if let Some(w) = w_weak.upgrade() {
                        w.set_detail_translated(false);
                        apply_readme_blocks_ui(&w, &orig, is_light, expanded, &imgs);
                    }
                    return;
                }
                let app_name = s
                    .current_app
                    .as_ref()
                    .map(|a| a.full_name())
                    .unwrap_or_default();
                let tab_name = s.readme_tab.clone();
                let key = format!("{app_name}:{tab_name}");
                (
                    s.translated,
                    s.active_raw_blocks().to_vec(),
                    app_name,
                    tab_name,
                    key,
                    s.config.translation.clone(),
                )
            };
            if already_tr {
                return;
            }
            if cfg.provider == TranslateProviderKind::Disabled {
                if let Some(w) = w_weak.upgrade() {
                    w.set_toast_message("Выберите провайдер перевода в настройках".into());
                }
                return;
            }
            if let Some(w) = w_weak.upgrade() {
                w.set_detail_translating(true);
            }
            let tr_inner = tr_c.clone();
            let st_inner = st.clone();
            let imgs_inner = imgs.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = tr_inner.translate_blocks(&key, &raw_blocks, &cfg).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        let same_card = w
                            .get_selected_full_name()
                            .as_str()
                            .eq_ignore_ascii_case(&target_app);
                        if same_card {
                            w.set_detail_translating(false);
                        }
                        match res {
                            Ok(blocks) => {
                                let should_apply = {
                                    let mut s = st_inner.lock().unwrap();
                                    let matches_state = s
                                        .current_app
                                        .as_ref()
                                        .map(|a| a.full_name().eq_ignore_ascii_case(&target_app))
                                        .unwrap_or(false)
                                        && s.readme_tab == target_tab;
                                    if matches_state {
                                        s.translated = true;
                                        s.translated_blocks = Some(blocks.clone());
                                        Some((s.is_light_theme, s.readme_expanded_all))
                                    } else {
                                        None
                                    }
                                };
                                if let Some((is_light, expanded)) = should_apply {
                                    w.set_detail_translated(true);
                                    apply_readme_blocks_ui(&w, &blocks, is_light, expanded, &imgs_inner);
                                }
                            }
                            Err(e) => {
                                w.set_toast_message(format!("Ошибка перевода: {e}").into());
                            }
                        }
                    }
                });
            });
        });
    }

    // Copy code & open URL
    {
        let w_weak = win.as_weak();
        win.on_copy_code(move |code| {
            copy_to_clipboard(&code);
            if let Some(w) = w_weak.upgrade() {
                w.set_toast_message("Скопировано в буфер обмена".into());
            }
        });
    }
    win.on_open_url(move |u| open_external_url(&u));

    // Check updates button
    {
        let gh_c = gh.clone();
        let db_c = db.clone();
        let st_c = state.clone();
        let ic_c = icon_loader.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_check_updates(move || {
            refresh_news();
            if let Some(w) = w_weak.upgrade() {
                w.set_status_text("CHECKING UPDATES…".into());
            }
            let gh_inner = gh_c.clone();
            let db_inner = db_c.clone();
            let st_inner = st_c.clone();
            let ic_inner = ic_c.clone();
            let rt_inner = rt_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = gh_inner.check_updates_for_installed().await;
                if let Ok(list) = db_inner.list_installed() {
                    st_inner.lock().unwrap().installed_map = list
                        .into_iter()
                        .map(|a| (a.full_name.to_lowercase(), a))
                        .collect();
                }
                let st2 = st_inner.clone();
                let ic2 = ic_inner.clone();
                let rt2 = rt_inner.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        w.set_status_text("READY".into());
                        refresh_catalog_badges_from_state(&w, &st2, &ic2, &rt2);
                        match res {
                            Ok(0) => w.set_toast_message("Все установленные приложения актуальны".into()),
                            Ok(n) => w.set_toast_message(format!("Найдено обновлений: {n}").into()),
                            Err(e) => w.set_toast_message(format!("Ошибка проверки: {e}").into()),
                        }
                    }
                });
            });
        });
    }

    // --- Settings Callbacks ---
    {
        let state = state.clone();
        let weak = win.as_weak();
        win.on_change_touchpad_speed(move |percent| {
            let Some(w) = weak.upgrade() else { return };
            let mut s = state.lock().unwrap();
            let mut cfg = s.config.clone();
            cfg.ui.touchpad_speed = percent.clamp(40, 300);
            if let Err(err) = cfg.save() {
                w.set_toast_message(format!("Ошибка сохранения: {err}").into());
                return;
            }
            speed.set(cfg.ui.touchpad_speed);
            w.set_touchpad_speed(cfg.ui.touchpad_speed);
            s.config = cfg;
        });
    }
    {
        let state = state.clone();
        let weak = win.as_weak();
        win.on_apply_forge_host(move |input| {
            let Some(w) = weak.upgrade() else { return };
            let result = Forge::normalize_host(&input).and_then(|host| {
                let mut s = state.lock().unwrap();
                let mut cfg = s.config.clone();
                cfg.forge_host = host.clone();
                cfg.save()?;
                s.config = cfg;
                Ok(host)
            });
            match result {
                Ok(host) => {
                    w.set_forge_host(host.into());
                    w.invoke_select_nav("forge".into());
                }
                Err(err) => w.set_toast_message(format!("Ошибка сервера: {err}").into()),
            }
        });
    }
    {
        let st = state.clone();
        let db_c = db.clone();
        let w_weak = win.as_weak();
        win.on_select_provider(move |prov_id| {
            if let Some(w) = w_weak.upgrade() {
                let kind = TranslateProviderKind::from_id(&prov_id);
                w.set_set_tr_provider(kind.as_id().into());
                w.set_set_tr_endpoint(kind.default_endpoint().into());
                let mut s = st.lock().unwrap();
                s.config.translation.provider = kind.clone();
                s.config.translation.endpoint = kind.default_endpoint().into();
                let _ = s.config.save();
                sync_settings_to_ui(&w, &s.config, &db_c);
            }
        });
    }

    {
        let st = state.clone();
        let db_c = db.clone();
        let w_weak = win.as_weak();
        win.on_save_settings(move || {
            if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.config.translation.provider =
                    TranslateProviderKind::from_id(&w.get_set_tr_provider());
                s.config.translation.api_key = w.get_set_tr_api_key().to_string();
                s.config.translation.target_lang = w.get_set_tr_target_lang().to_string();
                s.config.translation.endpoint = w.get_set_tr_endpoint().to_string();
                s.config.translation.model = w.get_set_tr_model().to_string();
                s.config.translation.auto_translate = w.get_set_tr_auto();
                s.config.translation.protect_code_blocks = w.get_set_tr_protect_code();
                s.config.github_client_id = w.get_set_gh_client_id().to_string();
                s.config.install.create_desktop_entry = w.get_set_inst_desktop();
                s.config.install.symlink_cli_binaries = w.get_set_inst_symlink();
                s.config.install.hide_foreign_linux_pkgs = w.get_set_inst_hide_foreign();
                let _ = s.config.save();
                sync_settings_to_ui(&w, &s.config, &db_c);
                w.set_toast_message("Настройки сохранены (chmod 0600)".into());
            }
        });
    }

    {
        let st = state.clone();
        let tr_c = translator.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_test_translator(move || {
            let cfg = if let Some(w) = w_weak.upgrade() {
                let mut s = st.lock().unwrap();
                s.config.translation.provider =
                    TranslateProviderKind::from_id(&w.get_set_tr_provider());
                s.config.translation.api_key = w.get_set_tr_api_key().to_string();
                s.config.translation.target_lang = w.get_set_tr_target_lang().to_string();
                s.config.translation.endpoint = w.get_set_tr_endpoint().to_string();
                s.config.translation.model = w.get_set_tr_model().to_string();
                let _ = s.config.save();
                w.set_set_tr_test_result("Тестирование…".into());
                s.config.translation.clone()
            } else {
                return;
            };
            let tr_inner = tr_c.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = tr_inner.test_connection(&cfg).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(sample) => w.set_set_tr_test_result(format!("✓ {sample}").into()),
                            Err(e) => w.set_set_tr_test_result(format!("✕ {e}").into()),
                        }
                    }
                });
            });
        });
    }

    // 1-click GitHub login via `gh auth token`
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_import_gh_cli(move || {
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = match GitHubClient::import_from_gh_cli().await {
                    Ok(tok) => {
                        gh_inner.set_token(Some(tok.clone()));
                        match gh_inner.fetch_profile().await {
                            Ok(prof) => {
                                let mut s = st_inner.lock().unwrap();
                                s.config.github_token = tok;
                                s.feed.load_error = None;
                                let _ = s.config.save();
                                Ok(prof)
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Err(e) => Err(e),
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(prof) => {
                                let init: String = prof.login.chars().take(2).collect::<String>().to_uppercase();
                                w.set_authenticated(true);
                                w.set_profile_login(prof.login.clone().into());
                                w.set_profile_initials(init.into());
                                w.set_rate_limit_text(
                                    format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit).into(),
                                );
                                w.set_toast_message(format!("Вход выполнен: @{}", prof.login).into());
                            }
                            Err(e) => w.set_toast_message(format!("{e}").into()),
                        }
                    }
                });
            });
        });
    }

    // Verify manual GitHub PAT
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_verify_gh_token(move || {
            let token = w_weak
                .upgrade()
                .map(|w| w.get_set_gh_token().to_string())
                .unwrap_or_default();
            gh_c.set_token(Some(token.clone()));
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                let res = gh_inner.fetch_profile().await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = w_inner.upgrade() {
                        match res {
                            Ok(prof) if prof.authenticated => {
                                let mut s = st_inner.lock().unwrap();
                                s.config.github_token = token;
                                s.feed.load_error = None;
                                let _ = s.config.save();
                                let init: String = prof.login.chars().take(2).collect::<String>().to_uppercase();
                                w.set_authenticated(true);
                                w.set_profile_login(prof.login.clone().into());
                                w.set_profile_initials(init.into());
                                w.set_rate_limit_text(
                                    format!("GH API {}/{}", prof.rate_remaining, prof.rate_limit).into(),
                                );
                                w.set_toast_message(format!("Токен подтверждён: @{}", prof.login).into());
                            }
                            Ok(_) => w.set_toast_message("Токен пустой".into()),
                            Err(e) => w.set_toast_message(format!("{e}").into()),
                        }
                    }
                });
            });
        });
    }

    // GitHub OAuth Device Flow
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let rt_c = rt.clone();
        let w_weak = win.as_weak();
        win.on_start_device_flow(move || {
            let client_id = {
                let mut s = st.lock().unwrap();
                if let Some(w) = w_weak.upgrade() {
                    s.config.github_client_id = w.get_set_gh_client_id().to_string();
                    let _ = s.config.save();
                }
                s.config.effective_client_id()
            };
            let Some(cid) = client_id else {
                if let Some(w) = w_weak.upgrade() {
                    w.set_toast_message(
                        "Укажите OAuth Client ID (или войдите в 1 клик через GH CLI)".into(),
                    );
                }
                return;
            };
            let gh_inner = gh_c.clone();
            let st_inner = st.clone();
            let w_inner = w_weak.clone();
            rt_c.spawn(async move {
                match gh_inner.start_device_flow(&cid).await {
                    Ok(flow) => {
                        st_inner.lock().unwrap().device_verification_uri =
                            flow.verification_uri.clone();
                        let code = flow.user_code.clone();
                        let uri = flow.verification_uri.clone();
                        let w1 = w_inner.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w1.upgrade() {
                                w.set_set_device_code(code.into());
                                w.set_set_device_uri(uri.into());
                            }
                        });
                        // Poll until authorized or expired
                        let interval = flow.interval.max(5);
                        let max_polls = (flow.expires_in / interval).min(60);
                        for _ in 0..max_polls {
                            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
                            match gh_inner.poll_device_token(&cid, &flow.device_code).await {
                                Ok(Some(tok)) => {
                                    gh_inner.set_token(Some(tok.clone()));
                                    if let Ok(prof) = gh_inner.fetch_profile().await {
                                        let mut s = st_inner.lock().unwrap();
                                        s.config.github_token = tok;
                                        let _ = s.config.save();
                                        let w2 = w_inner.clone();
                                        let _ = slint::invoke_from_event_loop(move || {
                                            if let Some(w) = w2.upgrade() {
                                                let init: String = prof.login.chars().take(2).collect::<String>().to_uppercase();
                                                w.set_authenticated(true);
                                                w.set_profile_login(prof.login.clone().into());
                                                w.set_profile_initials(init.into());
                                                w.set_set_device_code("".into());
                                                w.set_toast_message(format!("Device Flow успешен: @{}", prof.login).into());
                                            }
                                        });
                                    }
                                    break;
                                }
                                Ok(None) => continue,
                                Err(e) => {
                                    let msg = format!("{e}");
                                    let w2 = w_inner.clone();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(w) = w2.upgrade() {
                                            w.set_set_device_code("".into());
                                            w.set_toast_message(msg.into());
                                        }
                                    });
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let msg = format!("{e}");
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(w) = w_inner.upgrade() {
                                w.set_toast_message(msg.into());
                            }
                        });
                    }
                }
            });
        });
    }

    {
        let st = state.clone();
        win.on_open_device_url(move || {
            let uri = st.lock().unwrap().device_verification_uri.clone();
            if !uri.is_empty() {
                open_external_url(&uri);
            }
        });
    }

    // Logout GitHub
    {
        let st = state.clone();
        let gh_c = gh.clone();
        let w_weak = win.as_weak();
        win.on_logout_gh(move || {
            gh_c.set_token(None);
            {
                let mut s = st.lock().unwrap();
                s.config.github_token.clear();
                let _ = s.config.save();
            }
            if let Some(w) = w_weak.upgrade() {
                w.set_authenticated(false);
                w.set_profile_login("Гость".into());
                w.set_profile_initials("GH".into());
                w.set_set_gh_token("".into());
                w.set_rate_limit_text("GH API 60/60".into());
                w.set_toast_message("Выход из GitHub выполнен".into());
            }
        });
    }

    // Clear SQLite cache
    {
        let db_c = db.clone();
        let ic_c = icon_loader.clone();
        let rm_c = readme_images.clone();
        let w_weak = win.as_weak();
        win.on_clear_cache(move || {
            let _ = db_c.clear_caches();
            ic_c.clear_memory();
            rm_c.clear_memory();
            if let Some(w) = w_weak.upgrade() {
                w.set_set_cache_size(format_bytes(db_c.cache_size_bytes()).into());
                w.set_toast_message("Кэш очищен (установленные приложения сохранены)".into());
            }
        });
    }

    // Dismiss toast
    {
        let w_weak = win.as_weak();
        win.on_dismiss_toast(move || {
            if let Some(w) = w_weak.upgrade() {
                w.set_toast_message("".into());
            }
        });
    }

    win.run()?;
    Ok(())
}

#[cfg(test)]
mod engine_tests {
    use super::*;

    #[test]
    fn install_state_isolates_progress_when_switching_cards() {
        let mut st = AppState::new(AppConfig::default(), Vec::new(), false);
        let app_a = st.seed_apps[0].clone();
        let app_b = st.seed_apps[1].clone();
        let full_a = app_a.full_name();
        let full_b = app_b.full_name();

        st.current_app = Some(app_a.clone());
        let (op_id, cancel) = st.start_install(full_a.clone()).expect("starts install A");

        // Concurrent install blocked while A is active
        assert!(st.start_install(full_b.clone()).is_none());

        // While viewing A, progress updates apply to active card
        assert!(st.update_install_progress(op_id, 0.35, "СКАЧИВАНИЕ…"));
        assert!(st.active_install_for(&full_a).is_some());
        assert!(st.active_install_for(&full_b).is_none());

        // Switch to card B: progress for A is stored in state, NOT applied to card B UI
        st.current_app = Some(app_b);
        assert!(!st.update_install_progress(op_id, 0.70, "УСТАНОВКА…"));
        assert!(st.active_install_for(&full_b).is_none());

        // Switch back to card A: latest progress (0.70) is intact and visible again
        st.current_app = Some(app_a);
        let restored = st.active_install_for(&full_a).expect("A still active");
        assert!((restored.progress - 0.70).abs() < 0.001);
        assert_eq!(restored.stage, "УСТАНОВКА…");
        assert!(!cancel.is_cancelled());

        // Stale op_id does not clear active install
        st.finish_install(op_id + 99);
        assert!(st.active_install.is_some());

        // Matching op_id clears active install cleanly
        st.finish_install(op_id);
        assert!(st.active_install.is_none());
    }

    #[test]
    fn icon_mem_cache_evicts_oldest_at_cap() {
        let mut cache = IconMemCache::new();
        let dummy = DecodedRgba {
            width: 1,
            height: 1,
            bytes: vec![255, 255, 255, 255],
        };
        for i in 0..(MAX_MEM_ICONS + 25) {
            cache.insert(format!("owner/app-{i}"), dummy.clone());
        }
        assert_eq!(cache.map.len(), MAX_MEM_ICONS);
        assert!(!cache.map.contains_key("owner/app-0"));
        assert!(cache.map.contains_key(&format!("owner/app-{}", MAX_MEM_ICONS + 24)));
    }

    #[test]
    fn switching_sources_resets_results_and_cursor() {
        let mut state = AppState::new(AppConfig::default(), vec![], false);
        state.filter.nav_section = "flathub".into();
        state.reset_feed(false);
        assert!(state.visible_apps().is_empty());
        assert!(state.feed.cursor.has_more);
        let generation = state.feed.generation;
        state.feed.cursor.next_page = 5;
        state.filter.nav_section = "discover".into();
        state.reset_feed(false);
        assert_ne!(generation,state.feed.generation);
        assert_eq!(state.feed.cursor.next_page, 1);
        assert!(!state.visible_apps().is_empty());
    }

    #[test]
    fn news_badge_survives_restart_and_only_counts_unseen_apps() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("news.db");
        let start = |db: &StoreDb| {
            let mut s = AppState::new(AppConfig::default(), vec![], false);
            db.record_news(&s.seed_apps, NewsBatch::Seed).unwrap();
            s.sync_news(db, false).unwrap();
            s
        };
        let visit = |s: &mut AppState, db: &StoreDb| {
            s.filter.nav_section = "new".into();
            s.reset_feed(false);
            s.sync_news(db, true).unwrap();
            assert_eq!(snapshot_catalog_ui(s, None).new_count, 0);
        };
        let db = StoreDb::open(&path).unwrap();
        let mut state = start(&db);
        let initial_count = state.seed_apps.iter().filter(|a| a.is_new).count() as i32;
        assert!(initial_count > 0);
        assert_eq!(snapshot_catalog_ui(&state, None).new_count, initial_count);
        visit(&mut state, &db);
        assert!(!state.visible_apps().is_empty());
        db.clear_caches().unwrap();
        drop(db);

        let db = StoreDb::open(&path).unwrap();
        let mut state = start(&db);
        assert_eq!(state.unread_new, 0);
        let mut app = state.seed_apps[0].clone();
        app.owner = "example".into();
        app.repo = "baseline".into();
        app.platforms = vec!["linux".into()];
        app.is_new = true;
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        state.sync_news(&db, false).unwrap();
        assert_eq!(state.unread_new, 0);

        app.repo = "fresh".into();
        db.record_news(&[app.clone(), app.clone()], NewsBatch::Refresh).unwrap();
        app.owner = "EXAMPLE".into();
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        let mut state = start(&db);
        assert_eq!(snapshot_catalog_ui(&state, None).new_count, 1);
        visit(&mut state, &db);
        assert!(state.find_app("example/fresh").is_some());
        app.pushed_at = chrono::Utc::now().to_rfc3339();
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        assert_eq!(start(&db).unread_new, 0);

        app.repo = "viewed-on-page-two".into();
        db.record_news(&[app.clone()], NewsBatch::ViewedPage).unwrap();
        db.record_news(&[app.clone()], NewsBatch::Refresh).unwrap();
        assert_eq!(start(&db).unread_new, 0);
        app.repo = "arrived-while-open".into();
        db.record_news(&[app], NewsBatch::Refresh).unwrap();
        state.sync_news(&db, true).unwrap();
        assert!(state.find_app("example/arrived-while-open").is_some());
        assert_eq!(start(&db).unread_new, 0);
    }
}
