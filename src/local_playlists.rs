use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::alternate::{Candidate, TrackQuery};
use crate::api::models::Track;
pub(crate) use crate::util::valid_spotify_id;

pub(crate) const MAX_TRACKS: usize = 5_000;
pub(crate) const MAX_PLAYLISTS: usize = 50;
pub(crate) const LIKED_SONGS_ID: &str = "collection";
pub(crate) const MAX_CLIPBOARD_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_SPOTIFY_EXPORT_BYTES: usize = 4 * 1024 * 1024;

pub(crate) type RecordingOptions = Vec<Option<Vec<Candidate>>>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalPlaylist {
    pub id: u64,
    pub name: String,
    pub tracks: Vec<LocalPlaylistTrack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotify_source: Option<SpotifyPlaylistSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotify_cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub youtube_source: Option<YouTubePlaylistSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_cover: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpotifyPlaylistSource {
    pub playlist_id: String,
    pub account_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_link: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct YouTubePlaylistSource {
    pub playlist_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalPlaylistTrack {
    pub title: String,
    pub artist: Option<String>,
    pub spotify_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
    pub selected: Option<Candidate>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected_direct: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub played_cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spotify_art: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct LocalTrackMetadata {
    pub title: String,
    pub artist: Option<String>,
    pub duration_ms: Option<u32>,
    pub spotify_art: Option<String>,
}

impl From<Track> for LocalTrackMetadata {
    fn from(track: Track) -> Self {
        let spotify_art = track
            .image(64)
            .filter(|url| spotify_cover_url(url))
            .map(str::to_owned);
        Self {
            spotify_art,
            title: track.name,
            artist: track
                .artists
                .into_iter()
                .map(|artist| artist.name)
                .find(|name| !name.trim().is_empty()),
            duration_ms: (track.duration_ms > 0).then_some(track.duration_ms),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum LocalTrackLookupFailure {
    Unavailable,
    Temporary,
    RateLimited,
    QuotaExhausted,
    SignInChanged,
}

impl LocalTrackLookupFailure {
    pub fn message(self) -> &'static str {
        match self {
            Self::Unavailable => {
                "Spotify didn’t share this song’s details. Check the link or choose Find matches to retry."
            }
            Self::Temporary => {
                "Couldn’t load song details from Spotify. Choose Find matches to retry."
            }
            Self::RateLimited => {
                "Spotify is getting too many requests. Wait and choose Find matches to retry."
            }
            Self::QuotaExhausted => {
                "Spotify’s app quota is exhausted. Choose Find matches after Spotify resets it."
            }
            Self::SignInChanged => "Spotify access changed. Choose Find matches to retry.",
        }
    }
}

#[derive(Debug)]
pub struct LocalTrackMatches {
    pub index: usize,
    pub metadata: Option<LocalTrackMetadata>,
    pub from_catalog: bool,
    pub search: LocalTrackSearch,
}

#[derive(Debug)]
pub enum LocalTrackSearch {
    Found {
        candidates: Vec<Candidate>,
        selected: Option<Candidate>,
    },
    SpotifyFailed(LocalTrackLookupFailure),
    YoutubeFailed,
}

#[derive(Deserialize)]
struct SpotifyPlaylistExport {
    playlists: Vec<ExportedPlaylist>,
}

#[derive(Deserialize)]
struct ExportedPlaylist {
    name: String,
    items: Vec<ExportedPlaylistItem>,
}

#[derive(Deserialize)]
struct ExportedPlaylistItem {
    track: Option<ExportedTrack>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportedTrack {
    track_name: Option<String>,
    artist_name: Option<String>,
    track_uri: Option<String>,
}

pub(crate) fn spotify_export_playlists(
    text: &str,
    max_playlists: usize,
) -> Result<Vec<LocalPlaylist>, String> {
    if text.len() > MAX_SPOTIFY_EXPORT_BYTES {
        return Err("The Spotify playlist file is larger than 4 MiB.".into());
    }
    let export: SpotifyPlaylistExport =
        serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))
            .map_err(|_| "Paste the complete Playlist JSON file from your Spotify account data.")?;
    let max_playlists = max_playlists.min(MAX_PLAYLISTS);
    let mut playlists = Vec::new();
    for playlist in export.playlists {
        let name = playlist.name.trim();
        if name.is_empty() {
            return Err("A playlist in the Spotify file is missing its name.".into());
        }
        let tracks = exported_tracks(playlist.items, name)?;
        if tracks.is_empty() {
            continue;
        }
        if playlists.len() == max_playlists {
            return Err(format!(
                "There isn’t room for all the playlists in this file. You can save up to {MAX_PLAYLISTS} local playlists."
            ));
        }
        playlists.push(LocalPlaylist {
            id: rand::random(),
            name: name.to_owned(),
            tracks,
            spotify_source: None,
            spotify_cover: None,
            youtube_source: None,
            custom_cover: None,
        });
    }
    if playlists.is_empty() {
        return Err("The Spotify playlist file contains no songs to import.".into());
    }
    Ok(playlists)
}

fn exported_tracks(
    items: Vec<ExportedPlaylistItem>,
    playlist_name: &str,
) -> Result<Vec<LocalPlaylistTrack>, String> {
    let mut tracks = Vec::new();
    for track in items.into_iter().filter_map(|item| item.track) {
        let uri = track.track_uri.as_deref().unwrap_or_default().trim();
        if uri.starts_with("spotify:local:") || uri.starts_with("spotify:episode:") {
            continue;
        }
        let spotify_id = spotify_track_id(uri);
        let title = track
            .track_name
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_default();
        if title.is_empty() && spotify_id.is_none() {
            return Err(format!(
                "A song in {playlist_name} has no title or Spotify track ID."
            ));
        }
        if tracks.len() == MAX_TRACKS {
            return Err(format!(
                "{playlist_name} has more than {MAX_TRACKS} songs. Import a smaller playlist."
            ));
        }
        tracks.push(LocalPlaylistTrack {
            title,
            artist: track.artist_name.filter(|name| !name.trim().is_empty()),
            spotify_id,
            duration_ms: None,
            selected_direct: false,
            selected: None,
            played_cover: None,
            spotify_art: None,
        });
    }
    Ok(tracks)
}

fn clipboard_track_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|line| !line.is_empty())
}

pub(crate) fn clipboard_track_count(text: &str) -> usize {
    clipboard_track_lines(text).count()
}

#[derive(Clone, Default)]
pub(crate) struct LibraryTrackList {
    pub valid_count: usize,
    pub invalid_count: usize,
    pub first_invalid: Option<(usize, String)>,
    pub needs_name: bool,
    pub valid_text: String,
}

pub(crate) fn validate_library_track_list(text: &str) -> Result<LibraryTrackList, String> {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err("The pasted track list is too large.".into());
    }
    let mut list = LibraryTrackList::default();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parsed = if line.starts_with("open.spotify.com/") {
            Err("Use the full Spotify track link starting with https://.".into())
        } else if line.ends_with(" -") || line.ends_with(" —") {
            Err("Enter a song title after the artist.".into())
        } else {
            LocalPlaylistTrack::from_line(line)
        };
        match parsed {
            Ok(track) => {
                if list.valid_count == MAX_TRACKS {
                    return Err(format!("Paste up to {MAX_TRACKS} tracks per playlist."));
                }
                if list.valid_count != 0 {
                    list.valid_text.push('\n');
                }
                list.valid_count += 1;
                list.needs_name |= track.spotify_id.is_none();
                list.valid_text.push_str(line);
            }
            Err(error) => {
                list.invalid_count += 1;
                list.first_invalid.get_or_insert_with(|| {
                    let error = if spotify_item_id(line, "playlist").is_some() {
                        "This is a playlist link. Copy its individual song links or import your Spotify data.".into()
                    } else {
                        error
                    };
                    (index + 1, error)
                });
            }
        }
    }
    Ok(list)
}

impl LocalPlaylist {
    pub fn from_clipboard(id: u64, name: &str, text: &str) -> Result<Self, String> {
        let name = name.trim();
        if name.chars().count() > 100 {
            return Err("Enter a playlist name of up to 100 characters.".into());
        }
        if text.len() > MAX_CLIPBOARD_BYTES {
            return Err("The pasted track list is too large.".into());
        }
        let mut lines = clipboard_track_lines(text).peekable();
        let Some(first) = lines.next() else {
            return Err("Paste at least one track.".into());
        };
        if lines.peek().is_none() && spotify_item_id(first, "playlist").is_some() {
            return Err("A playlist link needs Spotify API access to load its songs. Copy the individual song links from Spotify or import your Spotify data.".into());
        }
        let mut tracks = Vec::new();
        for line in std::iter::once(first).chain(lines) {
            if tracks.len() == MAX_TRACKS {
                return Err(format!("Paste up to {MAX_TRACKS} tracks per playlist."));
            }
            tracks.push(LocalPlaylistTrack::from_line(line)?);
        }
        let name = if name.is_empty() {
            if tracks.iter().any(|track| track.spotify_id.is_none()) {
                return Err("Enter a playlist name of up to 100 characters.".into());
            }
            "Spotify playlist"
        } else {
            name
        };
        Ok(Self {
            id,
            name: name.to_owned(),
            tracks,
            spotify_source: None,
            spotify_cover: None,
            youtube_source: None,
            custom_cover: None,
        })
    }

    pub fn cover_url(&self) -> Option<String> {
        self.custom_cover
            .map(crate::images::playlist_cover_url)
            .or_else(|| {
                self.spotify_cover
                    .as_deref()
                    .filter(|url| spotify_cover_url(url))
                    .map(str::to_owned)
            })
            .or_else(|| {
                let source = self.youtube_source.as_ref()?;
                source
                    .cover
                    .as_deref()
                    .and_then(|url| {
                        crate::images::youtube_playlist_cover(url, Some(&source.playlist_id))
                    })
                    .map(Into::into)
                    .or_else(|| {
                        let video = self.tracks.iter().find_map(LocalPlaylistTrack::recording)?;
                        crate::images::youtube_thumbnail_url(&video.id)
                    })
            })
    }

    pub(crate) fn pasted_track_index(&self, track: &crate::player::LocalTrack) -> Option<usize> {
        let (index, video) = self.local_row(&track.uri)?;
        let same_song = |row: &LocalPlaylistTrack| {
            row.spotify_id.is_none()
                && video
                    .is_none_or(|id| row.recording().is_some_and(|candidate| candidate.id == id))
                && row.title.trim() == track.title
                && row.artist.as_deref().filter(|name| !name.trim().is_empty())
                    == track.artists.first().map(String::as_str)
        };
        if self.tracks.get(index).is_some_and(same_song) {
            return Some(index);
        }
        let mut matches = self
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, row)| same_song(row));
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    }

    pub(crate) fn local_row<'a>(&self, uri: &'a str) -> Option<(usize, Option<&'a str>)> {
        let (playlist, row) = uri.strip_prefix("oxidify:local:")?.split_once(':')?;
        if playlist.parse::<u64>().ok()? != self.id {
            return None;
        }
        let (index, video) = row
            .split_once(':')
            .map_or((row, None), |(index, video)| (index, Some(video)));
        Some((index.parse().ok()?, video))
    }

    pub(crate) fn merge_spotify_art(&mut self, source: &[Track]) -> usize {
        let art: HashMap<_, _> = source
            .iter()
            .filter_map(|track| {
                let id = track.id.as_deref().filter(|id| valid_spotify_id(id))?;
                let url = track.image(64).filter(|url| spotify_cover_url(url))?;
                Some((id, url))
            })
            .collect();
        let mut updated = 0;
        for track in &mut self.tracks {
            if let Some(url) = track.spotify_id.as_deref().and_then(|id| art.get(id))
                && track.spotify_art.as_deref() != Some(*url)
            {
                track.spotify_art = Some((*url).to_owned());
                updated += 1;
            }
        }
        updated
    }

    pub(crate) fn reuse_spotify_metadata(&mut self, previous: &[LocalPlaylistTrack]) {
        let mut known = HashMap::<&str, &LocalPlaylistTrack>::new();
        for track in previous {
            if let Some(id) = track.spotify_id.as_deref()
                && !track.title.trim().is_empty()
            {
                let source = known.entry(id).or_insert(track);
                if source.spotify_lookup_id().is_some() && track.spotify_lookup_id().is_none() {
                    *source = track;
                }
            }
        }
        for track in &mut self.tracks {
            if let Some(source) = track.spotify_id.as_deref().and_then(|id| known.get(id)) {
                track.fill_metadata(&source.title, source.artist.as_deref(), source.duration_ms);
                if track.spotify_art.is_none() {
                    track.spotify_art.clone_from(&source.spotify_art);
                }
            }
        }
    }

    pub fn reuse_matches(&mut self, previous: &Self) -> bool {
        let mut tracks: HashMap<_, VecDeque<_>> = HashMap::new();
        let mut counts = HashMap::new();
        for track in &previous.tracks {
            tracks.entry(track.key()).or_default().push_back(track);
        }
        for track in &self.tracks {
            *counts.entry(track.key()).or_insert(0usize) += 1;
        }
        let ambiguous: HashSet<_> = tracks
            .iter()
            .filter(|(key, rows)| {
                rows.iter()
                    .any(|row| row.selected_direct && row.selected.is_some())
                    && (rows.len() > 1 || counts.get(*key).copied().unwrap_or(0) > 1)
                    && counts.contains_key(*key)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for track in &mut self.tracks {
            let key = track.key();
            if let Some(old) = tracks.get_mut(&key).and_then(VecDeque::pop_front) {
                track.fill_metadata(&old.title, old.artist.as_deref(), old.duration_ms);
                if track.spotify_art.is_none() {
                    track.spotify_art.clone_from(&old.spotify_art);
                }
                if !ambiguous.contains(&key) || !old.selected_direct {
                    track.selected.clone_from(&old.selected);
                    track.selected_direct = old.selected_direct;
                    track.played_cover.clone_from(&old.played_cover);
                }
            }
        }
        !ambiguous.is_empty()
    }
}

pub(crate) fn spotify_cover_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(|host| {
                host.ends_with(".scdn.co")
                    || host.ends_with(".spotifycdn.com")
                    || host.ends_with(".spotifycdn.net")
            })
    })
}

