//! Album art: fetched once, kept on disk, decoded by egui on demand.
//!
//! [`ArtLoader`] plugs into egui's image pipeline as a bytes loader for
//! `http(s)` URIs, so every view simply asks for `ui.image(url)`. The first
//! request for a URL starts a background download (or a disk-cache read);
//! until it lands egui shows a placeholder. Entries that no view has drawn
//! for a while are evicted so a long browsing session does not accumulate
//! textures without bound.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, LoadError};
use sha1::{Digest, Sha1};
use tokio::sync::watch;

const STALE_AFTER: Duration = Duration::from_secs(150);
const RETRY_FAILED_AFTER: Duration = Duration::from_secs(2 * 60);
const MAX_ART_BYTES: usize = 8 * 1024 * 1024;
const DISK_BUDGET: u64 = 256 * 1024 * 1024;

type ArtResult = Result<Arc<[u8]>, String>;
type PendingArt = watch::Receiver<Option<ArtResult>>;

enum Entry {
    Pending {
        result: PendingArt,
        repaint: Option<egui::Context>,
    },
    Ready {
        bytes: Arc<[u8]>,
        last_used: Instant,
    },
    Failed {
        error: String,
        at: Instant,
    },
}

struct Inner {
    entries: Mutex<HashMap<String, Entry>>,
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
    cache_dir: PathBuf,
}

#[derive(Clone)]
pub struct ArtLoader {
    inner: Arc<Inner>,
}

impl ArtLoader {
    pub fn new(http: reqwest::Client, runtime: tokio::runtime::Handle, cache_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&cache_dir);
        Self {
            inner: Arc::new(Inner {
                entries: Mutex::new(HashMap::new()),
                http,
                runtime,
                cache_dir,
            }),
        }
    }

    /// Bytes for `url`, from memory, disk, or the network.
    pub async fn fetch(&self, url: &str) -> Result<Arc<[u8]>, String> {
        let mut pending = {
            let mut entries = self.inner.entries.lock().unwrap_or_else(|p| p.into_inner());
            match entries.get_mut(url) {
                Some(Entry::Ready { bytes, last_used }) => {
                    *last_used = Instant::now();
                    return Ok(Arc::clone(bytes));
                }
                Some(Entry::Pending { result, .. }) => result.clone(),
                Some(Entry::Failed { error, at }) if at.elapsed() <= RETRY_FAILED_AFTER => {
                    return Err(error.clone());
                }
                _ => self.inner.start(&mut entries, url, None),
            }
        };
        let result = pending
            .wait_for(Option::is_some)
            .await
            .map_err(|_| "artwork request did not complete".to_string())?;
        result.as_ref().expect("completed artwork request").clone()
    }

    /// Drops artwork no view has drawn recently, freeing bytes and textures.
    pub fn evict_stale(&self, ctx: &egui::Context) {
        let stale: Vec<String> = {
            let entries = self.inner.entries.lock().unwrap_or_else(|p| p.into_inner());
            entries
                .iter()
                .filter_map(|(url, entry)| match entry {
                    Entry::Ready { last_used, .. } if last_used.elapsed() > STALE_AFTER => {
                        Some(url.clone())
                    }
                    Entry::Failed { at, .. } if at.elapsed() > RETRY_FAILED_AFTER => {
                        Some(url.clone())
                    }
                    _ => None,
                })
                .collect()
        };
        for url in stale {
            ctx.forget_image(&url);
        }
    }

    pub fn clear_disk_cache(&self) -> std::io::Result<u64> {
        let mut removed = 0;
        for entry in std::fs::read_dir(&self.inner.cache_dir)? {
            let entry = entry?;
            if entry.file_type()?.is_file() {
                let length = entry.metadata().map(|m| m.len()).unwrap_or(0);
                if std::fs::remove_file(entry.path()).is_ok() {
                    removed += length;
                }
            }
        }
        Ok(removed)
    }

    pub fn prune_disk_cache(&self) -> std::io::Result<u64> {
        let mut files = Vec::new();
        let mut total = 0u64;
        for entry in std::fs::read_dir(&self.inner.cache_dir)?.flatten() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_file() {
                total = total.saturating_add(metadata.len());
                let modified = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);
                files.push((modified, metadata.len(), entry.path()));
            }
        }
        files.sort();
        let mut removed = 0u64;
        for (_, length, path) in files {
            if total <= DISK_BUDGET {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total -= length;
                removed += length;
            }
        }
        Ok(removed)
    }
}

