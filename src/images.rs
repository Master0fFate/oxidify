//! Album art: fetched once, kept on disk, decoded by egui on demand.
//!
//! [`ArtLoader`] plugs into egui's image pipeline as a bytes loader for
//! `http(s)` URIs, so every view simply asks for `ui.image(url)`. The first
//! request for a URL starts a background download (or a disk-cache read);
//! until it lands egui shows a placeholder. Entries that no view has drawn
//! for a while are evicted so a long browsing session does not accumulate
//! textures without bound.

use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, LoadError};
use sha1::{Digest, Sha1};
use tokio::sync::watch;

const MAX_ACTIVE_ART: usize = 8;
const MAX_QUEUED_ART: usize = 128;
const MAX_SPECULATIVE_ART: usize = 32;
const MAX_ACTIVE_SPECULATIVE_ART: usize = 2;
const QUEUED_ART_STALE_AFTER: Duration = Duration::from_secs(30);
const MAX_FAILED_ART: usize = 256;
const ART_TIMEOUT: Duration = Duration::from_secs(45);
const STALE_AFTER: Duration = Duration::from_secs(150);
const RETRY_FAILED_AFTER: Duration = Duration::from_secs(2 * 60);
const MAX_ART_BYTES: usize = 8 * 1024 * 1024;
const DISK_BUDGET: u64 = 256 * 1024 * 1024;
const PLAYLIST_COVER_PREFIX: &str = "playlist-cover://";
const MAX_COVER_SOURCE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_COVER_SIDE: u32 = 512;
const YOUTUBE_THUMBNAIL_BASE: &str = "https://i.ytimg.com/vi/";
const YOUTUBE_THUMBNAIL_SUFFIX: &str = "/hqdefault.jpg";
const YOUTUBE_CROP_CACHE: &[u8] = b"youtube-square-v2\0";
const YOUTUBE_CROP_CACHE_V1: &[u8] = b"youtube-square-v1\0";
const MAX_YOUTUBE_THUMBNAIL_SIDE: u32 = 256;

pub(crate) fn youtube_thumbnail_url(id: &str) -> Option<String> {
    crate::util::valid_youtube_id(id)
        .then(|| format!("{YOUTUBE_THUMBNAIL_BASE}{id}{YOUTUBE_THUMBNAIL_SUFFIX}"))
}

pub(crate) fn is_youtube_thumbnail(url: &str) -> bool {
    url.strip_prefix(YOUTUBE_THUMBNAIL_BASE)
        .and_then(|path| path.strip_suffix(YOUTUBE_THUMBNAIL_SUFFIX))
        .is_some_and(crate::util::valid_youtube_id)
}

