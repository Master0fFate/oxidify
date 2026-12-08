//! yt-dlp adapter. No bypass flags or self-update.

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::process::Command;

use super::cookies::RunCookies;
use super::matching::Candidate;
use super::piped::sanitize_video_id;
use super::streams::AudioStream;
use crate::images::youtube_playlist_cover;
use crate::local_playlists::{LocalPlaylistTrack, MAX_TRACKS};
use crate::settings::{AlternatePlaybackMode, ProxySetting};
use crate::util::valid_youtube_id;

const MAX_STDOUT: usize = 8 * 1024 * 1024;
const MAX_STDERR: usize = 4096;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(15);
const STREAM_TIMEOUT: Duration = Duration::from_secs(15);
const PLAYLIST_TIMEOUT: Duration = Duration::from_secs(60);
const PLAYLIST_HEADER: &str =
    "playlist:%(.{id,_type,title,playlist_count,requested_entries,thumbnail,thumbnails})j";
const PLAYLIST_ENTRIES: &str = "playlist:%(entries.:.{id,_type,ie_key,title,track,artist,artists,creators,uploader,channel,duration,availability,live_status}|[])j";
const AUDIO_FORMAT: &str = "bestaudio";

#[derive(Debug)]
pub struct YoutubePlaylistImport {
    pub name: String,
    pub tracks: Vec<LocalPlaylistTrack>,
    pub artwork: Option<String>,
    pub skipped: usize,
}

#[derive(Clone)]
pub struct YtDlp {
    binary: PathBuf,
    cache_dir: PathBuf,
    scratch_dir: PathBuf,
    cookies: PathBuf,
    proxy: ProxyRoute,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Search,
    Stream,
    Playlist,
}

#[derive(Clone)]
enum ProxyRoute {
    Inherit,
    Direct,
    Via(String),
}

impl ProxyRoute {
    fn from_setting(setting: &ProxySetting) -> Self {
        match setting {
            ProxySetting::System => Self::Inherit,
            ProxySetting::Off => Self::Direct,
            ProxySetting::Manual {
                address,
                username,
                password,
            } => {
                let Ok(mut url) = url::Url::parse(address) else {
                    return Self::Inherit;
                };
                if !username.is_empty()
                    && (url.set_username(username).is_err()
                        || url
                            .set_password(Some(password.as_str()).filter(|value| !value.is_empty()))
                            .is_err())
                {
                    return Self::Inherit;
                }
                Self::Via(url.into())
            }
        }
    }
}

impl YtDlp {
    pub fn new(
        binary: PathBuf,
        cache_dir: PathBuf,
        scratch_dir: PathBuf,
        cookies: PathBuf,
        proxy: &ProxySetting,
    ) -> Self {
        Self {
            binary,
            cache_dir,
            scratch_dir,
            cookies,
            proxy: ProxyRoute::from_setting(proxy),
        }
    }

    pub async fn search(&self, query: &str) -> Result<Vec<Candidate>> {
        let query = sanitize_query(query);
        let stdout = self
            .run(
                &[
                    "--no-playlist",
                    "--flat-playlist",
                    "--skip-download",
                    "--dump-json",
                    "--",
                    &format!("ytsearch8:{query}"),
                ],
                SEARCH_TIMEOUT,
                Operation::Search,
            )
            .await?;
        parse_search_json(&stdout)
    }

    pub(super) async fn import_playlist(
        &self,
        url: &str,
        id: &str,
    ) -> Result<YoutubePlaylistImport> {
        let stdout = self
            .run(
                &[
                    "--yes-playlist",
                    "--flat-playlist",
                    "--skip-download",
                    "--no-ignore-errors",
                    "--playlist-items",
                    &format!("1:{}", MAX_TRACKS + 1),
                    "--print",
                    PLAYLIST_HEADER,
                    "--print",
                    PLAYLIST_ENTRIES,
                    "--",
                    url,
                ],
                PLAYLIST_TIMEOUT,
                Operation::Playlist,
            )
            .await?;
        parse_playlist(&stdout, id)
    }

