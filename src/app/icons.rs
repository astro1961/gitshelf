use crate::{MainWindow, UiAppGridRow, UiAppItem, UiReadmeBlock};
use gitshelf::image_cache::{DecodedRgba, ImageCache};
use slint::{Model, VecModel};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

pub const MAX_MEM_ICONS: usize = 320;
pub const MAX_INLINE_IMAGES_PER_VIEW: usize = 16;
pub const MAX_MEM_README_IMAGES: usize = 120;
pub const NEGATIVE_IMAGE_CACHE_TTL: Duration = Duration::from_secs(30);

pub struct IconMemCache {
    pub map: HashMap<String, DecodedRgba>,
    order: VecDeque<String>,
}

impl IconMemCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn insert(&mut self, key: String, val: DecodedRgba) -> Vec<String> {
        let mut evicted = Vec::new();
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        } else {
            while self.map.len() >= MAX_MEM_ICONS {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                    evicted.push(oldest);
                } else {
                    break;
                }
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, val);
        evicted
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

#[derive(Clone)]
pub struct IconLoader {
    pub cache: ImageCache,
    pub mem: Arc<Mutex<IconMemCache>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    /// Maps lowercase `owner/repo` -> current row index in `catalog_items` for O(1) icon patching.
    row_index: Arc<Mutex<HashMap<String, usize>>>,
    sem: Arc<tokio::sync::Semaphore>,
}

