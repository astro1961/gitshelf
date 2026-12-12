use anyhow::{Result, anyhow};
use reqwest::Client;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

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
}

impl ImageCache {
    pub fn new() -> Result<Self> {
        let dir = dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("omastore")
            .join("images");
        fs::create_dir_all(&dir)?;
        let http = Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .build()?;
        Ok(Self { http, dir })
    }

    pub async fn fetch_rgba(&self, url: &str, max_dim: u32) -> Result<DecodedRgba> {
        let path = self.cache_path(url);
        let raw_bytes = if path.exists() {
            fs::read(&path)?
        } else {
            let resp = self
                .http
                .get(url)
                .header("User-Agent", "omastore/0.1.0")
                .send()
                .await?;
            if !resp.status().is_success() {
                return Err(anyhow!("Image HTTP {}", resp.status()));
            }
            let bytes = resp.bytes().await?.to_vec();
            let _ = fs::write(&path, &bytes);
            bytes
        };

        decode_image_bytes(&raw_bytes, max_dim)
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
