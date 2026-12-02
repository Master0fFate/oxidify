//! yt-dlp adapter. No bypass flags or self-update.

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::process::Command;

use super::cookies::RunCookies;
use super::matching::Candidate;
use super::piped::sanitize_video_id;
use super::streams::AudioStream;
use crate::settings::ProxySetting;

const MAX_STDOUT: usize = 8 * 1024 * 1024;
const MAX_STDERR: usize = 4096;
const SEARCH_TIMEOUT: Duration = Duration::from_secs(15);
const STREAM_TIMEOUT: Duration = Duration::from_secs(15);
/// Audio YouTube actually publishes that this player can decode.
/// No HLS, no Opus/WebM, no muxed video. `140` is AAC ~128 kbps.
const AUDIO_FORMAT: &str = "140/139/bestaudio[ext=m4a]/bestaudio[acodec*=mp4a]/bestaudio[ext=mp3]";

#[derive(Clone)]
pub struct YtDlp {
    binary: PathBuf,
    cache_dir: PathBuf,
    scratch_dir: PathBuf,
    cookies: PathBuf,
    proxy: ProxyRoute,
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
            )
            .await?;
        parse_search_json(&stdout)
    }

    pub async fn streams(&self, video_id: &str) -> Result<Vec<AudioStream>> {
        let id = sanitize_video_id(video_id).ok_or_else(|| anyhow!("invalid video id"))?;
        self.streams_for_url(&format!("https://www.youtube.com/watch?v={id}"))
            .await
    }

    async fn streams_for_url(&self, url: &str) -> Result<Vec<AudioStream>> {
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
                    url,
                ],
                STREAM_TIMEOUT,
            )
            .await?;
        parse_format_json(&stdout)
    }

    async fn run(&self, args: &[&str], timeout: Duration) -> Result<String> {
        let stored = self.cookies.clone();
        let cookies = tokio::task::spawn_blocking(move || RunCookies::copy(&stored))
            .await
            .ok()
            .flatten();
        let mut command = Command::new(&self.binary);
        command
            .env("TMP", &self.scratch_dir)
            .env("TEMP", &self.scratch_dir)
            .env("TMPDIR", &self.scratch_dir)
            .env("DENO_NO_UPDATE_CHECK", "1")
            .env_remove("OTEL_DENO")
            .args([
                "--ignore-config",
                "--no-update",
                "--no-warnings",
                "--cache-dir",
            ])
            .arg(&self.cache_dir);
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
        capture(command, timeout, cookies.is_some()).await
    }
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

async fn capture(mut command: Command, timeout: Duration, with_cookies: bool) -> Result<String> {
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
        if err.contains("Sign in to confirm") && err.contains("not a bot") {
            anyhow::bail!(if with_cookies {
                "YouTube did not accept the saved cookies. Add fresh ones in Settings."
            } else {
                "YouTube wants a signed-in check. Add YouTube cookies in Settings."
            });
        }
        let detail = err
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("no error text");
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
    http_headers: Option<HashMap<String, String>>,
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
    http_headers: Option<HashMap<String, String>>,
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

pub fn parse_format_json(stdout: &str) -> Result<Vec<AudioStream>> {
    let dump: Dump = serde_json::from_str(stdout.trim()).context("yt-dlp format JSON")?;
    let selected = Format {
        url: dump.url,
        ext: dump.ext,
        acodec: dump.acodec,
        vcodec: dump.vcodec,
        abr: dump.abr,
        tbr: dump.tbr,
        audio_ext: dump.audio_ext,
        http_headers: dump.http_headers,
    };
    let mut streams: Vec<AudioStream> = dump
        .formats
        .into_iter()
        .filter_map(format_to_stream)
        .collect();
    if let Some(stream) = format_to_stream(selected)
        && !streams.iter().any(|existing| existing.url == stream.url)
    {
        streams.insert(0, stream);
    }
    Ok(streams)
}

fn format_to_stream(format: Format) -> Option<AudioStream> {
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
    fn audio_format_selector_is_aac_or_mp3_only() {
        assert!(AUDIO_FORMAT.contains("140"));
        assert!(AUDIO_FORMAT.contains("m4a"));
        assert!(AUDIO_FORMAT.contains("mp3"));
        assert!(!AUDIO_FORMAT.contains("webm"));
        assert!(!AUDIO_FORMAT.contains("bestaudio]"))
    }

    #[test]
    fn query_strips_controls() {
        assert_eq!(sanitize_query("hello\nworld\u{0}"), "helloworld");
    }
}