    pub async fn streams(
        &self,
        video_id: &str,
        mode: AlternatePlaybackMode,
    ) -> Result<Vec<AudioStream>> {
        let id = sanitize_video_id(video_id).ok_or_else(|| anyhow!("invalid video id"))?;
        let url = format!("https://www.youtube.com/watch?v={id}");
        let stdout = self
            .run(
                &[
                    "--no-check-formats",
                    "--no-playlist",
                    "--skip-download",
                    "--format",
                    AUDIO_FORMAT,
                    "--dump-json",
                    "--",
                    &url,
                ],
                STREAM_TIMEOUT,
                Operation::Stream,
            )
            .await?;
        match mode {
            AlternatePlaybackMode::Performance => parse_format_json(&stdout),
            AlternatePlaybackMode::Quality => parse_selected_format_json(&stdout),
        }
    }

    async fn run(&self, args: &[&str], timeout: Duration, operation: Operation) -> Result<String> {
        let stored = self.cookies.clone();
        let (cookies, bundled, node) = tokio::task::spawn_blocking(move || {
            let bundled = bundled_node();
            let node = (operation == Operation::Stream)
                .then(|| bundled.clone().or_else(node_runtime))
                .flatten();
            let cookies = (operation != Operation::Playlist)
                .then(|| RunCookies::copy(&stored))
                .flatten();
            (cookies, bundled.is_some(), node)
        })
        .await
        .unwrap_or_default();
        let mut command = Command::new(&self.binary);
        command
            .env("TMP", &self.scratch_dir)
            .env("TEMP", &self.scratch_dir)
            .env("TMPDIR", &self.scratch_dir)
            .env("DENO_NO_UPDATE_CHECK", "1")
            .env_remove("OTEL_DENO")
            .args(["--ignore-config", "--no-update", "--cache-dir"])
            .arg(&self.cache_dir);
        if bundled {
            command.arg("--no-js-runtimes");
        }
        if let Some(node) = node {
            command
                .arg("--js-runtimes")
                .arg(node_argument(node))
                .env_remove("NODE_OPTIONS")
                .env_remove("NODE_PATH");
        }
        if operation != Operation::Stream {
            command.arg("--no-warnings");
        }
        match &self.proxy {
            ProxyRoute::Inherit => {}
            ProxyRoute::Direct => {
                command.args(["--proxy", ""]);
            }
            ProxyRoute::Via(url) => {
                for key in [
                    "http_proxy",
                    "https_proxy",
                    "all_proxy",
                    "HTTP_PROXY",
                    "HTTPS_PROXY",
                    "ALL_PROXY",
                ] {
                    command.env(key, url);
                }
            }
        }
        if let Some(cookies) = &cookies {
            command.arg("--cookies").arg(cookies.path());
        }
        command.args(args);
        capture(command, timeout, operation, cookies.is_some(), bundled).await
    }
}

fn bundled_node() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok()?;
        let node = exe.parent()?.join("runtime").join("node.exe");
        if node.is_absolute() && node.is_file() {
            return Some(node);
        }
    }
    None
}

fn node_argument(node: PathBuf) -> OsString {
    let mut runtime = OsString::from("node:");
    runtime.push(node);
    runtime
}

fn node_runtime() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let executable = if cfg!(windows) { "node.exe" } else { "node" };
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(executable))
        .find(|candidate| {
            let Ok(metadata) = candidate.metadata() else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 == 0 {
                    return false;
                }
            }
            metadata.is_file()
        })
}

fn sanitize_query(query: &str) -> String {
    query
        .chars()
        .filter(|ch| !ch.is_control())
        .take(180)
        .collect::<String>()
        .trim()
        .to_string()
}

