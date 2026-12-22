use anyhow::{Result, anyhow};
use reqwest::Client;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;

const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;
const MAX_DISK_CACHE_BYTES: u64 = 150 * 1024 * 1024;
const TARGET_DISK_CACHE_BYTES: u64 = 120 * 1024 * 1024;
const NEGATIVE_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_NEGATIVE_ENTRIES: usize = 512;

#[derive(Debug, Clone)]
pub struct DecodedRgba {
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

impl DecodedRgba {
    pub fn to_slint_image(&self) -> slint::Image {
        let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
            &self.bytes,
            self.width,
            self.height,
        );
        slint::Image::from_rgba8(buf)
    }
}

#[derive(Clone)]
pub struct ImageCache {
    http: Client,
    dir: PathBuf,
    writes_since_prune: Arc<AtomicUsize>,
    tmp_seq: Arc<AtomicU64>,
    in_flight: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    failed: Arc<Mutex<HashMap<String, Instant>>>,
}

impl ImageCache {
    pub fn new() -> Result<Self> {
        let dir = dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("gitshelf")
            .join("images");
        Self::with_dir(dir)
    }

    pub fn with_dir(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir)?;
        let http = crate::http::image_client()?;
        let dir_bg = dir.clone();
        std::thread::spawn(move || {
            let _ = prune_disk_cache(&dir_bg, MAX_DISK_CACHE_BYTES, TARGET_DISK_CACHE_BYTES);
        });
        Ok(Self {
            http,
            dir,
            writes_since_prune: Arc::new(AtomicUsize::new(0)),
            tmp_seq: Arc::new(AtomicU64::new(1)),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            failed: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn cache_path(&self, url: &str) -> PathBuf {
        let hash = crate::http::stable_hash_hex(&[url]);
        self.dir.join(format!("{hash}.img"))
    }

    pub fn disk_size_bytes(&self) -> u64 {
        fs::read_dir(&self.dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.metadata().ok())
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .sum()
    }

    pub fn clear_disk_cache(&self) -> Result<()> {
        self.failed.lock().unwrap().clear();
        for entry in fs::read_dir(&self.dir)?.flatten() {
            let path = entry.path();
            if entry.metadata().is_ok_and(|m| m.is_file()) {
                let _ = fs::remove_file(&path);
            }
        }
        Ok(())
    }

    fn is_negatively_cached(&self, url: &str) -> bool {
        let mut map = self.failed.lock().unwrap();
        if let Some(ts) = map.get(url).copied() {
            if ts.elapsed() < NEGATIVE_CACHE_TTL {
                return true;
            }
            map.remove(url);
        }
        false
    }

    fn record_failure(&self, url: &str) {
        let mut map = self.failed.lock().unwrap();
        if map.len() >= MAX_NEGATIVE_ENTRIES {
            let now = Instant::now();
            map.retain(|_, ts| now.saturating_duration_since(*ts) < NEGATIVE_CACHE_TTL);
            if map.len() >= MAX_NEGATIVE_ENTRIES {
                map.clear();
            }
        }
        map.insert(url.to_string(), Instant::now());
    }

    /// Fetches, caches (atomically on disk with in-flight deduplication and 404 negative cache),
    /// and decodes an image off the async runtime.
    pub async fn fetch_rgba(&self, url: &str, max_dim: u32) -> Result<DecodedRgba> {
        let raw_bytes = self.fetch_raw_bytes(url).await?;
        tokio::task::spawn_blocking(move || decode_image_bytes(&raw_bytes, max_dim))
            .await
            .map_err(|e| anyhow!("image decode task failed: {e}"))?
    }

    /// Returns raw encoded bytes from disk cache or network (useful for saving app icons).
    pub async fn fetch_raw_bytes(&self, url: &str) -> Result<Vec<u8>> {
        if self.is_negatively_cached(url) {
            return Err(anyhow!("Image recently failed (negative cache)"));
        }
        let path = self.cache_path(url);

        loop {
            if path.exists() {
                let p = path.clone();
                if let Ok(bytes) = tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                    let meta = fs::metadata(&p)?;
                    if meta.len() as usize > MAX_IMAGE_BYTES {
                        return Err(anyhow!("Cached image too large ({} bytes)", meta.len()));
                    }
                    Ok(fs::read(&p)?)
                })
                .await
                .map_err(|e| anyhow!("cache read task failed: {e}"))?
                {
                    return Ok(bytes);
                }
            }

            // Coalesce concurrent requests for the same URL using a `watch` channel so
            // waiters subscribed under the lock can never miss a completion signal.
            let wait_rx = {
                let mut inflight = self.in_flight.lock().unwrap();
                if let Some(existing) = inflight.get(url) {
                    Some(existing.subscribe())
                } else {
                    let (tx, _rx) = watch::channel(false);
                    inflight.insert(url.to_string(), tx);
                    None
                }
            };

            if let Some(mut rx) = wait_rx {
                let _ = rx.wait_for(|done| *done).await;
                if self.is_negatively_cached(url) {
                    return Err(anyhow!("Image download failed"));
                }
                continue;
            }

            // We own the in-flight slot; ensure waiters are always woken on drop/exit
            struct InFlightGuard {
                url: String,
                map: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
            }
            impl Drop for InFlightGuard {
                fn drop(&mut self) {
                    if let Some(tx) = self.map.lock().unwrap().remove(&self.url) {
                        let _ = tx.send(true);
                    }
                }
            }
            let _guard = InFlightGuard {
                url: url.to_string(),
                map: self.in_flight.clone(),
            };

            let fetched = self.download_bytes(url).await;
            match fetched {
                Ok(bytes) => {
                    let write_path = path.clone();
                    let write_bytes = bytes.clone();
                    let dir_for_prune = self.dir.clone();
                    let seq = self.tmp_seq.fetch_add(1, Ordering::Relaxed);
                    let should_prune =
                        self.writes_since_prune.fetch_add(1, Ordering::Relaxed) % 64 == 63;
                    let _ = tokio::task::spawn_blocking(move || {
                        let tmp =
                            write_path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
                        if fs::write(&tmp, &write_bytes).is_ok() {
                            if fs::rename(&tmp, &write_path).is_err() {
                                let _ = fs::remove_file(&tmp);
                            }
                        } else {
                            let _ = fs::remove_file(&tmp);
                        }
                        if should_prune {
                            let _ = prune_disk_cache(
                                &dir_for_prune,
                                MAX_DISK_CACHE_BYTES,
                                TARGET_DISK_CACHE_BYTES,
                            );
                        }
                    })
                    .await;
                    return Ok(bytes);
                }
                Err(err) => {
                    self.record_failure(url);
                    return Err(err);
                }
            }
        }
    }