impl From<Track> for LocalPlaylistTrack {
    fn from(mut track: Track) -> Self {
        let spotify_id = track.id.take().filter(|id| valid_spotify_id(id));
        let LocalTrackMetadata {
            title,
            artist,
            duration_ms,
            spotify_art,
        } = track.into();
        Self {
            title,
            artist,
            spotify_id,
            duration_ms,
            selected: None,
            selected_direct: false,
            played_cover: None,
            spotify_art,
        }
    }
}

pub(crate) fn ambiguous_title_matches(tracks: &[LocalPlaylistTrack]) -> HashSet<usize> {
    let mut ids_by_title = HashMap::new();
    let titles: Vec<_> = tracks
        .iter()
        .map(|track| {
            let id = track.spotify_id.as_deref()?;
            let title = crate::alternate::playlist_match_title(&track.title);
            (!title.is_empty()).then_some((id, title))
        })
        .collect();
    for (id, title) in titles.iter().flatten() {
        let owner = ids_by_title.entry(title.as_slice()).or_insert(Some(*id));
        if *owner != Some(*id) {
            *owner = None;
        }
    }
    tracks
        .iter()
        .zip(&titles)
        .enumerate()
        .filter_map(|(index, (track, title))| {
            let (_, title) = title.as_ref()?;
            (track
                .artist
                .as_deref()
                .is_none_or(|name| name.trim().is_empty())
                && ids_by_title.get(title.as_slice()) == Some(&None))
            .then_some(index)
        })
        .collect()
}