pub(crate) fn youtube_playlist_cover(raw: &str, expected_id: Option<&str>) -> Option<url::Url> {
    if raw.len() > 2048 || raw.chars().any(|ch| ch.is_control()) {
        return None;
    }
    let mut url = url::Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !matches!(url.host_str()?, "i.ytimg.com" | "i9.ytimg.com")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let mut path = url.path_segments()?;
    let family = path.next()?;
    let id = path.next()?;
    let filename = path.next()?;
    if !matches!(family, "pl_c" | "s_p")
        || !(2..=128).contains(&id.len())
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        || expected_id.is_some_and(|expected| id != expected)
        || filename.is_empty()
        || path.next().is_some()
        || (family == "s_p" && filename == "maxresdefault.jpg" && url.query().is_none())
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

pub(crate) fn playlist_cover_url(id: u64) -> String {
    format!("{PLAYLIST_COVER_PREFIX}{id}.jpg")
}

fn playlist_cover_id(uri: &str) -> Option<u64> {
    let id = uri
        .strip_prefix(PLAYLIST_COVER_PREFIX)?
        .strip_suffix(".jpg")?;
    let has_leading_zero = id.len() > 1 && id.starts_with('0');
    if id.len() > 20 || has_leading_zero || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    id.parse().ok()
}

type ArtResult = Result<Arc<[u8]>, String>;
type PendingArt = watch::Receiver<Option<ArtResult>>;

enum Entry {
    Pending {
        result: PendingArt,
        repaint: Option<egui::Context>,
        requested: Instant,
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

struct ArtJob {
    url: String,
    cover_id: Option<u64>,
    result: PendingArt,
    finished: watch::Sender<Option<ArtResult>>,
    speculative: bool,
}

#[derive(Default)]
struct ArtState {
    entries: HashMap<String, Entry>,
    thumbnail_disk_ops: HashMap<String, watch::Receiver<()>>,
    queue: VecDeque<ArtJob>,
    active: usize,
    active_speculative: usize,
}

struct Inner {
    state: Mutex<ArtState>,
    http: reqwest::Client,
    runtime: tokio::runtime::Handle,
    cache_dir: PathBuf,
    covers_dir: PathBuf,
}

#[derive(Clone)]
pub struct ArtLoader {
    inner: Arc<Inner>,
}

impl ArtLoader {
    pub fn new(
        http: reqwest::Client,
        runtime: tokio::runtime::Handle,
        cache_dir: PathBuf,
        covers_dir: PathBuf,
    ) -> Self {
        let _ = std::fs::create_dir_all(&cache_dir);
        Self {
            inner: Arc::new(Inner {
                state: Mutex::default(),
                http,
                runtime,
                cache_dir,
                covers_dir,
            }),
        }
    }

    pub(crate) fn save_playlist_cover(&self, source: &Path) -> Result<u64, String> {
        let pixels = playlist_cover_pixels(source)?;
        let dir = &self.inner.covers_dir;
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        let mut staging =
            tempfile::NamedTempFile::new_in(dir).map_err(|error| error.to_string())?;
        image::codecs::jpeg::JpegEncoder::new_with_quality(staging.as_file_mut(), 90)
            .encode_image(&pixels)
            .map_err(|error| error.to_string())?;
        staging
            .as_file()
            .sync_all()
            .map_err(|error| error.to_string())?;
        loop {
            let id = rand::random::<u64>();
            match staging.persist_noclobber(self.inner.playlist_cover_path(id)) {
                Ok(_) => return Ok(id),
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                    staging = error.file;
                }
                Err(error) => return Err(error.error.to_string()),
            }
        }
    }

    pub(crate) fn delete_playlist_cover(&self, id: u64) {
        let _ = std::fs::remove_file(self.inner.playlist_cover_path(id));
        self.forget(&playlist_cover_url(id));
    }

    pub(crate) fn discard_youtube_thumbnails(&self, ctx: &egui::Context, ids: Vec<String>) {
        let mut urls: Vec<_> = ids
            .iter()
            .filter_map(|id| youtube_thumbnail_url(id))
            .collect();
        urls.sort_unstable();
        urls.dedup();
        if urls.is_empty() {
            return;
        }
        let urls: Arc<[String]> = urls.into();
        {
            let mut state = self.inner.state();
            for url in urls.iter() {
                state.entries.remove(url);
            }
            state.queue.retain(|job| !urls.contains(&job.url));
            self.inner
                .queue_thumbnail_disk_op(&mut state, Arc::clone(&urls), |loader, urls| {
                    for url in urls {
                        for version in [YOUTUBE_CROP_CACHE, YOUTUBE_CROP_CACHE_V1] {
                            let _ = std::fs::remove_file(loader.cache_path(url, Some(version)));
                        }
                    }
                });
        }
        for url in urls.iter() {
            ctx.forget_image(url);
        }
    }

    pub fn prefetch(&self, ctx: &egui::Context, uri: &str) {
        let mut state = self.inner.state();
        match state.entries.get_mut(uri) {
            Some(Entry::Ready { .. }) => return,
            Some(Entry::Pending { requested, .. }) => {
                *requested = Instant::now();
                return;
            }
            Some(Entry::Failed { at, .. }) if at.elapsed() <= RETRY_FAILED_AFTER => return,
            _ => {}
        }
        let _ = self.inner.start(&mut state, uri, Some(ctx.clone()), true);
    }

    /// Bytes for `url`, from memory, disk, or the network.
    pub async fn fetch(&self, url: &str) -> Result<Arc<[u8]>, String> {
        let mut pending = {
            let mut state = self.inner.state();
            match state.entries.get_mut(url) {
                Some(Entry::Ready { bytes, last_used }) => {
                    *last_used = Instant::now();
                    return Ok(Arc::clone(bytes));
                }
                Some(Entry::Pending { result, .. }) => {
                    let result = result.clone();
                    self.inner.promote(&mut state, url);
                    result
                }
                Some(Entry::Failed { error, at }) if at.elapsed() <= RETRY_FAILED_AFTER => {
                    return Err(error.clone());
                }
                _ => self
                    .inner
                    .start(&mut state, url, None, false)
                    .ok_or_else(|| "artwork request unavailable".to_string())?,
            }
        };
        let result = pending
            .wait_for(Option::is_some)
            .await
            .map_err(|_| "artwork request did not complete".to_string())?;
        result.as_ref().expect("completed artwork request").clone()
    }

    pub(crate) fn failed_during_cooldown(&self, ctx: &egui::Context, uri: &str) -> bool {
        let state = self.inner.state();
        if let Some(Entry::Failed { at, .. }) = state.entries.get(uri)
            && at.elapsed() <= RETRY_FAILED_AFTER
        {
            ctx.request_repaint_after(RETRY_FAILED_AFTER.saturating_sub(at.elapsed()));
            return true;
        }
        false
    }

    pub(crate) fn retry_failed(
        &self,
        ctx: &egui::Context,
        urls: impl IntoIterator<Item = String>,
    ) -> bool {
        let failed: Vec<_> = {
            let state = self.inner.state();
            urls.into_iter()
                .filter(|url| matches!(state.entries.get(url), Some(Entry::Failed { .. })))
                .collect()
        };
        for url in &failed {
            ctx.forget_image(url);
        }
        !failed.is_empty()
    }

    /// Drops artwork no view has drawn recently, freeing bytes and textures.
    pub fn evict_stale(&self, ctx: &egui::Context) {
        let stale: Vec<String> = {
            self.inner
                .state()
                .entries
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
    fn state(&self) -> MutexGuard<'_, ArtState> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn playlist_cover_path(&self, id: u64) -> PathBuf {
        self.covers_dir.join(format!("{id}.jpg"))
    }

    fn cache_path(&self, url: &str, version: Option<&[u8]>) -> PathBuf {
        let mut digest = Sha1::new();
        if let Some(version) = version {
            digest.update(version);
        }
        digest.update(url.as_bytes());
        let mut name = String::with_capacity(40);
        for byte in digest.finalize() {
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
        if is_youtube_thumbnail(url) {
            return tokio::task::spawn_blocking(move || {
                square_thumbnail(&bytes)
                    .map(Arc::from)
                    .map_err(|error| error.to_string())
            })
            .await
            .map_err(|error| error.to_string())?;
        }
        Ok(Arc::from(bytes))
    }

    fn queue_thumbnail_disk_op(
        self: &Arc<Self>,
        state: &mut ArtState,
        urls: Arc<[String]>,
        work: impl FnOnce(&Self, &[String]) + Send + 'static,
    ) {
        let (done, pending) = watch::channel(());
        let predecessors: Vec<_> = urls
            .iter()
            .filter_map(|url| {
                state
                    .thumbnail_disk_ops
                    .insert(url.clone(), pending.clone())
            })
            .collect();
        let loader = Arc::clone(self);
        let apply = move || {
            work(&loader, &urls);
            let mut state = loader.state();
            for url in urls.iter() {
                if state
                    .thumbnail_disk_ops
                    .get(url)
                    .is_some_and(|latest| latest.same_channel(&pending))
                {
                    state.thumbnail_disk_ops.remove(url);
                }
            }
            drop(state);
            drop(done);
        };
        if predecessors.is_empty() {
            self.runtime.spawn_blocking(apply);
        } else {
            self.runtime.spawn(async move {
                for mut predecessor in predecessors {
                    let _ = predecessor.changed().await;
                }
                tokio::task::spawn_blocking(apply);
            });
        }
    }

    fn promote(&self, state: &mut ArtState, url: &str) {
        if let Some(index) = state
            .queue
            .iter()
            .position(|job| job.url == url && job.speculative)
            && let Some(mut job) = state.queue.remove(index)
        {
            job.speculative = false;
            let position = state
                .queue
                .iter()
                .position(|queued| queued.speculative)
                .unwrap_or(state.queue.len());
            state.queue.insert(position, job);
        }
    }

    fn expire_queued(&self, state: &mut ArtState) {
        let mut index = 0;
        while index < state.queue.len() {
            let job = &state.queue[index];
            let expired = matches!(state.entries.get(&job.url),
                Some(Entry::Pending { result, requested, .. })
                    if result.same_channel(&job.result) && requested.elapsed() > QUEUED_ART_STALE_AFTER);
            if expired {
                let Some(job) = state.queue.remove(index) else {
                    break;
                };
                if let Some(Entry::Pending {
                    repaint: Some(ctx), ..
                }) = state.entries.remove(&job.url)
                {
                    ctx.request_repaint();
                }
            } else {
                index += 1;
            }
        }
    }

    fn start(
        self: &Arc<Self>,
        state: &mut ArtState,
        url: &str,
        repaint: Option<egui::Context>,
        speculative: bool,
    ) -> Option<PendingArt> {
        let cover_id = playlist_cover_id(url);
        if !(cover_id.is_some() || url.starts_with("https://") || url.starts_with("http://")) {
            return None;
        }
        self.expire_queued(state);
        if state.queue.len() >= MAX_QUEUED_ART {
            if speculative {
                return None;
            }
            let index = state.queue.iter().rposition(|job| job.speculative)?;
            let dropped = state.queue.remove(index)?;
            state.entries.remove(&dropped.url);
        }
        if speculative
            && state.queue.iter().filter(|job| job.speculative).count() >= MAX_SPECULATIVE_ART
        {
            return None;
        }
        let (finished, pending) = watch::channel(None);
        state.entries.insert(
            url.to_owned(),
            Entry::Pending {
                result: pending.clone(),
                repaint,
                requested: Instant::now(),
            },
        );
        let job = ArtJob {
            url: url.to_owned(),
            cover_id,
            result: pending.clone(),
            finished,
            speculative,
        };
        if speculative {
            state.queue.push_back(job);
        } else {
            let position = state
                .queue
                .iter()
                .position(|queued| queued.speculative)
                .unwrap_or(state.queue.len());
            state.queue.insert(position, job);
        }
        self.pump(state);
        Some(pending)
    }

    fn pump(self: &Arc<Self>, state: &mut ArtState) {
        self.expire_queued(state);
        while state.active < MAX_ACTIVE_ART {
            let Some(front) = state.queue.front() else {
                break;
            };
            if front.speculative && state.active_speculative >= MAX_ACTIVE_SPECULATIVE_ART {
                break;
            }
            let Some(job) = state.queue.pop_front() else {
                break;
            };
            let current = matches!(state.entries.get(&job.url),
                Some(Entry::Pending { result, .. }) if result.same_channel(&job.result));
            if !current {
                continue;
            }
            state.active += 1;
            if job.speculative {
                state.active_speculative += 1;
            }
            let prior_disk_op = state.thumbnail_disk_ops.get(&job.url).cloned();
            let loader = Arc::clone(self);
            self.runtime.spawn(async move {
                let worker_loader = Arc::clone(&loader);
                let worker_url = job.url.clone();
                let mut worker = tokio::spawn(async move {
                    worker_loader
                        .read_art(&worker_url, job.cover_id, prior_disk_op)
                        .await
                });
                let (result, cache_write) =
                    match tokio::time::timeout(ART_TIMEOUT, &mut worker).await {
                        Ok(Ok(value)) => value,
                        Ok(Err(error)) => (Err(error.to_string()), None),
                        Err(_) => {
                            worker.abort();
                            (Err("artwork request timed out".to_string()), None)
                        }
                    };
                let repaint = loader.finish(&job.url, &job.result, &result, cache_write);
                if let Some(Some(ctx)) = &repaint {
                    ctx.request_repaint();
                }
                let delivered = if repaint.is_some() {
                    result
                } else {
                    Err("artwork request was cancelled".to_string())
                };
                job.finished.send_replace(Some(delivered));
                let mut state = loader.state();
                state.active -= 1;
                if job.speculative {
                    state.active_speculative -= 1;
                }
                loader.pump(&mut state);
            });
        }
    }

    async fn read_art(
        &self,
        url: &str,
        cover_id: Option<u64>,
        prior_disk_op: Option<watch::Receiver<()>>,
    ) -> (ArtResult, Option<PathBuf>) {
        if let Some(id) = cover_id {
            let path = self.playlist_cover_path(id);
            let result = tokio::task::spawn_blocking(move || {
                if !path.symlink_metadata().ok()?.is_file() {
                    return None;
                }
                read_cached_art(&path)
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(|bytes| bytes.ok_or_else(|| "could not read playlist cover".to_string()));
            (result, None)
        } else {
            if let Some(mut prior_disk_op) = prior_disk_op {
                let _ = prior_disk_op.changed().await;
            }
            let version = is_youtube_thumbnail(url).then_some(YOUTUBE_CROP_CACHE);
            let path = self.cache_path(url, version);
            let cached = tokio::task::spawn_blocking({
                let path = path.clone();
                move || {
                    let bytes = read_cached_art(&path);
                    if bytes
                        .as_deref()
                        .is_none_or(|bytes| !valid_cached_jpeg(bytes, version.is_some()))
                    {
                        let _ = std::fs::remove_file(&path);
                        return None;
                    }
                    bytes
                }
            })
            .await
            .ok()
            .flatten();
            match cached {
                Some(bytes) => (Ok(bytes), None),
                None => (self.download(url).await, Some(path)),
            }
        }
    }

    fn finish(
        self: &Arc<Self>,
        url: &str,
        request: &PendingArt,
        result: &ArtResult,
        cache_write: Option<PathBuf>,
    ) -> Option<Option<egui::Context>> {
        let mut state = self.state();
        let entry = state.entries.get_mut(url)?;
        let Entry::Pending {
            result: current,
            repaint,
            ..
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
        if result.is_err() {
            let mut failed: Vec<_> = state
                .entries
                .iter()
                .filter_map(|(url, entry)| match entry {
                    Entry::Failed { at, .. } => Some((url.clone(), *at)),
                    _ => None,
                })
                .collect();
            if failed.len() > MAX_FAILED_ART {
                let excess = failed.len() - MAX_FAILED_ART;
                failed.sort_unstable_by_key(|(_, at)| *at);
                for (url, _) in failed.into_iter().take(excess) {
                    state.entries.remove(&url);
                }
            }
        }
        if let (Some(path), Ok(bytes)) = (cache_write, result) {
            let bytes = Arc::clone(bytes);
            if is_youtube_thumbnail(url) {
                self.queue_thumbnail_disk_op(
                    &mut state,
                    Arc::from([url.to_owned()]),
                    move |_, _| {
                        cache_art(&path, &bytes);
                    },
                );
            } else {
                drop(state);
                self.runtime
                    .spawn_blocking(move || cache_art(&path, &bytes));
            }
        }
        Some(repaint)
    }
}

fn playlist_cover_pixels(source: &Path) -> Result<image::RgbImage, String> {
    let metadata = source.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("playlist cover source must be a regular file".to_string());
    }
    let too_large = || "playlist cover image exceeds 16 MiB".to_string();
    if metadata.len() > MAX_COVER_SOURCE_BYTES {
        return Err(too_large());
    }
    let file = std::fs::File::open(source).map_err(|error| error.to_string())?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_COVER_SOURCE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_COVER_SOURCE_BYTES {
        return Err(too_large());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(|error| error.to_string())?;
    let (width, height) = (decoded.width(), decoded.height());
    let side = width.min(height);
    if side == 0 {
        return Err("playlist cover image is empty".to_string());
    }
    let x = (width - side) / 2;
    let y = (height - side) / 2;
    let square = image::imageops::crop_imm(&decoded, x, y, side, side);
    let square = if side > MAX_COVER_SIDE {
        image::imageops::resize(
            &*square,
            MAX_COVER_SIDE,
            MAX_COVER_SIDE,
            image::imageops::FilterType::Triangle,
        )
    } else {
        square.to_image()
    };
    Ok(image::DynamicImage::ImageRgba8(square).into_rgb8())
}

fn square_thumbnail(bytes: &[u8]) -> image::ImageResult<Vec<u8>> {
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let pixels = reader.decode()?.into_rgb8();
    let (width, height) = pixels.dimensions();
    let (left, right) = content_range(width, height, |x, y| pixels.get_pixel(x, y).0);
    let (top, bottom) = content_range(height, right - left, |y, x| pixels.get_pixel(left + x, y).0);
    let side = (right - left).min(bottom - top);
    let x = left + (right - left - side) / 2;
    let y = top + (bottom - top - side) / 2;
    let square = image::imageops::crop_imm(&pixels, x, y, side, side);
    let mut encoded = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 75);
    if side > MAX_YOUTUBE_THUMBNAIL_SIDE {
        let downsampled = image::imageops::resize(
            &*square,
            MAX_YOUTUBE_THUMBNAIL_SIDE,
            MAX_YOUTUBE_THUMBNAIL_SIDE,
            image::imageops::FilterType::Triangle,
        );
        encoder.encode_image(&downsampled)?;
    } else {
        encoder.encode_image(&*square)?;
    }
    Ok(encoded)
}

fn content_range(length: u32, cross: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> (u32, u32) {
    let is_dark = |at| {
        let mut bright = 0;
        for offset in 0..cross {
            let [r, g, b] = pixel(at, offset).map(u32::from);
            if r.max(g).max(b) > 64 || 2 * r + 5 * g + b > 24 * 8 {
                bright += 1;
                if bright * 100 > cross {
                    return false;
                }
            }
        }
        true
    };
    let limit = length / 3;
    let detect = |reverse| {
        let run = (0..limit)
            .take_while(|&offset| is_dark(if reverse { length - offset - 1 } else { offset }))
            .count() as u32;
        if run >= 2 && run < limit { run } else { 0 }
    };
    (detect(false), length - detect(true))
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

fn valid_cached_jpeg(bytes: &[u8], thumbnail: bool) -> bool {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return !thumbnail;
    }
    if !bytes[bytes.len().saturating_sub(2048)..]
        .windows(2)
        .any(|marker| marker == [0xff, 0xd9])
    {
        return false;
    }
    image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg)
        .into_dimensions()
        .is_ok_and(|(width, height)| {
            width > 0
                && height > 0
                && (!thumbnail || (width == height && width <= MAX_YOUTUBE_THUMBNAIL_SIDE))
        })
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
        let mut state = self.inner.state();
        match state.entries.get_mut(uri) {
            Some(Entry::Ready { bytes, last_used }) => {
                *last_used = Instant::now();
                Ok(BytesPoll::Ready {
                    size: None,
                    bytes: Bytes::Shared(Arc::clone(bytes)),
                    mime: None,
                })
            }
            Some(Entry::Pending {
                repaint, requested, ..
            }) => {
                *requested = Instant::now();
                if repaint.as_ref() != Some(ctx) {
                    *repaint = Some(ctx.clone());
                }
                self.inner.promote(&mut state, uri);
                Ok(BytesPoll::Pending { size: None })
            }
            Some(Entry::Failed { at, .. }) if at.elapsed() <= RETRY_FAILED_AFTER => {
                ctx.request_repaint_after(RETRY_FAILED_AFTER.saturating_sub(at.elapsed()));
                Ok(BytesPoll::Pending { size: None })
            }
            _ => {
                if !(playlist_cover_id(uri).is_some()
                    || uri.starts_with("https://")
                    || uri.starts_with("http://"))
                {
                    return Err(LoadError::NotSupported);
                }
                if self
                    .inner
                    .start(&mut state, uri, Some(ctx.clone()), false)
                    .is_none()
                {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Ok(BytesPoll::Pending { size: None })
            }
        }
    }

    fn forget(&self, uri: &str) {
        let mut state = self.inner.state();
        state.entries.remove(uri);
        state.queue.retain(|job| job.url != uri);
    }

    fn forget_all(&self) {
        let mut state = self.inner.state();
        state.entries.clear();
        state.queue.clear();
    }

    fn byte_size(&self) -> usize {
        self.inner
            .state()
            .entries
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