    async fn download_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let mut resp = self.http.get(url).send().await?;
        if !resp.status().is_success() {
            return Err(anyhow!("Image HTTP {}", resp.status()));
        }
        if let Some(len) = resp.content_length()
            && len as usize > MAX_IMAGE_BYTES
        {
            return Err(anyhow!("Image too large ({len} bytes)"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if bytes.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
                return Err(anyhow!("Image exceeded max size limit"));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

pub fn decode_image_bytes(bytes: &[u8], max_dim: u32) -> Result<DecodedRgba> {
    let head = std::str::from_utf8(&bytes[..bytes.len().min(256)]).unwrap_or("");
    if head.trim_start().starts_with("<svg") || head.contains("<svg") {
        return render_svg_bytes(bytes, max_dim);
    }

    let img = image::load_from_memory(bytes)?;
    let resized = if img.width() > max_dim || img.height() > max_dim {
        img.thumbnail(max_dim, max_dim)
    } else {
        img
    };
    let rgba = resized.to_rgba8();
    Ok(DecodedRgba {
        width: rgba.width(),
        height: rgba.height(),
        bytes: rgba.into_raw(),
    })
}

fn render_svg_bytes(bytes: &[u8], max_dim: u32) -> Result<DecodedRgba> {
    let opts = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &opts)?;
    let sz = tree.size();
    let scale = (max_dim as f32 / sz.width().max(sz.height()).max(1.0)).min(2.0);
    let w = ((sz.width() * scale).ceil() as u32).clamp(1, max_dim);
    let h = ((sz.height() * scale).ceil() as u32).clamp(1, max_dim);
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)
        .ok_or_else(|| anyhow!("failed allocating svg pixmap"))?;
    let transform = resvg::tiny_skia::Transform::from_scale(
        w as f32 / sz.width().max(1.0),
        h as f32 / sz.height().max(1.0),
    );
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    Ok(DecodedRgba {
        width: w,
        height: h,
        bytes: pixmap.take(),
    })
}

/// Evicts oldest cached image files (by mtime) when total disk usage exceeds `max_bytes`,
/// shrinking down to `target_bytes`.
pub fn prune_disk_cache(dir: &Path, max_bytes: u64, target_bytes: u64) -> Result<usize> {
    let mut entries: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total = 0u64;
    for entry in fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            let len = meta.len();
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            total = total.saturating_add(len);
            entries.push((path, len, mtime));
        }
    }
    if total <= max_bytes {
        return Ok(0);
    }
    entries.sort_by_key(|(_, _, mtime)| *mtime);
    let mut removed = 0usize;
    for (path, len, _) in entries {
        if total <= target_bytes {
            break;
        }
        if fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn prunes_oldest_disk_cache_files_when_exceeding_limit() {
        let dir = TempDir::new().unwrap();
        for i in 0..5 {
            let p = dir.path().join(format!("img_{i}.img"));
            fs::write(&p, vec![i as u8; 1000]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let removed = prune_disk_cache(dir.path(), 3500, 2500).unwrap();
        assert_eq!(removed, 3);
        assert!(!dir.path().join("img_0.img").exists());
        assert!(!dir.path().join("img_1.img").exists());
        assert!(!dir.path().join("img_2.img").exists());
        assert!(dir.path().join("img_3.img").exists());
        assert!(dir.path().join("img_4.img").exists());
    }

    #[tokio::test]
    async fn deduplicates_concurrent_downloads_and_negative_caches_404() {
        let server = MockServer::start().await;
        let dir = TempDir::new().unwrap();
        let cache = ImageCache::with_dir(dir.path().to_path_buf()).unwrap();

        let svg = b"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'><rect width='16' height='16' fill='red'/></svg>";
        Mock::given(method("GET"))
            .and(path("/ok.svg"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_millis(40))
                    .set_body_bytes(svg.as_slice()),
            )
            .expect(1)
            .mount(&server)
            .await;

        let ok_url = format!("{}/ok.svg", server.uri());
        let (r1, r2, r3) = tokio::join!(
            cache.fetch_rgba(&ok_url, 64),
            cache.fetch_rgba(&ok_url, 64),
            cache.fetch_rgba(&ok_url, 64)
        );
        assert!(r1.is_ok() && r2.is_ok() && r3.is_ok());
        assert!(cache.disk_size_bytes() > 0);

        Mock::given(method("GET"))
            .and(path("/missing.png"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;

        let bad_url = format!("{}/missing.png", server.uri());
        assert!(cache.fetch_rgba(&bad_url, 64).await.is_err());
        // Second attempt must hit negative cache without a network request
        assert!(cache.fetch_rgba(&bad_url, 64).await.is_err());

        cache.clear_disk_cache().unwrap();
        assert_eq!(cache.disk_size_bytes(), 0);
    }

    #[tokio::test]
    async fn in_flight_waiter_never_hangs_if_owner_finishes_before_await() {
        let dir = TempDir::new().unwrap();
        let cache = ImageCache::with_dir(dir.path().to_path_buf()).unwrap();
        let url = "https://example.test/race.png";

        // Simulate owner inserting in-flight slot, waiter subscribing under lock,
        // and owner completing & dropping the sender BEFORE waiter awaits.
        let (tx, _rx) = watch::channel(false);
        cache.in_flight.lock().unwrap().insert(url.to_string(), tx);
        let mut waiter_rx = cache
            .in_flight
            .lock()
            .unwrap()
            .get(url)
            .unwrap()
            .subscribe();
        if let Some(owner_tx) = cache.in_flight.lock().unwrap().remove(url) {
            let _ = owner_tx.send(true);
        }

        let res = tokio::time::timeout(Duration::from_millis(100), async move {
            let _ = waiter_rx.wait_for(|done| *done).await;
        })
        .await;
        assert!(
            res.is_ok(),
            "waiter hung after owner completed before await"
        );
    }
}
