use crate::app::icons::{
    IconLoader, MAX_INLINE_IMAGES_PER_VIEW, ReadmeImageLoader, compute_inline_image_height,
};
use crate::{MainWindow, UiAppGridRow, UiAppItem, UiNotificationItem, UiReadmeBlock};
use anyhow::Result;
use gitshelf::asset_ranker::{
    HostEnv, HostOs, detect_supported_platforms_for_host, select_release_assets,
};
use gitshelf::aur::AUR;
use gitshelf::catalog::{
    CatalogFilter, SearchWindowCursor, build_github_search_plan, filter_catalog, load_seed_catalog,
    merge_unique_apps, sort_catalog,
};
use gitshelf::config::AppConfig;
use gitshelf::db::StoreDb;
use gitshelf::gitlab::GitLab;
use gitshelf::i18n::Lang;
use gitshelf::installer::is_direct_managed_install;
use gitshelf::models::{
    AppSummary, AssetKind, InstalledApp, RankedAsset, ReadmeBlock, ReadmeBlockKind, ReadmeDocument,
    ReleaseInfo, format_bytes, format_compact_count,
};
use gitshelf::readme_parser::{RepoContext, RepoSourceKind, parse_readme};
use gitshelf::sources::FLATHUB;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

pub const SHORT_FEED_PREFETCH_THRESHOLD: usize = 15;
pub const INITIAL_README_BLOCKS_LIMIT: usize = 100;

#[derive(Clone, Debug)]
pub struct StarredCursors {
    pub gh_page: u32,
    pub gh_more: bool,
    pub gl_page: u32,
    pub gl_more: bool,
    pub fg_page: u32,
    pub fg_more: bool,
}

impl Default for StarredCursors {
    fn default() -> Self {
        Self {
            gh_page: 1,
            gh_more: true,
            gl_page: 1,
            gl_more: true,
            fg_page: 1,
            fg_more: true,
        }
    }
}

impl StarredCursors {
    pub fn has_any_more(&self) -> bool {
        self.gh_more || self.gl_more || self.fg_more
    }
}

#[derive(Default)]
pub struct FeedState {
    pub generation: u64,
    pub cursor: SearchWindowCursor,
    pub starred: StarredCursors,
    pub live_search: bool,
    pub force_refresh: bool,
    pub loading_more: bool,
    pub load_error: Option<String>,
    pub notice: String,
    pub remote_apps: Vec<AppSummary>,
    pub seen_keys: HashSet<String>,
    pub scroll_reset_seq: i32,
    pub cancel: Option<CancellationToken>,
}

#[derive(Clone)]
pub struct ActiveInstall {
    pub op_id: u64,
    pub full_name: String,
    pub progress: f32,
    pub stage: String,
    pub cancel: CancellationToken,
}

pub struct AppState {
    pub config: AppConfig,
    pub host: HostEnv,
    pub seed_apps: Vec<AppSummary>,
    pub unread_new: i32,
    pub unread_news_items: Vec<AppSummary>,
    pub feed: FeedState,
    pub starred_apps: Vec<AppSummary>,
    pub installed_map: HashMap<String, InstalledApp>,
    pub filter: CatalogFilter,

    // Currently opened app detail state
    pub detail_generation: u64,
    pub detail_cancel: Option<CancellationToken>,
    pub current_app: Option<AppSummary>,
    pub releases: Vec<ReleaseInfo>,
    pub channel: String, // stable | prerelease | all
    pub filtered_releases: Vec<ReleaseInfo>,
    pub selected_release_idx: usize,
    pub ranked_assets: Vec<RankedAsset>,
    pub selected_asset_idx: usize,
    pub show_all_platforms: bool,

    pub readme_doc: ReadmeDocument,
    pub changelog_blocks: Vec<ReadmeBlock>,
    pub readme_tab: String, // overview | changelog | full
    pub readme_expanded_all: bool,
    pub readme_shown_source_count: usize,
    pub readme_shown_images: usize,
    pub translated: bool,
    pub translated_blocks: Option<Vec<ReadmeBlock>>,
    pub active_install: Option<ActiveInstall>,
    pub active_uninstalls: HashSet<String>,
    pub next_install_op_id: u64,
    pub device_verification_uri: String,
    pub is_light_theme: bool,
}