impl LocalPlaylistTrack {
    pub(crate) fn same_except_spotify_art(&self, other: &Self) -> bool {
        self.title == other.title
            && self.artist == other.artist
            && self.spotify_id == other.spotify_id
            && self.duration_ms == other.duration_ms
            && self.selected == other.selected
            && self.selected_direct == other.selected_direct
            && self.played_cover == other.played_cover
    }
    pub(crate) fn recording_query(&self) -> TrackQuery {
        TrackQuery {
            title: self.title.trim().to_owned(),
            artists: self
                .artist
                .as_deref()
                .map(str::trim)
                .filter(|artist| !artist.is_empty())
                .map(str::to_owned)
                .into_iter()
                .collect(),
            duration_ms: self.duration_ms.filter(|&value| value != 0),
        }
    }

    pub(crate) fn apply_metadata(&mut self, metadata: &LocalTrackMetadata) {
        if let Some(art) = metadata
            .spotify_art
            .as_deref()
            .filter(|url| spotify_cover_url(url))
        {
            self.spotify_art = Some(art.to_owned());
        }
        self.fill_metadata(
            &metadata.title,
            metadata.artist.as_deref(),
            metadata.duration_ms,
        );
    }

    fn fill_metadata(&mut self, title: &str, artist: Option<&str>, duration_ms: Option<u32>) {
        if self.title.trim().is_empty() && !title.trim().is_empty() {
            self.title = title.to_owned();
        }
        if self
            .artist
            .as_deref()
            .is_none_or(|name| name.trim().is_empty())
            && let Some(artist) = artist.filter(|name| !name.trim().is_empty())
        {
            self.artist = Some(artist.to_owned());
        }
        if self.duration_ms.unwrap_or(0) == 0 {
            self.duration_ms = duration_ms.filter(|ms| *ms != 0);
        }
    }