impl Inner {
    fn cache_path(&self, url: &str) -> PathBuf {
        let digest = Sha1::digest(url.as_bytes());
        let mut name = String::with_capacity(40);
        for byte in digest {
            use std::fmt::Write;
            let _ = write!(name, "{byte:02x}");
        }
        self.cache_dir.join(name)
    }

    async fn download(&self, url: &str) -> ArtResult {
        let mut response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|error| error.to_string())?;
        if !response.status().is_success() {
            return Err(format!("artwork request failed: {}", response.status()));
        }
        let length = response.content_length().unwrap_or_default();
        if length > MAX_ART_BYTES as u64 {
            return Err("artwork is too large".to_string());
        }
        let mut bytes = Vec::with_capacity(length as usize);
        while let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? {
            if chunk.len() > MAX_ART_BYTES - bytes.len() {
                return Err("artwork is too large".to_string());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(Arc::from(bytes))
    }

    fn start(
        self: &Arc<Self>,
        entries: &mut HashMap<String, Entry>,
        url: &str,
        repaint: Option<egui::Context>,
    ) -> PendingArt {
        let (finished, pending) = watch::channel(None);
        let url = url.to_owned();
        entries.insert(
            url.clone(),
            Entry::Pending {
                result: pending.clone(),
                repaint,
            },
        );
        let request = pending.clone();
        let loader = Arc::clone(self);
        self.runtime.spawn(async move {
            let path = loader.cache_path(&url);
            let cached = tokio::task::spawn_blocking({
                let path = path.clone();
                move || read_cached_art(&path)
            })
            .await
            .ok()
            .flatten();
            let downloaded = cached.is_none();
            let result = match cached {
                Some(bytes) => Ok(bytes),
                None => loader.download(&url).await,
            };
            if let Some(repaint) = loader.finish(&url, &request, &result) {
                if downloaded && let Ok(bytes) = &result {
                    let bytes = Arc::clone(bytes);
                    loader
                        .runtime
                        .spawn_blocking(move || cache_art(&path, &bytes));
                }
                if let Some(ctx) = repaint {
                    ctx.request_repaint();
                }
            }
            finished.send_replace(Some(result));
        });
        pending
    }

    fn finish(
        &self,
        url: &str,
        request: &PendingArt,
        result: &ArtResult,
    ) -> Option<Option<egui::Context>> {
        let mut entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        let entry = entries.get_mut(url)?;
        let Entry::Pending {
            result: current,
            repaint,
        } = entry
        else {
            return None;
        };
        if !current.same_channel(request) {
            return None;
        }
        let repaint = repaint.take();
        *entry = match result {
            Ok(bytes) => Entry::Ready {
                bytes: Arc::clone(bytes),
                last_used: Instant::now(),
            },
            Err(error) => Entry::Failed {
                error: error.clone(),
                at: Instant::now(),
            },
        };
        Some(repaint)
    }
}

fn read_cached_art(path: &Path) -> Option<Arc<[u8]>> {
    let file = std::fs::File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    if length == 0 || length > MAX_ART_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(length as usize);
    file.take(MAX_ART_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (!bytes.is_empty() && bytes.len() <= MAX_ART_BYTES).then(|| Arc::from(bytes))
}

fn cache_art(path: &Path, bytes: &[u8]) {
    let temporary = path.with_extension(format!("{}.part", rand::random::<u64>()));
    if std::fs::write(&temporary, bytes)
        .and_then(|()| std::fs::rename(&temporary, path))
        .is_err()
    {
        let _ = std::fs::remove_file(temporary);
    }
}

impl BytesLoader for ArtLoader {
    fn id(&self) -> &'static str {
        "oxidify::ArtLoader"
    }

    fn load(&self, ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !(uri.starts_with("https://") || uri.starts_with("http://")) {
            return Err(LoadError::NotSupported);
        }
        let mut entries = self.inner.entries.lock().unwrap_or_else(|p| p.into_inner());
        match entries.get_mut(uri) {
            Some(Entry::Ready { bytes, last_used }) => {
                *last_used = Instant::now();
                Ok(BytesPoll::Ready {
                    size: None,
                    bytes: Bytes::Shared(Arc::clone(bytes)),
                    mime: None,
                })
            }
            Some(Entry::Pending { repaint, .. }) => {
                if repaint.as_ref() != Some(ctx) {
                    *repaint = Some(ctx.clone());
                }
                Ok(BytesPoll::Pending { size: None })
            }
            Some(Entry::Failed { error, at }) if at.elapsed() <= RETRY_FAILED_AFTER => {
                Err(LoadError::Loading(error.clone()))
            }
            _ => {
                self.inner.start(&mut entries, uri, Some(ctx.clone()));
                Ok(BytesPoll::Pending { size: None })
            }
        }
    }

    fn forget(&self, uri: &str) {
        self.inner
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(uri);
    }

    fn forget_all(&self) {
        self.inner
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    fn byte_size(&self) -> usize {
        self.inner
            .entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .map(|entry| match entry {
                Entry::Ready { bytes, .. } => bytes.len(),
                _ => 0,
            })
            .sum()
    }
}

/// A colour that represents an album cover, suitable for tinting a dark or
/// light surface: the most common saturated hue, with its lightness pulled
/// into a range that still reads as a background.
pub fn accent_color(bytes: &[u8]) -> Option<[u8; 3]> {
    let decoded = image::load_from_memory(bytes).ok()?;
    let small = decoded.thumbnail(48, 48).to_rgb8();
    let mut buckets: HashMap<(u8, u8, u8), (u64, [u64; 3])> = HashMap::new();
    for pixel in small.pixels() {
        let [r, g, b] = pixel.0;
        let (max, min) = (r.max(g).max(b) as f32, r.min(g).min(b) as f32);
        let saturation = if max == 0.0 { 0.0 } else { (max - min) / max };
        let lightness = (max + min) / 510.0;
        // Weight toward vivid mid-tones so black borders and white text lose.
        let weight = (1.0 + saturation * 6.0) * (1.0 - (lightness - 0.5).abs() * 1.4).max(0.05);
        let weight = (weight * 100.0) as u64;
        let key = (r >> 4, g >> 4, b >> 4);
        let bucket = buckets.entry(key).or_insert((0, [0, 0, 0]));
        bucket.0 += weight;
        bucket.1[0] += r as u64 * weight;
        bucket.1[1] += g as u64 * weight;
        bucket.1[2] += b as u64 * weight;
    }
    let (_, (weight, sum)) = buckets.into_iter().max_by_key(|(_, (weight, _))| *weight)?;
    if weight == 0 {
        return None;
    }
    Some([
        (sum[0] / weight) as u8,
        (sum[1] / weight) as u8,
        (sum[2] / weight) as u8,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_color_finds_dominant_hue() {
        let mut image = image::RgbImage::new(16, 16);
        for (x, _, pixel) in image.enumerate_pixels_mut() {
            *pixel = if x < 12 {
                image::Rgb([20, 120, 200])
            } else {
                image::Rgb([255, 255, 255])
            };
        }
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let color = accent_color(&bytes).unwrap();
        assert!(
            color[2] > color[0],
            "expected the blue field, got {color:?}"
        );
    }
}