impl AppState {
    pub fn new(config: AppConfig, installed: Vec<InstalledApp>, is_light_theme: bool) -> Self {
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
            unread_news_items: Vec::new(),
            feed: FeedState::default(),
            starred_apps: Vec::new(),
            installed_map,
            filter: CatalogFilter::default(),
            detail_generation: 0,
            detail_cancel: None,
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
            readme_shown_source_count: 0,
            readme_shown_images: 0,
            translated: false,
            translated_blocks: None,
            active_install: None,
            active_uninstalls: HashSet::new(),
            next_install_op_id: 1,
            device_verification_uri: String::new(),
            is_light_theme,
        };
        s.reset_feed(false);
        s
    }

    pub fn lang(&self) -> Lang {
        self.config.effective_lang()
    }

    pub fn source_kind_for(&self, owner: &str) -> RepoSourceKind {
        if owner == AUR {
            RepoSourceKind::Aur
        } else if owner == FLATHUB {
            RepoSourceKind::Flathub
        } else if GitLab::for_owner_with_config(owner, &self.config).is_some() {
            RepoSourceKind::GitLab
        } else if owner.contains('/') {
            RepoSourceKind::Forgejo
        } else {
            RepoSourceKind::GitHub
        }
    }

    pub fn active_install_for(&self, full_name: &str) -> Option<&ActiveInstall> {
        self.active_install
            .as_ref()
            .filter(|ai| ai.full_name.eq_ignore_ascii_case(full_name))
    }

    pub fn start_install(&mut self, full_name: String) -> Option<(u64, CancellationToken)> {
        if self.active_install.is_some()
            || self.active_uninstalls.contains(&full_name.to_lowercase())
        {
            return None;
        }
        let op_id = self.next_install_op_id;
        self.next_install_op_id = self.next_install_op_id.wrapping_add(1);
        let cancel = CancellationToken::new();
        let stage = self.lang().ui().action_preparing.into();
        self.active_install = Some(ActiveInstall {
            op_id,
            full_name,
            progress: 0.0,
            stage,
            cancel: cancel.clone(),
        });
        Some((op_id, cancel))
    }

    pub fn start_uninstall(&mut self, full_name: &str) -> bool {
        let key = full_name.to_lowercase();
        if self
            .active_install
            .as_ref()
            .is_some_and(|ai| ai.full_name.eq_ignore_ascii_case(full_name))
        {
            return false;
        }
        self.active_uninstalls.insert(key)
    }

    pub fn finish_uninstall(&mut self, full_name: &str) {
        self.active_uninstalls.remove(&full_name.to_lowercase());
    }

    pub fn update_install_progress(&mut self, op_id: u64, progress: f32, stage: &str) -> bool {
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

    pub fn finish_install(&mut self, op_id: u64) {
        if self
            .active_install
            .as_ref()
            .map(|ai| ai.op_id == op_id)
            .unwrap_or(false)
        {
            self.active_install = None;
        }
    }

    pub fn reset_feed(&mut self, live_search: bool) {
        if let Some(tok) = self.feed.cancel.take() {
            tok.cancel();
        }
        self.feed.generation = self.feed.generation.wrapping_add(1);
        self.feed.live_search = live_search;
        self.feed.force_refresh = false;
        self.feed.loading_more = false;
        self.feed.load_error = None;
        self.feed.notice.clear();
        self.feed.remote_apps.clear();
        self.feed.seen_keys.clear();
        self.feed.scroll_reset_seq = self.feed.scroll_reset_seq.wrapping_add(1);

        match self.filter.nav_section.as_str() {
            "forge" | "gitlab" => self.feed.cursor.reset(true),
            "aur" | "flathub" => self
                .feed
                .cursor
                .reset(matches!(self.filter.platform.as_str(), "all" | "linux")),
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
                let has_more = build_github_search_plan(&self.filter, live_search, None).is_some();
                self.feed.cursor.reset(has_more);
            }
        }
    }

    pub fn sync_news(&mut self, db: &StoreDb, viewing: bool) -> Result<()> {
        let pending = db.unread_news(viewing)?;
        self.apply_unread_news(pending, viewing);
        Ok(())
    }

    pub fn apply_unread_news(&mut self, pending: Vec<AppSummary>, viewing: bool) {
        if !viewing {
            self.unread_new = pending.len() as i32;
            self.unread_news_items = pending;
            return;
        }
        self.unread_new = 0;
        self.unread_news_items.clear();
        if !self.feed.live_search && self.filter.query.is_empty() {
            let candidates = filter_catalog(&pending, &self.filter);
            let mut added = Vec::new();
            merge_unique_apps(&mut self.feed.seen_keys, &mut added, candidates);
            self.feed.remote_apps.splice(..0, added);
        }
    }

    #[cfg(test)]
    pub fn mark_news_item_read(&mut self, db: &StoreDb, full_name: &str) -> Result<bool> {
        let changed = db.mark_news_read(full_name)?;
        self.apply_news_item_read(full_name);
        Ok(changed)
    }

    pub fn apply_news_item_read(&mut self, full_name: &str) {
        self.unread_news_items
            .retain(|a| !a.full_name().eq_ignore_ascii_case(full_name));
        self.unread_new = self.unread_news_items.len() as i32;
    }

    fn summary_from_installed(&self, inst: &InstalledApp) -> AppSummary {
        if let Some(seed) = self
            .seed_apps
            .iter()
            .find(|s| s.full_name().eq_ignore_ascii_case(&inst.full_name))
        {
            return seed.clone();
        }
        let (owner, repo) = inst
            .full_name
            .rsplit_once('/')
            .unwrap_or(("local", &inst.name));
        AppSummary {
            owner: owner.into(),
            repo: repo.into(),
            name: inst.name.clone(),
            description: if !inst.description.is_empty() {
                inst.description.clone()
            } else {
                self.lang().format_installed_prefix(&inst.exec_path)
            },
            category: "utils".into(),
            platforms: vec![self.host.platform_id().into()],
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
            avatar_url: inst.avatar_url.clone(),
        }
    }

    pub fn reset_starred_feed(&mut self) {
        self.starred_apps.clear();
        self.feed.starred = StarredCursors::default();
        self.reset_feed(false);
    }

    pub fn visible_apps(&self) -> Vec<AppSummary> {
        match self.filter.nav_section.as_str() {
            "aur" | "flathub" | "forge" | "gitlab" => self.feed.remote_apps.clone(),
            "starred" => filter_catalog(&self.starred_apps, &self.filter),
            "installed" => {
                let q = self.filter.query.trim().to_lowercase();
                let mut list: Vec<AppSummary> = self
                    .installed_map
                    .values()
                    .map(|inst| self.summary_from_installed(inst))
                    .filter(|a| {
                        q.is_empty()
                            || a.name.to_lowercase().contains(&q)
                            || a.full_name().to_lowercase().contains(&q)
                            || a.description.to_lowercase().contains(&q)
                    })
                    .collect();
                // Show apps with pending updates first, then alphabetical (cached key avoids re-allocating per comparison)
                list.sort_by_cached_key(|a| {
                    let has_upd = self
                        .installed_map
                        .get(&a.full_name().to_lowercase())
                        .is_some_and(InstalledApp::has_update);
                    (std::cmp::Reverse(has_upd), a.name.to_lowercase())
                });
                list
            }
            _ => {
                if self.feed.live_search {
                    self.feed.remote_apps.clone()
                } else {
                    // Sort only the initial seed prefix; appended remote pages keep
                    // their load order so pagination never shifts visible tiles.
                    let mut list = filter_catalog(&self.seed_apps, &self.filter);
                    sort_catalog(&mut list, &self.filter.sort_by);
                    list.extend(self.feed.remote_apps.iter().cloned());
                    list
                }
            }
        }
    }

    pub fn active_raw_blocks(&self) -> &[ReadmeBlock] {
        match self.readme_tab.as_str() {
            "install" => {
                if !self.readme_doc.install_guide.blocks.is_empty() {
                    &self.readme_doc.install_guide.blocks
                } else {
                    &self.readme_doc.overview_blocks
                }
            }
            "changelog" => &self.changelog_blocks,
            "full" => &self.readme_doc.full_blocks,
            _ => &self.readme_doc.overview_blocks,
        }
    }

    pub fn active_displayed_blocks(&self) -> &[ReadmeBlock] {
        if self.translated
            && let Some(ref translated) = self.translated_blocks
        {
            return translated.as_slice();
        }
        self.active_raw_blocks()
    }

    pub fn prepare_readme_initial_chunk(
        &mut self,
        loader: Option<&ReadmeImageLoader>,
    ) -> ReadmeChunkResult {
        let is_light = self.is_light_theme;
        let max_visible = (!self.readme_expanded_all).then_some(INITIAL_README_BLOCKS_LIMIT);
        let res = build_ui_readme_blocks_chunk(
            self.active_displayed_blocks(),
            0,
            max_visible,
            is_light,
            0,
            loader,
        );
        self.readme_shown_source_count = res.next_source_offset;
        self.readme_shown_images = res.next_shown_images;
        self.readme_expanded_all = res.remaining_visible == 0;
        res
    }

    pub fn prepare_readme_expand_chunk(
        &mut self,
        loader: Option<&ReadmeImageLoader>,
    ) -> ReadmeChunkResult {
        let is_light = self.is_light_theme;
        let start = self.readme_shown_source_count;
        let shown_images = self.readme_shown_images;
        let res = build_ui_readme_blocks_chunk(
            self.active_displayed_blocks(),
            start,
            Some(README_EXPAND_CHUNK),
            is_light,
            shown_images,
            loader,
        );
        self.readme_shown_source_count = res.next_source_offset;
        self.readme_shown_images = res.next_shown_images;
        self.readme_expanded_all = res.remaining_visible == 0;
        res
    }

    pub fn close_detail(&mut self) {
        if let Some(prev) = self.detail_cancel.take() {
            prev.cancel();
        }
        self.detail_generation = self.detail_generation.wrapping_add(1);
        self.current_app = None;
    }

    pub fn find_app(&self, full_name: &str) -> Option<AppSummary> {
        if let Some(ref cur) = self.current_app
            && cur.full_name().eq_ignore_ascii_case(full_name)
        {
            return Some(cur.clone());
        }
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
        if let Some(a) = self
            .unread_news_items
            .iter()
            .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
        {
            return Some(a.clone());
        }
        if let Some(inst) = self.installed_map.get(&full_name.to_lowercase()) {
            return Some(self.summary_from_installed(inst));
        }
        self.seed_apps
            .iter()
            .find(|x| x.full_name().eq_ignore_ascii_case(full_name))
            .cloned()
    }
}