    pub(crate) fn spotify_lookup_id(&self) -> Option<&str> {
        let id = self
            .spotify_id
            .as_deref()
            .filter(|id| valid_spotify_id(id))?;
        (self.title.trim().is_empty()
            || self
                .artist
                .as_deref()
                .is_none_or(|name| name.trim().is_empty())
            || self.duration_ms.unwrap_or(0) == 0)
            .then_some(id)
    }

    pub(crate) fn can_play_alternate(&self) -> bool {
        self.recording().is_some()
            || (!self.title.trim().is_empty()
                && self
                    .artist
                    .as_deref()
                    .is_some_and(|artist| !artist.trim().is_empty()))
    }

    pub(crate) fn recording(&self) -> Option<&Candidate> {
        self.selected
            .as_ref()
            .filter(|candidate| crate::util::valid_youtube_id(&candidate.id))
    }

    pub(crate) fn artwork_ids(&self) -> impl Iterator<Item = &str> {
        self.selected
            .iter()
            .map(|choice| choice.id.as_str())
            .chain(self.played_cover.as_deref())
            .filter(|id| crate::util::valid_youtube_id(id))
    }

    fn from_line(line: &str) -> Result<Self, String> {
        if let Some(id) = spotify_track_id(line) {
            return Ok(Self {
                title: String::new(),
                artist: None,
                spotify_id: Some(id),
                duration_ms: None,
                selected_direct: false,
                selected: None,
                played_cover: None,
                spotify_art: None,
            });
        }
        if line.contains("://") || line.starts_with("spotify:") {
            return Err(
                "Paste individual Spotify track links, or one artist and song per line.".into(),
            );
        }
        if line.chars().count() > 500 {
            return Err("Each track line can contain up to 500 characters.".into());
        }
        let (artist, title) = line
            .split_once(" - ")
            .or_else(|| line.split_once(" — "))
            .map(|(artist, title)| (Some(artist.trim().to_owned()), title.trim()))
            .unwrap_or((None, line));
        if title.is_empty() {
            return Err("Each track needs a title.".into());
        }
        Ok(Self {
            title: title.to_owned(),
            artist,
            spotify_id: None,
            duration_ms: None,
            selected_direct: false,
            selected: None,
            played_cover: None,
            spotify_art: None,
        })
    }