async fn capture(
    mut command: Command,
    timeout: Duration,
    operation: Operation,
    with_cookies: bool,
    bundled_runtime: bool,
) -> Result<String> {
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    let mut child_events = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child())
        .context("unable to monitor yt-dlp")?;
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().context("unable to start yt-dlp")?;
    #[cfg(windows)]
    let tree = KillTree::adopt(&child);
    #[cfg(unix)]
    let mut tree = KillTree(child.id().map(|id| id as libc::pid_t));
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("yt-dlp stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("yt-dlp stderr"))?;
    let mut reader = BufReader::new(stdout);
    let mut err_reader = BufReader::new(stderr);
    let mut buf = Vec::new();
    let mut err_buf = Vec::new();
    let read = async {
        let stdout = async {
            let mut chunk = [0u8; 8192];
            loop {
                let n = reader.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                if buf.len() + n > MAX_STDOUT {
                    anyhow::bail!("yt-dlp output was too large");
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Ok::<_, anyhow::Error>(())
        };
        let stderr = async {
            let mut chunk = [0u8; 1024];
            loop {
                let n = err_reader.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                err_buf.extend_from_slice(&chunk[..n]);
                if err_buf.len() > MAX_STDERR {
                    err_buf.drain(..err_buf.len() - MAX_STDERR);
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::try_join!(stdout, stderr)?;
        Ok::<_, anyhow::Error>(())
    };
    let wait = async {
        #[cfg(unix)]
        tree.wait_for_exit(&mut child_events).await?;
        let status = child.wait().await.context("yt-dlp exit")?;
        #[cfg(windows)]
        drop(tree);
        Ok::<_, anyhow::Error>(status)
    };
    let (_, status) = tokio::time::timeout(timeout, async { tokio::try_join!(read, wait) })
        .await
        .map_err(|_| anyhow!("yt-dlp timed out"))??;
    if !status.success() {
        let err = String::from_utf8_lossy(&err_buf);
        let detail = if operation == Operation::Stream {
            err.lines().rev().find(|line| line.starts_with("ERROR:"))
        } else {
            err.lines().rev().find(|line| !line.trim().is_empty())
        }
        .unwrap_or("no error text");
        let bot_check = if operation == Operation::Stream {
            detail
        } else {
            &err
        };
        if bot_check.contains("Sign in to confirm") && bot_check.contains("not a bot") {
            anyhow::bail!(if operation == Operation::Playlist {
                "YouTube did not allow this playlist to be read without signing in."
            } else if with_cookies {
                "YouTube did not accept the saved cookies. Add fresh ones in Settings."
            } else {
                "YouTube wants a signed-in check. Add YouTube cookies in Settings."
            });
        }
        if operation == Operation::Stream {
            if detail.contains("Sign in to confirm your age") {
                anyhow::bail!(if with_cookies {
                    "YouTube still requires age verification. Confirm the video plays in your signed-in browser, then add fresh cookies in Settings."
                } else {
                    "YouTube requires age verification. If the video plays in your signed-in browser, add YouTube cookies in Settings."
                });
            }
            if detail.contains("Requested format is not available") {
                if err.contains("Signature solving failed")
                    || err.contains("n challenge solving failed")
                    || err.contains("No supported JavaScript runtime could be found")
                {
                    anyhow::bail!(if bundled_runtime {
                        "yt-dlp could not solve YouTube's format challenge. To repair the bundled runtime, run the Oxidify installer again. If you use your own yt-dlp, check that it includes the challenge scripts."
                    } else {
                        "yt-dlp could not solve YouTube's format challenge. Install Deno 2.3+ or Node.js 22+ on PATH and restart Oxidify. If you use your own yt-dlp, check that it includes the challenge scripts."
                    });
                }
                anyhow::bail!("YouTube did not provide a playable AAC/M4A or MP3 stream.");
            }
            if [
                "This video is unavailable",
                "Video unavailable",
                "This video is not available",
            ]
            .iter()
            .any(|message| detail.contains(message))
            {
                anyhow::bail!("YouTube reported that this video is unavailable.");
            }
            anyhow::bail!("yt-dlp could not resolve YouTube audio.");
        }
        anyhow::bail!("yt-dlp failed: {detail}");
    }
    String::from_utf8(buf).context("yt-dlp output was not UTF-8")
}

#[cfg(unix)]
struct KillTree(Option<libc::pid_t>);

#[cfg(unix)]
impl KillTree {
    async fn wait_for_exit(&mut self, events: &mut tokio::signal::unix::Signal) -> Result<()> {
        let pid = self.0.ok_or_else(|| anyhow!("yt-dlp process ID"))?;
        loop {
            let (result, exited) = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                let result = libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                );
                (result, result == 0 && info.si_pid() != 0)
            };
            if result == 0 {
                if exited {
                    self.terminate();
                    return Ok(());
                }
            } else {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                if error.raw_os_error() == Some(libc::ECHILD) {
                    self.0 = None;
                }
                return Err(error).context("yt-dlp exit");
            }
            if events.recv().await.is_none() {
                anyhow::bail!("unable to monitor yt-dlp exit");
            }
        }
    }

    fn terminate(&mut self) {
        if let Some(pid) = self.0.take() {
            let result = unsafe { libc::kill(-pid, libc::SIGKILL) };
            if result != 0 {
                let error = std::io::Error::last_os_error();
                if error.raw_os_error() != Some(libc::ESRCH) {
                    log::warn!("unable to terminate yt-dlp process group: {error}");
                }
            }
        }
    }
}

#[cfg(unix)]
impl Drop for KillTree {
    fn drop(&mut self) {
        self.terminate();
    }
}

#[cfg(windows)]
struct KillTree(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for KillTree {}

#[cfg(windows)]
impl KillTree {
    fn adopt(child: &tokio::process::Child) -> Option<Self> {
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        let process = child.raw_handle()?;
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        let tree = Self(job);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if set == 0 || unsafe { AssignProcessToJobObject(job, process) } == 0 {
            return None;
        }
        Some(tree)
    }
}

#[cfg(windows)]
impl Drop for KillTree {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

#[derive(Debug, Deserialize)]
struct FlatEntry {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    uploader: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
}

#[derive(Deserialize)]
struct PlaylistHeader {
    id: String,
    #[serde(rename = "_type")]
    kind: String,
    title: Option<String>,
    playlist_count: Option<usize>,
    requested_entries: Option<Vec<usize>>,
    thumbnail: Option<String>,
    thumbnails: Option<Vec<PlaylistThumbnail>>,
}

#[derive(Deserialize)]
struct PlaylistThumbnail {
    url: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(Deserialize)]
struct PlaylistEntry {
    #[serde(flatten)]
    flat: FlatEntry,
    #[serde(rename = "_type")]
    kind: Option<String>,
    ie_key: Option<String>,
    track: Option<String>,
    artist: Option<String>,
    artists: Option<Vec<String>>,
    creators: Option<Vec<String>>,
    availability: Option<String>,
    live_status: Option<String>,
}

fn parse_playlist(stdout: &str, id: &str) -> Result<YoutubePlaylistImport> {
    let mut lines = stdout.lines();
    let (Some(header), Some(entries), None) = (lines.next(), lines.next(), lines.next()) else {
        anyhow::bail!("YouTube did not return a playlist for this link.");
    };
    let header: PlaylistHeader =
        serde_json::from_str(header).context("yt-dlp playlist metadata")?;
    if header.kind != "playlist" || header.id != id {
        anyhow::bail!("YouTube did not return the requested playlist.");
    }
    let entries: Vec<serde_json::Value> =
        serde_json::from_str(entries).context("yt-dlp playlist entries")?;
    let count = header
        .playlist_count
        .unwrap_or_default()
        .max(header.requested_entries.as_ref().map_or(0, Vec::len))
        .max(entries.len());
    if count > MAX_TRACKS {
        anyhow::bail!(
            "This playlist has more than {MAX_TRACKS} entries. Import a smaller playlist."
        );
    }
    if header
        .requested_entries
        .as_ref()
        .is_some_and(|requested| requested.len() != entries.len())
    {
        anyhow::bail!("YouTube did not return all the requested playlist entries. Try again.");
    }
    let returned = entries.len();
    let tracks: Vec<_> = entries
        .into_iter()
        .filter_map(|entry| {
            serde_json::from_value::<PlaylistEntry>(entry)
                .ok()?
                .into_track()
        })
        .collect();
    if tracks.is_empty() {
        anyhow::bail!("YouTube did not return any usable videos in this playlist.");
    }
    let artwork = header
        .thumbnails
        .unwrap_or_default()
        .into_iter()
        .filter_map(|thumb| {
            let url = youtube_playlist_cover(thumb.url.as_deref()?, Some(id))?;
            let area = u64::from(thumb.width.unwrap_or_default())
                * u64::from(thumb.height.unwrap_or_default());
            Some((area, url))
        })
        .max_by_key(|(area, _)| *area)
        .map(|(_, url)| url)
        .or_else(|| youtube_playlist_cover(header.thumbnail.as_deref()?, Some(id)));
    Ok(YoutubePlaylistImport {
        name: nonempty(header.title.as_deref())
            .unwrap_or("YouTube playlist")
            .to_owned(),
        artwork: artwork.map(Into::into),
        skipped: returned - tracks.len(),
        tracks,
    })
}

impl PlaylistEntry {
    fn into_track(self) -> Option<LocalPlaylistTrack> {
        if self.ie_key.as_deref() != Some("Youtube")
            || self.kind.as_deref() != Some("url")
            || matches!(
                self.availability.as_deref(),
                Some("private" | "subscriber_only" | "premium_only" | "needs_auth")
            )
            || matches!(self.live_status.as_deref(), Some("is_live" | "is_upcoming"))
        {
            return None;
        }
        let id = self.flat.id.filter(|id| valid_youtube_id(id))?;
        let video_title = nonempty(self.flat.title.as_deref())?;
        if ["[Private video]", "[Deleted video]", "[Unavailable video]"]
            .iter()
            .any(|title| video_title.eq_ignore_ascii_case(title))
        {
            return None;
        }
        let uploader = nonempty(self.flat.uploader.as_deref())
            .or_else(|| nonempty(self.flat.channel.as_deref()));
        let artist = nonempty(self.artist.as_deref())
            .or_else(|| first_nonempty(self.artists.as_deref()))
            .or_else(|| first_nonempty(self.creators.as_deref()))
            .or_else(|| {
                uploader
                    .and_then(|name| nonempty(Some(name.strip_suffix(" - Topic").unwrap_or(name))))
            });
        let title = nonempty(self.track.as_deref()).unwrap_or_else(|| {
            video_title
                .split_once(" - ")
                .filter(|(prefix, _)| {
                    artist.is_some_and(|artist| {
                        prefix.eq_ignore_ascii_case(artist)
                            || [", ", " & "].into_iter().any(|separator| {
                                prefix
                                    .split_once(separator)
                                    .is_some_and(|(first, _)| first.eq_ignore_ascii_case(artist))
                            })
                    })
                })
                .and_then(|(_, title)| nonempty(Some(title)))
                .unwrap_or(video_title)
        });
        let duration_ms = self
            .flat
            .duration
            .map(|seconds| seconds * 1000.0)
            .filter(|ms| (1.0..=f64::from(u32::MAX)).contains(ms))
            .map(|ms| ms as u32);
        Some(LocalPlaylistTrack {
            title: title.to_owned(),
            artist: artist.map(str::to_owned),
            spotify_id: None,
            duration_ms,
            selected: Some(Candidate {
                id,
                title: video_title.to_owned(),
                uploader: uploader.or(artist).unwrap_or_default().to_owned(),
                duration_ms,
            }),
            selected_direct: true,
            played_cover: None,
        })
    }
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

fn first_nonempty(values: Option<&[String]>) -> Option<&str> {
    values?.iter().find_map(|value| nonempty(Some(value)))
}

#[derive(Debug, Deserialize)]
struct Dump {
    #[serde(default)]
    formats: Vec<Format>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    ext: Option<String>,
    #[serde(default)]
    acodec: Option<String>,
    #[serde(default)]
    vcodec: Option<String>,
    #[serde(default)]
    abr: Option<f64>,
    #[serde(default)]
    tbr: Option<f64>,
    #[serde(default)]
    audio_ext: Option<String>,
    #[serde(default)]
    audio_channels: Option<u32>,
    #[serde(default)]
    http_headers: Option<HashMap<String, String>>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    fragments: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct Format {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    ext: Option<String>,
    #[serde(default)]
    acodec: Option<String>,
    #[serde(default)]
    vcodec: Option<String>,
    #[serde(default)]
    abr: Option<f64>,
    #[serde(default)]
    tbr: Option<f64>,
    #[serde(default)]
    audio_ext: Option<String>,
    #[serde(default)]
    audio_channels: Option<u32>,
    #[serde(default)]
    http_headers: Option<HashMap<String, String>>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    fragments: Vec<serde_json::Value>,
}

pub fn parse_search_json(stdout: &str) -> Result<Vec<Candidate>> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let entry: FlatEntry = serde_json::from_str(line).context("yt-dlp search JSON")?;
        let Some(id) = entry.id.as_deref().and_then(sanitize_video_id) else {
            continue;
        };
        let title = entry.title.unwrap_or_default();
        if title.is_empty() {
            continue;
        }
        out.push(Candidate {
            id: id.to_string(),
            title,
            uploader: entry.uploader.or(entry.channel).unwrap_or_default(),
            duration_ms: entry
                .duration
                .filter(|seconds| *seconds > 0.0)
                .map(|seconds| (seconds * 1000.0) as u32),
        });
    }
    Ok(out)
}

impl Dump {
    fn into_streams(self) -> (Option<AudioStream>, Vec<Format>) {
        let selected = format_to_stream(Format {
            url: self.url,
            ext: self.ext,
            acodec: self.acodec,
            vcodec: self.vcodec,
            abr: self.abr,
            tbr: self.tbr,
            audio_ext: self.audio_ext,
            audio_channels: self.audio_channels,
            http_headers: self.http_headers,
            protocol: self.protocol,
            fragments: self.fragments,
        });
        (selected, self.formats)
    }
}

fn parse_selected_format_json(stdout: &str) -> Result<Vec<AudioStream>> {
    let dump: Dump = serde_json::from_str(stdout.trim()).context("yt-dlp format JSON")?;
    if dump.audio_channels.is_some_and(|channels| channels > 2) {
        return Err(anyhow!(
            "Quality's best audio is multichannel, which Oxidify cannot decode. Try Performance."
        ));
    }
    let (selected, _) = dump.into_streams();
    let stream = selected.ok_or_else(|| {
        anyhow!("Quality's best audio is not a direct HTTP download. Try Performance.")
    })?;
    Ok(vec![stream])
}

pub fn parse_format_json(stdout: &str) -> Result<Vec<AudioStream>> {
    let dump: Dump = serde_json::from_str(stdout.trim()).context("yt-dlp format JSON")?;
    let (selected, formats) = dump.into_streams();
    let mut streams: Vec<AudioStream> = formats.into_iter().filter_map(format_to_stream).collect();
    if let Some(stream) = selected
        && !streams.iter().any(|existing| existing.url == stream.url)
    {
        streams.insert(0, stream);
    }
    Ok(streams)
}

fn format_to_stream(format: Format) -> Option<AudioStream> {
    if !format.fragments.is_empty()
        || format.audio_channels.is_some_and(|channels| channels > 2)
        || format
            .protocol
            .as_deref()
            .is_some_and(|protocol| !matches!(protocol, "http" | "https"))
    {
        return None;
    }
    let url = format.url.filter(|url| !url.is_empty())?;
    let vcodec = format.vcodec.as_deref().unwrap_or("");
    let video_only = !vcodec.is_empty() && vcodec != "none";
    let bitrate = format.abr.or(format.tbr).map(|kbps| (kbps * 1000.0) as u32);
    Some(AudioStream {
        url,
        mime: None,
        codec: format.acodec,
        format: format.audio_ext.or(format.ext),
        bitrate,
        video_only,
        quality: None,
        http_headers: safe_http_headers(format.http_headers),
    })
}

fn safe_http_headers(headers: Option<HashMap<String, String>>) -> Vec<(String, String)> {
    headers
        .unwrap_or_default()
        .into_iter()
        .filter(|(key, _)| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "user-agent" | "referer" | "origin"
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ndjson_parses_subset() {
        let stdout = r#"
{"id":"dQw4w9WgXcQ","title":"Never Gonna Give You Up","uploader":"RickAstleyVEVO","duration":213.0}
{"id":"bad","title":"nope"}
{"id":"abcdefghijk","title":"Other","channel":"Someone","duration":12}
"#;
        let parsed = parse_search_json(stdout).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "dQw4w9WgXcQ");
        assert_eq!(parsed[0].duration_ms, Some(213_000));
        assert_eq!(parsed[1].uploader, "Someone");
    }

    #[test]
    fn format_json_keeps_audio_and_flags_video() {
        let stdout = r#"{
            "id":"dQw4w9WgXcQ",
            "title":"x",
            "formats": [
                {"format_id":"140","url":"https://cdn.example/a.m4a","ext":"m4a","acodec":"mp4a.40.2","vcodec":"none","abr":128.0,"http_headers":{"User-Agent":"TestUA","Referer":"https://www.youtube.com/","Cookie":"secret","Authorization":"nope"}},
                {"format_id":"18","url":"https://cdn.example/v.mp4","ext":"mp4","acodec":"mp4a.40.2","vcodec":"avc1.42001E","tbr":500.0},
                {"format_id":"251","url":"https://cdn.example/a.webm","ext":"webm","acodec":"opus","vcodec":"none","abr":160.0}
            ]
        }"#;
        let streams = parse_format_json(stdout).unwrap();
        assert_eq!(streams.len(), 3);
        assert!(!streams[0].video_only);
        assert!(streams[1].video_only);
        assert_eq!(streams[0].format.as_deref(), Some("m4a"));
        assert_eq!(streams[0].bitrate, Some(128_000));
        assert!(
            streams[0]
                .http_headers
                .iter()
                .any(|(key, value)| key.eq_ignore_ascii_case("user-agent") && value == "TestUA")
        );
        assert!(
            streams[0]
                .http_headers
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case("referer"))
        );
        assert!(
            streams[0]
                .http_headers
                .iter()
                .all(|(key, _)| !key.eq_ignore_ascii_case("cookie")
                    && !key.eq_ignore_ascii_case("authorization"))
        );
    }

    #[test]
    fn selected_audio_url_is_kept_without_a_formats_array() {
        let stdout = r#"{
            "id":"dQw4w9WgXcQ",
            "url":"https://cdn.example/140.m4a",
            "ext":"m4a",
            "acodec":"mp4a.40.2",
            "vcodec":"none",
            "abr":129.0
        }"#;
        let streams = parse_format_json(stdout).unwrap();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].format.as_deref(), Some("m4a"));
        assert!(!streams[0].video_only);
        assert!(streams[0].url.ends_with("140.m4a"));
    }

    #[test]
    fn audio_format_selector_requests_highest_ranked_audio_only() {
        assert_eq!(AUDIO_FORMAT, "bestaudio");
    }

    #[test]
    fn query_strips_controls() {
        assert_eq!(sanitize_query("hello\nworld\u{0}"), "helloworld");
    }
}