pub fn to_ui_app_item(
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

pub const README_EXPAND_CHUNK: usize = 80;

pub struct ReadmeChunkResult {
    pub items: Vec<UiReadmeBlock>,
    pub urls_to_fetch: Vec<String>,
    pub next_source_offset: usize,
    pub next_shown_images: usize,
    pub remaining_visible: usize,
}

fn is_readme_block_visible(b: &ReadmeBlock, is_light: bool) -> bool {
    if b.kind == ReadmeBlockKind::Image {
        let resolved_url = if is_light { &b.url } else { &b.dark_url };
        !resolved_url.is_empty()
    } else {
        true
    }
}

pub fn build_ui_readme_blocks_chunk(
    blocks: &[ReadmeBlock],
    start_offset: usize,
    max_visible: Option<usize>,
    is_light: bool,
    shown_images: usize,
    loader: Option<&ReadmeImageLoader>,
) -> ReadmeChunkResult {
    let mut idx = start_offset.min(blocks.len());
    let cap = max_visible.unwrap_or(blocks.len().saturating_sub(idx));
    let mut items = Vec::with_capacity(cap.min(blocks.len().saturating_sub(idx)));
    let mut urls_to_fetch = Vec::new();
    let mut seen_urls = HashSet::new();
    let mut img_count = shown_images;

    while idx < blocks.len() && max_visible.is_none_or(|limit| items.len() < limit) {
        let b = &blocks[idx];
        idx += 1;
        if b.kind == ReadmeBlockKind::Image {
            let resolved_url = if is_light { &b.url } else { &b.dark_url };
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

    let remaining_visible = blocks[idx..]
        .iter()
        .filter(|b| is_readme_block_visible(b, is_light))
        .count();

    ReadmeChunkResult {
        items,
        urls_to_fetch,
        next_source_offset: idx,
        next_shown_images: img_count,
        remaining_visible,
    }
}

#[cfg(feature = "screenshots")]
pub fn to_ui_readme_blocks(
    blocks: &[ReadmeBlock],
    is_light: bool,
    loader: Option<&ReadmeImageLoader>,
) -> (ModelRc<UiReadmeBlock>, Vec<String>) {
    let chunk = build_ui_readme_blocks_chunk(blocks, 0, None, is_light, 0, loader);
    (
        ModelRc::from(Rc::new(VecModel::from(chunk.items))),
        chunk.urls_to_fetch,
    )
}

pub fn apply_readme_chunk_ui(
    win: &MainWindow,
    chunk: ReadmeChunkResult,
    loader: &ReadmeImageLoader,
) {
    win.set_detail_readme_blocks(ModelRc::from(Rc::new(VecModel::from(chunk.items))));
    win.set_detail_readme_hidden_count(chunk.remaining_visible as i32);
    if !chunk.urls_to_fetch.is_empty() {
        loader.prefetch_urls(win.as_weak(), chunk.urls_to_fetch);
    }
}

/// Appends the next chunk of README blocks via `VecModel::extend` so long documents
/// expand smoothly without rebuilding the entire model or resetting scroll position.
pub fn extend_readme_chunk_ui(
    win: &MainWindow,
    chunk: ReadmeChunkResult,
    loader: &ReadmeImageLoader,
) {
    if !chunk.items.is_empty() {
        let model = win.get_detail_readme_blocks();
        if let Some(vec_model) = model.as_any().downcast_ref::<VecModel<UiReadmeBlock>>() {
            vec_model.extend(chunk.items);
        } else {
            win.set_detail_readme_blocks(ModelRc::from(Rc::new(VecModel::from(chunk.items))));
        }
    }
    win.set_detail_readme_hidden_count(chunk.remaining_visible as i32);
    if !chunk.urls_to_fetch.is_empty() {
        loader.prefetch_urls(win.as_weak(), chunk.urls_to_fetch);
    }
}

pub struct FeedFlagsSnapshot {
    pub loading_more: bool,
    pub has_more: bool,
    pub load_error: String,
    pub notice: String,
}

pub struct NotificationsSnapshot {
    pub updates_count: i32,
    pub new_count: i32,
    pub items: Vec<UiNotificationItem>,
}

pub struct CatalogUiSnapshot {
    pub items: Vec<UiAppItem>,
    pub grid_rows: Vec<UiAppGridRow>,
    pub missing_icons: Vec<(String, String)>,
    pub scroll_reset_seq: i32,
    pub flags: FeedFlagsSnapshot,
    pub notifications: NotificationsSnapshot,
    pub page_title: &'static str,
}

pub fn snapshot_notifications(state: &AppState) -> NotificationsSnapshot {
    let mut items = Vec::new();
    let mut updates: Vec<&InstalledApp> = state
        .installed_map
        .values()
        .filter(|i| i.has_update())
        .collect();
    updates.sort_by(|a, b| a.full_name.cmp(&b.full_name));
    let updates_count = updates.len() as i32;
    for app in updates {
        let title = if !app.name.is_empty() {
            app.name.as_str()
        } else {
            app.full_name
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&app.full_name)
        };
        let subtitle = if !app.latest_available.is_empty() {
            format!("{} → {}", app.version, app.latest_available)
        } else {
            app.version.clone()
        };
        items.push(UiNotificationItem {
            kind: "update".into(),
            title: title.into(),
            subtitle: subtitle.into(),
            full_name: app.full_name.clone().into(),
        });
    }
    for app in state.unread_news_items.iter().take(15) {
        let subtitle = if !app.latest_version.is_empty() {
            app.latest_version.clone()
        } else if !app.description.is_empty() {
            app.description.clone()
        } else {
            app.full_name()
        };
        items.push(UiNotificationItem {
            kind: "new".into(),
            title: app.name.clone().into(),
            subtitle: subtitle.into(),
            full_name: app.full_name().into(),
        });
    }
    NotificationsSnapshot {
        updates_count,
        new_count: state.unread_new,
        items,
    }
}

pub fn apply_notifications_ui(win: &MainWindow, snap: NotificationsSnapshot) {
    win.set_new_count(snap.new_count);
    win.set_updates_count(snap.updates_count);
    win.set_notification_items(ModelRc::from(Rc::new(VecModel::from(snap.items))));
}

pub fn build_grid_rows(items: &[UiAppItem]) -> Vec<UiAppGridRow> {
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

pub fn snapshot_feed_flags(state: &AppState) -> FeedFlagsSnapshot {
    FeedFlagsSnapshot {
        loading_more: state.feed.loading_more,
        has_more: state.feed.cursor.has_more,
        load_error: state.feed.load_error.clone().unwrap_or_default(),
        notice: state.feed.notice.clone(),
    }
}

pub fn snapshot_catalog_ui(state: &AppState, icons: Option<&IconLoader>) -> CatalogUiSnapshot {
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
    let notifications = snapshot_notifications(state);
    let page_title = state
        .lang()
        .page_title(&state.filter.nav_section, &state.config.forge_host);
    CatalogUiSnapshot {
        items,
        grid_rows,
        missing_icons,
        scroll_reset_seq: state.feed.scroll_reset_seq,
        flags: snapshot_feed_flags(state),
        notifications,
        page_title,
    }
}

pub fn apply_feed_flags_ui(win: &MainWindow, flags: &FeedFlagsSnapshot) {
    win.set_catalog_loading_more(flags.loading_more);
    win.set_catalog_has_more(flags.has_more);
    win.set_catalog_load_error(flags.load_error.clone().into());
    win.set_catalog_notice(flags.notice.clone().into());
}

pub fn apply_catalog_snapshot_ui(
    win: &MainWindow,
    snap: CatalogUiSnapshot,
    icons: Option<(&IconLoader, &Runtime)>,
) {
    let missing = snap.missing_icons;
    if let Some((loader, _)) = icons {
        loader.set_catalog_index(&snap.items);
    }
    let keep_scroll = snap.scroll_reset_seq == win.get_catalog_scroll_reset();
    if keep_scroll
        && let (Some(vec_items), Some(vec_rows)) = (
            win.get_catalog_items()
                .as_any()
                .downcast_ref::<VecModel<UiAppItem>>(),
            win.get_catalog_grid_rows()
                .as_any()
                .downcast_ref::<VecModel<UiAppGridRow>>(),
        )
    {
        vec_items.set_vec(snap.items);
        vec_rows.set_vec(snap.grid_rows);
    } else {
        win.set_catalog_items(ModelRc::from(Rc::new(VecModel::from(snap.items))));
        win.set_catalog_grid_rows(ModelRc::from(Rc::new(VecModel::from(snap.grid_rows))));
    }
    win.set_catalog_scroll_reset(snap.scroll_reset_seq);
    apply_feed_flags_ui(win, &snap.flags);
    apply_notifications_ui(win, snap.notifications);
    win.set_page_title(snap.page_title.into());
    if let Some((loader, rt)) = icons {
        loader.prefetch(rt, win.as_weak(), missing);
    }
}

pub fn append_catalog_batch_ui(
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

pub fn refresh_catalog_badges_from_state(
    win: &MainWindow,
    state_arc: &Arc<Mutex<AppState>>,
    icons: &IconLoader,
    rt: &Runtime,
) {
    let (full_snap, badge_map, notifications) = {
        let s = state_arc.lock().unwrap();
        if s.filter.nav_section == "installed" {
            (
                Some(snapshot_catalog_ui(&s, Some(icons))),
                HashMap::new(),
                None,
            )
        } else {
            let map: HashMap<String, (bool, bool)> = s
                .installed_map
                .iter()
                .map(|(k, v)| (k.clone(), (true, v.has_update())))
                .collect();
            let notifs = snapshot_notifications(&s);
            (None, map, Some(notifs))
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

    if let Some(notifs) = notifications {
        apply_notifications_ui(win, notifs);
    }
}

pub fn select_preferred_release_idx(
    filtered: &[ReleaseInfo],
    installed: Option<&InstalledApp>,
    host: &HostEnv,
    hide_foreign: bool,
) -> usize {
    if filtered.is_empty() {
        return 0;
    }
    let has_compatible = |r: &ReleaseInfo| {
        select_release_assets(&r.assets, host, hide_foreign, false)
            .iter()
            .any(is_direct_managed_install)
    };
    if let Some(inst) = installed
        && inst.has_update()
        && !inst.latest_available.is_empty()
        && let Some(idx) = filtered.iter().position(|r| {
            r.tag_name.eq_ignore_ascii_case(&inst.latest_available) && has_compatible(r)
        })
    {
        return idx;
    }
    filtered.iter().position(has_compatible).unwrap_or(0)
}

pub fn refresh_releases_ui(
    win: &MainWindow,
    state: &mut AppState,
    readme_images: &ReadmeImageLoader,
) {
    let platforms = detect_supported_platforms_for_host(&state.releases, &state.host);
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

    state.filtered_releases = filtered;
    let installed = state.current_app.as_ref().and_then(|app| {
        state
            .installed_map
            .get(&app.full_name().to_ascii_lowercase())
    });
    state.selected_release_idx = select_preferred_release_idx(
        &state.filtered_releases,
        installed,
        &state.host,
        state.config.install.hide_foreign_linux_pkgs,
    );

    let ver_opts: Vec<SharedString> = state
        .filtered_releases
        .iter()
        .map(|r| r.tag_name.clone().into())
        .collect();
    win.set_detail_versions(ModelRc::from(Rc::new(VecModel::from(ver_opts))));
    win.set_detail_version_index(state.selected_release_idx as i32);

    refresh_selected_release_assets(win, state, readme_images);
}

pub fn refresh_selected_release_assets(
    win: &MainWindow,
    state: &mut AppState,
    readme_images: &ReadmeImageLoader,
) {
    let lang = state.lang();
    let s = lang.ui();
    let header = if state.show_all_platforms {
        s.detail_asset_header_all.to_string()
    } else {
        lang.format_asset_header_for_host(&state.host.label())
    };
    win.set_detail_asset_header(header.into());
    win.set_detail_show_all_platforms(state.show_all_platforms);

    let Some(rel) = state
        .filtered_releases
        .get(state.selected_release_idx)
        .cloned()
    else {
        state.ranked_assets.clear();
        state.changelog_blocks.clear();
        if state.readme_tab == "changelog" {
            let chunk = state.prepare_readme_initial_chunk(Some(readme_images));
            apply_readme_chunk_ui(win, chunk, readme_images);
        }
        win.set_detail_assets(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
        let has_prerelease =
            state.channel == "stable" && state.releases.iter().any(|r| r.prerelease);
        if has_prerelease {
            win.set_detail_install_label(s.action_no_data.into());
            win.set_detail_asset_badge("PRERELEASE ONLY".into());
            let hint = match lang {
                Lang::Ru => "Нет стабильных релизов — переключите канал на PRE или ALL",
                Lang::Ua => "Немає стабільних релізів — перемкніть канал на PRE або ALL",
                Lang::Zh => "暂无稳定版本 — 请切换到 PRE 或 ALL 通道",
                Lang::En => "No stable releases — switch channel to PRE or ALL",
            };
            win.set_detail_install_target(hint.into());
        } else {
            win.set_detail_install_label(s.detail_install_readme.into());
            win.set_detail_asset_badge("README INSTALL".into());
            win.set_detail_install_target(s.target_follow_readme.into());
        }
        sync_source_only_ui(win, state, !has_prerelease);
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
                if r.asset.size == 0 {
                    "—".to_string()
                } else {
                    format_bytes(r.asset.size)
                }
            )
            .into()
        })
        .collect();
    win.set_detail_assets(ModelRc::from(Rc::new(VecModel::from(opts))));
    win.set_detail_asset_index(0);

    if let Some(ref app) = state.current_app {
        let src = state.source_kind_for(&app.owner);
        let ctx = RepoContext::with_source(&app.owner, &app.repo, &app.default_branch, src);
        let parsed = parse_readme(&rel.body, &ctx);
        state.changelog_blocks = parsed.full_blocks;
        if state.readme_tab == "changelog" {
            let chunk = state.prepare_readme_initial_chunk(Some(readme_images));
            apply_readme_chunk_ui(win, chunk, readme_images);
        }
    }

    update_selected_asset_cta(win, state);
}

pub fn update_selected_asset_cta(win: &MainWindow, state: &AppState) {
    let version = state
        .filtered_releases
        .get(state.selected_release_idx)
        .map(|r| r.tag_name.as_str())
        .unwrap_or("");

    let lang = state.lang();
    let s = lang.ui();
    let installed_rec = state
        .current_app
        .as_ref()
        .and_then(|a| state.installed_map.get(&a.full_name().to_lowercase()));
    if let Some(r) = state.ranked_assets.get(state.selected_asset_idx) {
        let managed = is_direct_managed_install(r);
        let size_str = if r.asset.size == 0 {
            "—".to_string()
        } else {
            format_bytes(r.asset.size)
        };
        let label = if let Some(inst) = installed_rec
            && managed
        {
            use gitshelf::models::{VersionRelation, compare_versions};
            match compare_versions(&inst.version, version) {
                VersionRelation::Newer => format!("{} {version} · {size_str}", s.detail_update_btn),
                VersionRelation::Same => match lang {
                    Lang::Ru => format!("↻ ПЕРЕУСТАНОВИТЬ {version}"),
                    Lang::Ua => format!("↻ ПЕРЕВСТАНОВИТИ {version}"),
                    Lang::Zh => format!("↻ 重新安装 {version}"),
                    Lang::En => format!("↻ REINSTALL {version}"),
                },
                VersionRelation::Older => match lang {
                    Lang::Ru => format!("↓ ОТКАТИТЬ {} → {version}", inst.version),
                    Lang::Ua => format!("↓ ВІДКОТИТИ {} → {version}", inst.version),
                    Lang::Zh => format!("↓ 降级 {} → {version}", inst.version),
                    Lang::En => format!("↓ DOWNGRADE {} → {version}", inst.version),
                },
                VersionRelation::Different => match lang {
                    Lang::Ru => format!("⇄ ВЕРСИЯ {version} (ТЕК. {})", inst.version),
                    Lang::Ua => format!("⇄ ВЕРСІЯ {version} (ПОТ. {})", inst.version),
                    Lang::Zh => format!("⇄ 切换至 {version} (当前 {})", inst.version),
                    Lang::En => format!("⇄ SWITCH TO {version} (CUR. {})", inst.version),
                },
            }
        } else {
            let action_verb = if managed {
                s.action_install
            } else {
                s.action_download
            };
            format!("{action_verb} {version} · {size_str}")
        };
        win.set_detail_install_label(label.into());
        win.set_detail_asset_badge(format!("{version} · {}", r.badge).into());

        let target = match state.host.os {
            HostOs::MacOs => {
                if !managed {
                    format!("~/Downloads/{} · Finder", r.asset.name)
                } else {
                    match r.kind {
                        AssetKind::MacDmg => {
                            if state.config.install.create_desktop_entry {
                                "~/Applications/GitShelf".to_string()
                            } else {
                                "~/Library/Application Support/gitshelf/apps".to_string()
                            }
                        }
                        AssetKind::Archive | AssetKind::Binary => {
                            let name = state
                                .current_app
                                .as_ref()
                                .map(|a| a.repo.to_lowercase())
                                .unwrap_or_else(|| "app".into());
                            format!("~/.local/bin/{name}")
                        }
                        _ => format!("~/Downloads/{} · Finder", r.asset.name),
                    }
                }
            }
            HostOs::Windows => {
                if !managed {
                    format!("Downloads\\{} · Explorer", r.asset.name)
                } else {
                    match r.kind {
                        AssetKind::Archive | AssetKind::Binary => {
                            let name = state
                                .current_app
                                .as_ref()
                                .map(|a| a.repo.to_lowercase())
                                .unwrap_or_else(|| "app".into());
                            format!("%LOCALAPPDATA%\\gitshelf\\bin\\{name}.cmd")
                        }
                        _ => format!("Downloads\\{} · Explorer", r.asset.name),
                    }
                }
            }
            HostOs::Linux(_) => {
                if !managed {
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
                }
            }
        };
        let target = if r.badge.contains("32-BIT") {
            format!("{target} · {}", s.target_32bit_hint)
        } else {
            target
        };
        win.set_detail_install_target(target.into());
        sync_source_only_ui(win, state, false);
    } else {
        let has_other_os = state
            .filtered_releases
            .get(state.selected_release_idx)
            .map(|rel| !select_release_assets(&rel.assets, &state.host, false, true).is_empty())
            .unwrap_or(false);
        if has_other_os && !state.show_all_platforms {
            win.set_detail_install_label(lang.format_no_host_build(&state.host).into());
            win.set_detail_asset_badge(s.badge_other_os_only.into());
            win.set_detail_install_target(s.target_enable_all_or_readme.into());
            sync_source_only_ui(win, state, true);
        } else {
            win.set_detail_install_label(s.detail_install_readme.into());
            win.set_detail_asset_badge("README INSTALL".into());
            win.set_detail_install_target(s.target_follow_readme.into());
            sync_source_only_ui(win, state, true);
        }
    }
}

pub fn sync_source_only_ui(win: &MainWindow, state: &AppState, is_source_only: bool) {
    let guide = &state.readme_doc.install_guide;
    let is_aur = state.current_app.as_ref().is_some_and(|a| a.owner == AUR);
    win.set_detail_source_only(is_source_only && !is_aur);
    win.set_detail_has_install_guide(!guide.blocks.is_empty());
    win.set_detail_install_command(guide.primary_command().into());
}
