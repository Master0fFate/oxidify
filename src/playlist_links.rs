use std::collections::HashSet;

use crate::local_playlists::{
    LibraryTrackList, MAX_CLIPBOARD_BYTES, MAX_PLAYLISTS, spotify_item_id,
    validate_library_track_list,
};

#[derive(Clone)]
pub enum PlaylistLink {
    Spotify(String),
    YouTube { id: String, music: bool },
}

impl PlaylistLink {
    pub(crate) fn id(&self) -> &str {
        match self {
            Self::Spotify(id) | Self::YouTube { id, .. } => id,
        }
    }
}

#[derive(Clone)]
pub(crate) enum PlaylistPaste {
    Tracks(LibraryTrackList),
    Links(Vec<(usize, PlaylistLink)>),
}

pub(crate) fn validate(text: &str, youtube_only: bool) -> Result<PlaylistPaste, String> {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err("The pasted list is too large.".into());
    }
    let mut links = Vec::<(usize, PlaylistLink)>::new();
    let mut ids = HashSet::new();
    let mut first_other = None;
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let number = index + 1;
        let Some(link) = parse(line).map_err(|error| format!("Line {number}: {error}"))? else {
            first_other.get_or_insert(number);
            continue;
        };
        if youtube_only && matches!(link, PlaylistLink::Spotify(_)) {
            return Err(format!(
                "Line {number}: Paste a YouTube or YouTube Music playlist link."
            ));
        }
        if links.first().is_some_and(|(_, first)| {
            std::mem::discriminant(first) != std::mem::discriminant(&link)
        }) {
            return Err("Import Spotify and YouTube playlists separately.".into());
        }
        if !ids.insert(link.id().to_owned()) {
            return Err(format!(
                "Line {number}: This playlist link was pasted more than once."
            ));
        }
        if links.len() == MAX_PLAYLISTS {
            return Err(format!("Paste up to {MAX_PLAYLISTS} playlist links."));
        }
        links.push((number, link));
    }
    if let Some(number) = first_other {
        if !links.is_empty() {
            return Err(format!(
                "Line {number}: Paste playlist links separately from song links or text."
            ));
        }
        if youtube_only {
            return Err(format!(
                "Line {number}: Paste a YouTube or YouTube Music playlist link."
            ));
        }
    }
    if youtube_only || !links.is_empty() {
        Ok(PlaylistPaste::Links(links))
    } else {
        validate_library_track_list(text).map(PlaylistPaste::Tracks)
    }
}

fn parse(line: &str) -> Result<Option<PlaylistLink>, &'static str> {
    let url = url::Url::parse(line).ok();
    let host = url.as_ref().and_then(url::Url::host_str);
    let spotify_path = |path: &str| {
        let path = path.trim_start_matches('/');
        let path = path
            .strip_prefix("intl-")
            .and_then(|path| path.split_once('/'))
            .map_or(path, |(_, path)| path);
        path == "playlist" || path.starts_with("playlist/")
    };
    if line.starts_with("spotify:playlist:")
        || (host == Some("open.spotify.com")
            && url.as_ref().is_some_and(|url| spotify_path(url.path())))
        || line
            .strip_prefix("open.spotify.com/")
            .is_some_and(spotify_path)
    {
        return spotify_item_id(line, "playlist")
            .filter(|_| line.starts_with("spotify:") || url.as_ref().is_some_and(safe_https_link))
            .map(|id| Some(PlaylistLink::Spotify(id)))
            .ok_or("Paste a complete Spotify playlist link, one per line.");
    }
    let Some(url) = url.as_ref() else {
        return Ok(None);
    };
    if !matches!(
        host,
        Some(
            "youtube.com"
                | "www.youtube.com"
                | "m.youtube.com"
                | "music.youtube.com"
                | "youtu.be"
                | "www.youtu.be"
        )
    ) {
        return Ok(None);
    }
    let mut lists = url
        .query_pairs()
        .filter_map(|(key, value)| (key == "list").then_some(value));
    let id = lists.next();
    let playlist_page = matches!(url.path(), "/playlist" | "/playlist/")
        && !matches!(host, Some("youtu.be" | "www.youtu.be"));
    if !playlist_page {
        if id.is_some() {
            return Err(
                "This link points to a video in a playlist. Open the playlist itself and copy its link.",
            );
        }
        return Ok(None);
    }
    if url.query_pairs().any(|(key, _)| key == "v") {
        return Err(
            "This link includes both a video and a playlist. Copy the playlist link without the video.",
        );
    }
    if !safe_https_link(url) || lists.next().is_some() {
        return Err("Paste a complete YouTube playlist link with one playlist ID.");
    }
    let id = id
        .filter(|id| valid_youtube_playlist_id(id))
        .ok_or("Paste a complete YouTube playlist link with one playlist ID.")?;
    if id.starts_with("RD") || matches!(id.as_ref(), "WL" | "LL") {
        return Err(
            "Paste a public or unlisted playlist, not a radio mix, Watch Later, or Liked Videos.",
        );
    }
    Ok(Some(PlaylistLink::YouTube {
        id: id.into_owned(),
        music: host == Some("music.youtube.com"),
    }))
}

fn valid_youtube_playlist_id(id: &str) -> bool {
    (2..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn youtube_url(id: &str, music: bool) -> Option<String> {
    let host = if music {
        "music.youtube.com"
    } else {
        "www.youtube.com"
    };
    (valid_youtube_playlist_id(id) && !id.starts_with("RD") && !matches!(id, "WL" | "LL"))
        .then(|| format!("https://{host}/playlist?list={id}"))
}

fn safe_https_link(url: &url::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}