    fn key(&self) -> (Option<String>, String) {
        if let Some(id) = &self.spotify_id {
            return (None, id.clone());
        }
        (
            Some(self.artist.clone().unwrap_or_default()),
            self.title.clone(),
        )
    }

    pub fn label(&self) -> String {
        if self.title.is_empty() {
            let id = self.spotify_id.as_deref().unwrap_or_default();
            return format!("Spotify track {id}");
        }
        match self.artist.as_deref() {
            Some(artist) => format!("{artist} — {}", self.title),
            None => self.title.clone(),
        }
    }
}

fn spotify_track_id(input: &str) -> Option<String> {
    spotify_item_id(input, "track")
}

pub(crate) fn spotify_item_id(input: &str, expected_kind: &str) -> Option<String> {
    if let Some(uri) = input.strip_prefix("spotify:") {
        let (kind, id) = uri.split_once(':')?;
        return (kind == expected_kind && valid_spotify_id(id)).then(|| id.to_owned());
    }
    let url = url::Url::parse(input).ok()?;
    if url.scheme() != "https" || url.host_str() != Some("open.spotify.com") {
        return None;
    }
    let mut parts = url.path_segments()?;
    let mut kind = parts.next()?;
    if kind.starts_with("intl-") {
        kind = parts.next()?;
    }
    let id = parts.next()?;
    (kind == expected_kind && parts.next().is_none() && valid_spotify_id(id)).then(|| id.to_owned())
}

pub(crate) fn embedded_local_video_id(uri: &str) -> Option<&str> {
    let (playlist, row) = uri.strip_prefix("oxidify:local:")?.split_once(':')?;
    let (row, id) = row.split_once(':')?;
    (playlist.parse::<u64>().is_ok()
        && row.parse::<usize>().is_ok()
        && crate::util::valid_youtube_id(id))
    .then_some(id)
}

pub(crate) fn spotify_track_url(id: &str) -> Option<String> {
    valid_spotify_id(id).then(|| format!("https://open.spotify.com/track/{id}"))
}

