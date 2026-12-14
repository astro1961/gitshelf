use anyhow::{Result, anyhow};
use reqwest::Client;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

const MAX_IMAGE_BYTES: usize = 12 * 1024 * 1024;
const MAX_DISK_CACHE_BYTES: u64 = 150 * 1024 * 1024;
const TARGET_DISK_CACHE_BYTES: u64 = 120 * 1024 * 1024;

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
}

impl ImageCache {
    pub fn new() -> Result<Self> {
        let dir = dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("gitshelf")
            .join("images");
        fs::create_dir_all(&dir)?;
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()?;
        let dir_bg = dir.clone();
        std::thread::spawn(move || {
            let _ = prune_disk_cache(&dir_bg, MAX_DISK_CACHE_BYTES, TARGET_DISK_CACHE_BYTES);
        });
        Ok(Self {
            http,
            dir,
            writes_since_prune: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub async fn fetch_rgba(&self, url: &str, max_dim: u32) -> Result<DecodedRgba> {
        let path = self.cache_path(url);
        let raw_bytes = if path.exists() {
            let p = path.clone();
            tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
                let meta = fs::metadata(&p)?;
                if meta.len() as usize > MAX_IMAGE_BYTES {
                    return Err(anyhow!("Cached image too large ({} bytes)", meta.len()));
                }
                Ok(fs::read(&p)?)
            })
            .await
            .map_err(|e| anyhow!("cache read task failed: {e}"))??
        } else {
            let mut resp = self
                .http
                .get(url)
                .header("User-Agent", "gitshelf/0.1.0")
                .send()
                .await?;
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
            let write_path = path.clone();
            let write_bytes = bytes.clone();
            let dir_for_prune = self.dir.clone();
            let should_prune = self.writes_since_prune.fetch_add(1, Ordering::Relaxed) % 64 == 63;
            let _ = tokio::task::spawn_blocking(move || {
                let _ = fs::write(&write_path, &write_bytes);
                if should_prune {
                    let _ = prune_disk_cache(
                        &dir_for_prune,
                        MAX_DISK_CACHE_BYTES,
                        TARGET_DISK_CACHE_BYTES,
                    );
                }
            })
            .await;
            bytes
        };

        // Offload CPU-heavy PNG/JPEG/WebP/SVG decoding & resizing off Tokio's async I/O threads
        tokio::task::spawn_blocking(move || decode_image_bytes(&raw_bytes, max_dim))
            .await
            .map_err(|e| anyhow!("image decode task failed: {e}"))?
    }

    fn cache_path(&self, url: &str) -> PathBuf {
        let mut h = DefaultHasher::new();
        url.hash(&mut h);
        self.dir.join(format!("{:016x}.img", h.finish()))
    }
}

pub fn decode_image_bytes(bytes: &[u8], max_dim: u32) -> Result<DecodedRgba> {
    // Check if SVG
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

    #[test]
    fn prunes_oldest_disk_cache_files_when_exceeding_limit() {
        let dir = TempDir::new().unwrap();
        for i in 0..5 {
            let p = dir.path().join(format!("img_{i}.img"));
            fs::write(&p, vec![i as u8; 1000]).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        // Total 5000 bytes, cap 3500, target 2500 -> should evict oldest 3 files (leaving 2000 bytes)
        let removed = prune_disk_cache(dir.path(), 3500, 2500).unwrap();
        assert_eq!(removed, 3);
        assert!(!dir.path().join("img_0.img").exists());
        assert!(!dir.path().join("img_1.img").exists());
        assert!(!dir.path().join("img_2.img").exists());
        assert!(dir.path().join("img_3.img").exists());
        assert!(dir.path().join("img_4.img").exists());
    }
}
