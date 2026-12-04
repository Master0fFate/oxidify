//! Native asynchronous YouTube search.
//!
//! Stream URLs still come from Piped or yt-dlp. rusty_ytdl lists AAC formats
//! but does not decrypt their URLs.

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use rusty_ytdl::RequestOptions;
use rusty_ytdl::search::{SearchOptions, SearchResult, YouTube};
use serde_json::{Value, json};

use super::matching::Candidate;
use super::piped::sanitize_video_id;

const SEARCH_LIMIT: u64 = 8;
const DIRECT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
struct ResponseTooLarge;

impl std::fmt::Display for ResponseTooLarge {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("direct YouTube search response too large")
    }
}

impl std::error::Error for ResponseTooLarge {}

#[derive(Clone, Debug)]
pub struct NativeYoutube {
    http: reqwest::Client,
    search: YouTube,
}

impl NativeYoutube {
    pub fn new(http: reqwest::Client) -> Result<Self> {
        let options = RequestOptions {
            client: Some(http.clone()),
            max_retries: Some(1),
            ..RequestOptions::default()
        };
        let search = YouTube::new_with_options(&options)
            .context("unable to initialize native YouTube search")?;
        Ok(Self { http, search })
    }

    pub async fn recording(&self, id: &str) -> Result<Candidate> {
        let id = sanitize_video_id(id).ok_or_else(|| anyhow!("Invalid YouTube video ID"))?;
        let video = format!("https://www.youtube.com/watch?v={id}");
        let mut response = self
            .http
            .get("https://www.youtube.com/oembed")
            .query(&[("url", video.as_str()), ("format", "json")])
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .context("YouTube could not be reached")?
            .error_for_status()
            .context("YouTube could not verify this recording")?;
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.context("YouTube response failed")? {
            if body.len() + chunk.len() > 64 * 1024 {
                return Err(anyhow!("YouTube response was too large"));
            }
            body.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&body).context("Invalid YouTube response")?;
        let title = value
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.trim().is_empty())
            .ok_or_else(|| anyhow!("YouTube returned no title"))?;
        let uploader = value
            .get("author_name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Ok(Candidate {
            id: id.to_owned(),
            title: title.to_owned(),
            uploader: uploader.to_owned(),
            duration_ms: None,
        })
    }

    pub async fn search(&self, query: String) -> Result<Vec<Candidate>> {
        match tokio::time::timeout(DIRECT_TIMEOUT, self.direct_search(&query)).await {
            Ok(Ok(candidates)) if !candidates.is_empty() => return Ok(candidates),
            Ok(Err(error))
                if error.is::<ResponseTooLarge>()
                    || error
                        .downcast_ref::<reqwest::Error>()
                        .and_then(|e| e.status())
                        == Some(reqwest::StatusCode::TOO_MANY_REQUESTS) =>
            {
                return Err(error);
            }
            _ => {}
        }
        self.legacy_search(query).await
    }

    async fn direct_search(&self, query: &str) -> Result<Vec<Candidate>> {
        let mut response = self.http
            .post("https://www.youtube.com/youtubei/v1/search?prettyPrint=false")
            .json(&json!({
                "context": {"client": {"clientName": "WEB", "clientVersion": "2.20250221.01.00", "hl": "en"}},
                "query": query,
                "params": "EgIQAQ%253D%253D"
            }))
            .send()
            .await
            .context("direct YouTube search failed")?
            .error_for_status()?;
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .context("direct YouTube search body")?
        {
            if body.len() + chunk.len() > MAX_RESPONSE_BYTES {
                return Err(anyhow!(ResponseTooLarge));
            }
            body.extend_from_slice(&chunk);
        }
        let response: Value =
            serde_json::from_slice(&body).context("direct YouTube search JSON")?;
        let sections = response.pointer("/contents/twoColumnSearchResultsRenderer/primaryContents/sectionListRenderer/contents")
            .and_then(Value::as_array)
            .ok_or_else(|| anyhow!("direct YouTube search response missing results"))?;
        let mut candidates = Vec::new();
        for section in sections {
            let Some(items) = section
                .pointer("/itemSectionRenderer/contents")
                .and_then(Value::as_array)
            else {
                continue;
            };
            for item in items {
                if let Some(candidate) = item.get("videoRenderer").and_then(parse_candidate) {
                    candidates.push(candidate);
                    if candidates.len() == SEARCH_LIMIT as usize {
                        return Ok(candidates);
                    }
                }
            }
        }
        Ok(candidates)
    }

    async fn legacy_search(&self, mut query: String) -> Result<Vec<Candidate>> {
        let breaks_json = |ch: char| matches!(ch, '"' | '\\') || ch.is_control();
        if query.contains(breaks_json) {
            query = query.replace(breaks_json, " ");
        }
        let options = SearchOptions {
            limit: SEARCH_LIMIT,
            ..SearchOptions::default()
        };
        let results = self
            .search
            .search(query, Some(&options))
            .await
            .context("native YouTube search failed")?;
        Ok(results
            .into_iter()
            .filter_map(|result| {
                let SearchResult::Video(video) = result else {
                    return None;
                };
                let id = sanitize_video_id(&video.id)?;
                let duration_ms = u32::try_from(video.duration)
                    .ok()
                    .filter(|&value| value > 0)?;
                if video.title.trim().is_empty() {
                    return None;
                }
                Some(Candidate {
                    id: id.to_string(),
                    title: video.title,
                    uploader: video.channel.name,
                    duration_ms: Some(duration_ms),
                })
            })
            .collect())
    }
}

fn text(value: &Value) -> Option<String> {
    if let Some(text) = value.get("simpleText").and_then(Value::as_str) {
        return Some(text.to_owned());
    }
    let runs = value.get("runs")?.as_array()?;
    let text: String = runs
        .iter()
        .filter_map(|run| run.get("text").and_then(Value::as_str))
        .collect();
    (!text.is_empty()).then_some(text)
}

fn parse_candidate(video: &Value) -> Option<Candidate> {
    if video.get("upcomingEventData").is_some()
        || video
            .get("thumbnailOverlays")
            .and_then(Value::as_array)
            .is_some_and(|overlays| {
                overlays.iter().any(|overlay| {
                    matches!(
                        overlay
                            .pointer("/thumbnailOverlayTimeStatusRenderer/style")
                            .and_then(Value::as_str),
                        Some("LIVE" | "UPCOMING")
                    )
                })
            })
    {
        return None;
    }
    let id = sanitize_video_id(video.get("videoId")?.as_str()?)?;
    let title = text(video.get("title")?)?;
    if title.trim().is_empty() {
        return None;
    }
    let uploader = video
        .get("ownerText")
        .and_then(text)
        .or_else(|| video.get("longBylineText").and_then(text))
        .unwrap_or_default();
    let duration_ms = video
        .get("lengthText")
        .and_then(text)
        .and_then(|duration| {
            let parts: Vec<_> = duration.split(':').collect();
            if !(2..=3).contains(&parts.len()) {
                return None;
            }
            let mut seconds = 0u32;
            for (index, part) in parts.iter().enumerate() {
                let value: u32 = part.parse().ok()?;
                if index > 0 && value >= 60 {
                    return None;
                }
                seconds = seconds.checked_mul(60)?.checked_add(value)?;
            }
            seconds.checked_mul(1000)
        })?;
    if duration_ms == 0 {
        return None;
    }
    Some(Candidate {
        id: id.to_owned(),
        title,
        uploader,
        duration_ms: Some(duration_ms),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_limit_stays_bounded() {
        assert_eq!(SEARCH_LIMIT, 8);
    }
}