impl IconLoader {
    pub fn new(cache: ImageCache) -> Self {
        Self {
            cache,
            mem: Arc::new(Mutex::new(IconMemCache::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            row_index: Arc::new(Mutex::new(HashMap::new())),
            sem: Arc::new(tokio::sync::Semaphore::new(8)),
        }
    }

    pub fn get_image(&self, full_name: &str) -> Option<slint::Image> {
        let key = full_name.to_lowercase();
        self.mem
            .lock()
            .unwrap()
            .map
            .get(&key)
            .map(|rgba| rgba.to_slint_image())
    }

    pub fn clear_memory(&self) {
        self.mem.lock().unwrap().clear();
    }

    pub fn set_catalog_index(&self, items: &[UiAppItem]) {
        let mut idx = self.row_index.lock().unwrap();
        idx.clear();
        idx.reserve(items.len());
        for (i, item) in items.iter().enumerate() {
            idx.insert(item.full_name.to_string().to_lowercase(), i);
        }
    }

    pub fn append_catalog_index(&self, start_idx: usize, items: &[UiAppItem]) {
        let mut idx = self.row_index.lock().unwrap();
        idx.reserve(items.len());
        for (offset, item) in items.iter().enumerate() {
            idx.insert(
                item.full_name.to_string().to_lowercase(),
                start_idx + offset,
            );
        }
    }

    pub fn prefetch(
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
            let (tx, mut rx) =
                tokio::sync::mpsc::unbounded_channel::<(String, DecodedRgba, Vec<String>)>();

            let w_flush = win_weak.clone();
            let row_idx_flush = row_index.clone();
            let flusher = tokio::spawn(async move {
                let mut batch: Vec<(String, DecodedRgba)> = Vec::new();
                let mut evicted: Vec<String> = Vec::new();
                loop {
                    let wait_ms = if batch.is_empty() && evicted.is_empty() {
                        60_000
                    } else {
                        60
                    };
                    match tokio::time::timeout(std::time::Duration::from_millis(wait_ms), rx.recv())
                        .await
                    {
                        Ok(Some((key, decoded, mut ev))) => {
                            batch.push((key, decoded));
                            evicted.append(&mut ev);
                            if batch.len() >= 6 {
                                let send_batch = std::mem::take(&mut batch);
                                let send_evicted = std::mem::take(&mut evicted);
                                let w = w_flush.clone();
                                let ridx = row_idx_flush.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = w.upgrade() {
                                        apply_icons_batch_ui(
                                            &win,
                                            &send_batch,
                                            &send_evicted,
                                            &ridx,
                                        );
                                    }
                                });
                            }
                        }
                        Ok(None) => {
                            if !batch.is_empty() || !evicted.is_empty() {
                                let send_batch = std::mem::take(&mut batch);
                                let send_evicted = std::mem::take(&mut evicted);
                                let w = w_flush.clone();
                                let ridx = row_idx_flush.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = w.upgrade() {
                                        apply_icons_batch_ui(
                                            &win,
                                            &send_batch,
                                            &send_evicted,
                                            &ridx,
                                        );
                                    }
                                });
                            }
                            break;
                        }
                        Err(_) => {
                            if !batch.is_empty() || !evicted.is_empty() {
                                let send_batch = std::mem::take(&mut batch);
                                let send_evicted = std::mem::take(&mut evicted);
                                let w = w_flush.clone();
                                let ridx = row_idx_flush.clone();
                                let _ = slint::invoke_from_event_loop(move || {
                                    if let Some(win) = w.upgrade() {
                                        apply_icons_batch_ui(
                                            &win,
                                            &send_batch,
                                            &send_evicted,
                                            &ridx,
                                        );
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
                        let ev = mem_c.lock().unwrap().insert(key.clone(), decoded.clone());
                        let _ = tx_c.send((key.clone(), decoded, ev));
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

pub fn apply_icons_batch_ui(
    win: &MainWindow,
    batch: &[(String, DecodedRgba)],
    evicted: &[String],
    row_index: &Arc<Mutex<HashMap<String, usize>>>,
) {
    if batch.is_empty() && evicted.is_empty() {
        return;
    }
    let batch_keys: HashSet<&str> = batch.iter().map(|(k, _)| k.as_str()).collect();
    let (idx_snapshot, evicted_indices) = {
        let index = row_index.lock().unwrap();
        let snap: Vec<(String, Option<usize>, slint::Image)> = batch
            .iter()
            .map(|(k, rgba)| (k.clone(), index.get(k).copied(), rgba.to_slint_image()))
            .collect();
        let ev: Vec<(String, usize)> = evicted
            .iter()
            .filter(|k| !batch_keys.contains(k.as_str()))
            .filter_map(|k| index.get(k).copied().map(|idx| (k.clone(), idx)))
            .collect();
        (snap, ev)
    };

    let model = win.get_catalog_items();
    let gmodel = win.get_catalog_grid_rows();
    let vec_items = model.as_any().downcast_ref::<VecModel<UiAppItem>>();
    let vec_rows = gmodel.as_any().downcast_ref::<VecModel<UiAppGridRow>>();

    let mut dirty_grid_rows: HashMap<usize, UiAppGridRow> = HashMap::new();

    // Release Slint image handles for icons evicted from IconMemCache so model RSS stays bounded.
    for (ev_key, idx) in &evicted_indices {
        if let Some(vi) = vec_items
            && let Some(mut row) = vi.row_data(*idx)
            && row.has_icon
            && row.full_name.as_str().eq_ignore_ascii_case(ev_key)
        {
            row.icon = slint::Image::default();
            row.has_icon = false;
            vi.set_row_data(*idx, row);
        }
        if let Some(vr) = vec_rows {
            let grid_row_idx = *idx / 3;
            let slot = *idx % 3;
            let entry = dirty_grid_rows
                .entry(grid_row_idx)
                .or_insert_with(|| vr.row_data(grid_row_idx).unwrap_or_default());
            match slot {
                0 if entry.item0.has_icon
                    && entry.item0.full_name.as_str().eq_ignore_ascii_case(ev_key) =>
                {
                    entry.item0.icon = slint::Image::default();
                    entry.item0.has_icon = false;
                }
                1 if entry.has1
                    && entry.item1.has_icon
                    && entry.item1.full_name.as_str().eq_ignore_ascii_case(ev_key) =>
                {
                    entry.item1.icon = slint::Image::default();
                    entry.item1.has_icon = false;
                }
                2 if entry.has2
                    && entry.item2.has_icon
                    && entry.item2.full_name.as_str().eq_ignore_ascii_case(ev_key) =>
                {
                    entry.item2.icon = slint::Image::default();
                    entry.item2.has_icon = false;
                }
                _ => {}
            }
        }
    }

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

#[derive(Clone)]
enum ReadmeImageEntry {
    Loaded(DecodedRgba),
    Failed(Instant),
}

pub(crate) struct ReadmeImageMemCache {
    map: HashMap<String, ReadmeImageEntry>,
    order: VecDeque<String>,
}

impl ReadmeImageMemCache {
    pub(crate) fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(crate) fn get(&mut self, url: &str) -> Option<Option<DecodedRgba>> {
        match self.map.get(url).cloned()? {
            ReadmeImageEntry::Loaded(img) => {
                if let Some(pos) = self.order.iter().position(|k| k == url) {
                    self.order.remove(pos);
                    self.order.push_back(url.to_string());
                }
                Some(Some(img))
            }
            ReadmeImageEntry::Failed(at) => {
                if at.elapsed() >= NEGATIVE_IMAGE_CACHE_TTL {
                    self.remove_entry(url);
                    None
                } else {
                    Some(None)
                }
            }
        }
    }

    fn remove_entry(&mut self, url: &str) {
        self.map.remove(url);
        if let Some(pos) = self.order.iter().position(|k| k == url) {
            self.order.remove(pos);
        }
    }

    pub(crate) fn contains_valid(&mut self, url: &str) -> bool {
        match self.map.get(url) {
            Some(ReadmeImageEntry::Loaded(_)) => true,
            Some(ReadmeImageEntry::Failed(at)) => {
                if at.elapsed() >= NEGATIVE_IMAGE_CACHE_TTL {
                    self.remove_entry(url);
                    false
                } else {
                    true
                }
            }
            None => false,
        }
    }

    pub(crate) fn insert(&mut self, url: String, val: Option<DecodedRgba>) {
        let entry = match val {
            Some(img) => ReadmeImageEntry::Loaded(img),
            None => ReadmeImageEntry::Failed(Instant::now()),
        };
        self.insert_entry(url, entry);
    }

    #[cfg(test)]
    pub(crate) fn insert_failed_at(&mut self, url: String, at: Instant) {
        self.insert_entry(url, ReadmeImageEntry::Failed(at));
    }

    fn insert_entry(&mut self, url: String, entry: ReadmeImageEntry) {
        if let Some(pos) = self.order.iter().position(|k| k == &url) {
            self.order.remove(pos);
        } else {
            while self.map.len() >= MAX_MEM_README_IMAGES {
                if let Some(oldest) = self.order.pop_front() {
                    self.map.remove(&oldest);
                } else {
                    break;
                }
            }
        }
        self.order.push_back(url.clone());
        self.map.insert(url, entry);
    }

    pub(crate) fn clear_failed(&mut self) {
        let failed_keys: Vec<String> = self
            .map
            .iter()
            .filter(|(_, v)| matches!(v, ReadmeImageEntry::Failed(_)))
            .map(|(k, _)| k.clone())
            .collect();
        for key in failed_keys {
            self.remove_entry(&key);
        }
    }

    fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
}

/// Async cached inline README image loader (disk via ImageCache + bounded LRU in-memory RGBA cache).
#[derive(Clone)]
pub struct ReadmeImageLoader {
    cache: ImageCache,
    handle: tokio::runtime::Handle,
    mem: Arc<Mutex<ReadmeImageMemCache>>,
    in_flight: Arc<Mutex<HashSet<String>>>,
    sem: Arc<tokio::sync::Semaphore>,
}

impl ReadmeImageLoader {
    pub fn new(cache: ImageCache, handle: tokio::runtime::Handle) -> Self {
        Self {
            cache,
            handle,
            mem: Arc::new(Mutex::new(ReadmeImageMemCache::new())),
            in_flight: Arc::new(Mutex::new(HashSet::new())),
            sem: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }

    pub fn get_cached(&self, url: &str) -> Option<Option<DecodedRgba>> {
        self.mem.lock().unwrap().get(url)
    }

    pub fn clear_failed(&self) {
        self.mem.lock().unwrap().clear_failed();
    }

    pub fn clear_memory(&self) {
        self.mem.lock().unwrap().clear();
    }

    pub fn prefetch_urls(&self, weak: slint::Weak<MainWindow>, urls: Vec<String>) {
        let mut to_fetch = Vec::new();
        {
            let mut mem = self.mem.lock().unwrap();
            let mut inflight = self.in_flight.lock().unwrap();
            for url in urls {
                if url.is_empty() || mem.contains_valid(&url) || inflight.contains(&url) {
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
                mem_c.lock().unwrap().insert(url.clone(), fetched.clone());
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

pub fn compute_inline_image_height(width: u32, height: u32) -> i32 {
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

pub fn apply_readme_image_ui(win: &MainWindow, url: &str, decoded: Option<&DecodedRgba>) {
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
        if let Some(mut row) = vec_model.row_data(idx)
            && row.kind == "image"
            && row.url.as_str() == url
        {
            if let Some(ref img) = slint_img {
                row.img = img.clone();
            }
            row.img_state = img_state;
            row.img_height = img_height;
            vec_model.set_row_data(idx, row);
        }
    }
}