pub(crate) fn youtube_video_id(link: &str) -> Option<String> {
    if link.len() > 2048 {
        return None;
    }
    let url = url::Url::parse(link.trim()).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let id = match url.host_str()? {
        "youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com"
            if url.path() == "/watch" =>
        {
            let mut ids = url
                .query_pairs()
                .filter(|(key, _)| key == "v")
                .map(|(_, value)| value.into_owned());
            let id = ids.next()?;
            if ids.next().is_some() {
                return None;
            }
            id
        }
        "youtu.be" | "www.youtu.be" => url.path().strip_prefix('/')?.to_owned(),
        _ => return None,
    };
    crate::util::valid_youtube_id(&id).then_some(id)
}

pub(crate) fn youtube_music_url(id: &str) -> Option<String> {
    crate::util::valid_youtube_id(id).then(|| format!("https://music.youtube.com/watch?v={id}"))
}

pub(crate) fn local_tracks(playlist: &LocalPlaylist) -> Vec<crate::player::LocalTrack> {
    playlist
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            let recording = track.recording();
            let uri = track
                .spotify_id
                .as_deref()
                .filter(|id| valid_spotify_id(id))
                .map(|id| format!("spotify:track:{id}"))
                .unwrap_or_else(|| {
                    if let Some(video) = recording.filter(|_| playlist.youtube_source.is_some()) {
                        format!("oxidify:local:{}:{index}:{}", playlist.id, video.id)
                    } else {
                        format!("oxidify:local:{}:{index}", playlist.id)
                    }
                });
            let artists: Vec<String> = track
                .artist
                .as_deref()
                .filter(|artist| !artist.trim().is_empty())
                .map(str::to_string)
                .into_iter()
                .collect();
            let title = match (track.title.trim(), recording) {
                ("", Some(candidate)) if candidate.title.trim().is_empty() => "Local recording",
                ("", Some(candidate)) => candidate.title.trim(),
                (title, _) => title,
            };
            crate::player::LocalTrack {
                uri,
                title: title.to_owned(),
                artists,
                duration_ms: track.duration_ms.unwrap_or(0),
                video_id: recording.map(|candidate| candidate.id.clone()),
                selected_direct: recording.is_some() && track.selected_direct,
                imported_row: Some((playlist.id, index)),
                ..crate::player::LocalTrack::default()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playlist() -> LocalPlaylist {
        LocalPlaylist {
            id: 7,
            name: "Test".into(),
            tracks: vec![
                LocalPlaylistTrack {
                    title: "One More Time".into(),
                    artist: Some("Daft Punk".into()),
                    spotify_id: Some("63g5hKbNqyO1aTnJfOwJzZ".into()),
                    duration_ms: Some(320_000),
                    played_cover: None,
                    spotify_art: None,
                    selected_direct: false,
                    selected: Some(Candidate {
                        id: "FGBhQbmPwH8".into(),
                        title: "One More Time".into(),
                        uploader: "Daft Punk".into(),
                        duration_ms: None,
                    }),
                },
                LocalPlaylistTrack {
                    title: "Lisztomania".into(),
                    artist: Some("Phoenix".into()),
                    spotify_id: None,
                    duration_ms: None,
                    selected_direct: false,
                    selected: None,
                    played_cover: None,
                    spotify_art: None,
                },
                LocalPlaylistTrack {
                    title: String::new(),
                    artist: None,
                    spotify_id: Some("abcd12".into()),
                    duration_ms: None,
                    selected_direct: false,
                    selected: None,
                    played_cover: None,
                    spotify_art: None,
                },
            ],
            spotify_source: None,
            spotify_cover: None,
            youtube_source: None,
            custom_cover: None,
        }
    }

    #[test]
    fn local_tracks_maps_spotify_ids_matches_and_fallbacks() {
        let tracks = local_tracks(&playlist());
        assert_eq!(tracks[0].uri, "spotify:track:63g5hKbNqyO1aTnJfOwJzZ");
        assert_eq!(tracks[0].video_id.as_deref(), Some("FGBhQbmPwH8"));
        assert_eq!(tracks[0].title, "One More Time");
        assert_eq!(tracks[0].artists, vec!["Daft Punk".to_string()]);
        assert_eq!(tracks[0].duration_ms, 320_000);
        assert_eq!(tracks[1].uri, "oxidify:local:7:1");
        assert!(tracks[1].video_id.is_none());
        assert_eq!(tracks[2].uri, "oxidify:local:7:2");
    }
}
