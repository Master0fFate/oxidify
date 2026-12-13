use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use tokio::sync::{Mutex, OnceCell};

use super::{
    ApiError, Command, CommandSender, Event, EventSender, LOCAL_MATCH_CONCURRENCY,
    LOCAL_MATCH_PASSES, LOCAL_MATCH_REVIEW_SCORE, Waker,
};
use crate::alternate::{self, Resolver};
use crate::api::ApiClient;
use crate::local_playlists::{
    LocalPlaylistTrack, LocalTrackLookupFailure as Failure, LocalTrackMatches, LocalTrackMetadata,
    LocalTrackSearch, spotify_track_url, youtube_music_url,
};

type Lookup = Result<LocalTrackMetadata, Failure>;

#[derive(Default)]
struct TrackLookups {
    catalog: OnceCell<Lookup>,
    embed: OnceCell<Lookup>,
}

pub(super) struct LocalTrackLookup {
    http: reqwest::Client,
    catalog: Option<Arc<ApiClient>>,
    cooldown: Arc<Mutex<Instant>>,
    commands: CommandSender,
    lookups: HashMap<String, TrackLookups>,
    library_matching: bool,
}

impl LocalTrackLookup {
    pub fn new(
        http: reqwest::Client,
        catalog: Option<Arc<ApiClient>>,
        cooldown: Arc<Mutex<Instant>>,
        commands: CommandSender,
        tracks: &[(usize, LocalPlaylistTrack)],
        library_matching: bool,
    ) -> Self {
        let lookups = tracks
            .iter()
            .filter_map(|(_, track)| track.spotify_lookup_id())
            .map(|id| (id.to_owned(), TrackLookups::default()))
            .collect();
        Self {
            http,
            catalog,
            cooldown,
            commands,
            lookups,
            library_matching,
        }
    }

    pub(super) fn group_metadata(
        tracks: &[(usize, LocalPlaylistTrack)],
    ) -> Vec<(LocalPlaylistTrack, Vec<usize>)> {
        let mut positions = HashMap::new();
        let mut groups: Vec<(&LocalPlaylistTrack, Vec<usize>)> = Vec::new();
        for (row, track) in tracks {
            let Some(id) = track.spotify_lookup_id() else {
                continue;
            };
            let pos = *positions.entry(id).or_insert_with(|| {
                let pos = groups.len();
                groups.push((track, Vec::new()));
                pos
            });
            let (representative, rows) = &mut groups[pos];
            if track.title.trim().is_empty() {
                *representative = track;
            }
            rows.push(*row);
        }
        groups
            .into_iter()
            .map(|(track, rows)| (track.clone(), rows))
            .collect()
    }

    pub async fn publish_metadata(
        self: &Arc<Self>,
        playlist: u64,
        groups: Vec<(LocalPlaylistTrack, Vec<usize>)>,
        events: &EventSender,
        catalog_events: &EventSender,
        waker: &Waker,
    ) {
        let mut groups = groups.into_iter();
        let mut tasks = tokio::task::JoinSet::new();
        loop {
            while tasks.len() < LOCAL_MATCH_CONCURRENCY
                && let Some((track, rows)) = groups.next()
            {
                let lookup = Arc::clone(self);
                tasks.spawn(async move { (rows, lookup.metadata(&track).await) });
            }
            match tasks.join_next().await {
                Some(Ok((rows, Ok(Some((details, catalog)))))) => {
                    let sender = if catalog { catalog_events } else { events };
                    let _ = sender.send(Event::LocalPlaylistTrackDetails {
                        playlist,
                        rows,
                        details,
                    });
                    waker.wake();
                }
                Some(_) => {}
                None => return,
            }
        }
    }

    pub async fn run(
        self: Arc<Self>,
        playlist: u64,
        tracks: Vec<(usize, LocalPlaylistTrack)>,
        resolver: Option<Arc<Resolver>>,
        events: EventSender,
        finished_events: EventSender,
        waker: Waker,
    ) {
        let lookup = self;
        let total = tracks.len();
        let first = tracks.iter().map(|(index, _)| *index).min();
        let known_artist: HashSet<usize> = tracks
            .iter()
            .filter(|(_, track)| {
                track
                    .artist
                    .as_deref()
                    .is_some_and(|artist| !artist.trim().is_empty())
            })
            .map(|(index, _)| *index)
            .collect();
        let mut warmed = false;
        let mut replies = Vec::with_capacity(total);
        let mut deferred: Vec<_> = tracks
            .into_iter()
            .map(|(index, track)| (index, track, None, false))
            .collect();
        for pass in 0..LOCAL_MATCH_PASSES {
            if pass > 0 {
                let _ = events.send(Event::LocalPlaylistMatchesProgress {
                    playlist,
                    done: replies.len(),
                    total,
                    retrying: true,
                });
                waker.wake();
                tokio::time::sleep(Duration::from_secs(3 * u64::from(pass))).await;
            }
            let mut tasks = tokio::task::JoinSet::new();
            let mut in_flight = HashMap::new();
            let mut queue: VecDeque<_> = deferred.into();
            let mut retry = Vec::new();
            loop {
                while tasks.len() < LOCAL_MATCH_CONCURRENCY
                    && let Some((index, mut track, mut metadata, mut from_catalog)) =
                        queue.pop_front()
                {
                    let resolver = resolver.clone();
                    let lookup = Arc::clone(&lookup);
                    let task = tasks.spawn(async move {
                        let lookup_failure = if pass == 0 {
                            match lookup.metadata(&track).await {
                                Ok(Some((found, catalog))) => {
                                    track.apply_metadata(&found);
                                    metadata = Some(found);
                                    from_catalog = catalog;
                                    None
                                }
                                Ok(None) => None,
                                Err(error) => Some(error),
                            }
                        } else {
                            None
                        };
                        let search = if track.title.trim().is_empty() {
                            LocalTrackSearch::SpotifyFailed(
                                lookup_failure.unwrap_or(Failure::Unavailable),
                            )
                        } else if from_catalog && !lookup.catalog_current() {
                            LocalTrackSearch::SpotifyFailed(Failure::SignInChanged)
                        } else if let Some(resolver) = resolver {
                            find_match(&resolver, &track, lookup.library_matching).await
                        } else {
                            LocalTrackSearch::YoutubeFailed
                        };
                        (
                            track,
                            LocalTrackMatches {
                                index,
                                metadata,
                                from_catalog,
                                search,
                            },
                        )
                    });
                    in_flight.insert(task.id(), index);
                }
                let reply = match tasks.join_next_with_id().await {
                    Some(Ok((id, (track, reply)))) => {
                        in_flight.remove(&id);
                        if matches!(reply.search, LocalTrackSearch::YoutubeFailed)
                            && resolver.is_some()
                            && pass + 1 < LOCAL_MATCH_PASSES
                        {
                            retry.push((reply.index, track, reply.metadata, reply.from_catalog));
                            continue;
                        }
                        Some(reply)
                    }
                    Some(Err(error)) => {
                        in_flight
                            .remove(&error.id())
                            .map(|index| LocalTrackMatches {
                                index,
                                metadata: None,
                                from_catalog: false,
                                search: LocalTrackSearch::YoutubeFailed,
                            })
                    }
                    None => break,
                };
                if let Some(reply) = reply {
                    if Some(reply.index) == first
                        && let Some(id) = warmable_recording(&reply, &known_artist)
                        && let Some(resolver) = resolver.clone()
                    {
                        warmed = true;
                        resolver.prewarm(id);
                    }
                    replies.push(reply);
                    let _ = events.send(Event::LocalPlaylistMatchesProgress {
                        playlist,
                        done: replies.len(),
                        total,
                        retrying: pass > 0,
                    });
                    waker.wake();
                }
            }
            deferred = retry;
            if deferred.is_empty() {
                break;
            }
        }
        if !lookup.catalog_current() {
            discard_retired_track_metadata(&mut replies);
        }
        if !warmed
            && let Some(id) = replies
                .iter()
                .filter_map(|reply| {
                    warmable_recording(reply, &known_artist).map(|id| (reply.index, id))
                })
                .min_by_key(|(index, _)| *index)
                .map(|(_, id)| id)
            && let Some(resolver) = resolver.clone()
        {
            resolver.prewarm(id);
        }
        let refused = replies
            .iter()
            .filter(|reply| matches!(reply.search, LocalTrackSearch::YoutubeFailed))
            .count();
        let _ = finished_events.send(Event::LocalPlaylistMatches {
            playlist,
            tracks: replies,
        });
        if refused > 0 && resolver.is_some() {
            let _ = events.send(Event::Error(format!(
                "YouTube search failed for {refused} song{}. Check your connection and try Find matches again in a minute.",
                if refused == 1 { "" } else { "s" }
            )));
        }
        waker.wake();
    }

    fn catalog_current(&self) -> bool {
        self.catalog
            .as_ref()
            .is_none_or(|client| client.is_current())
    }

    async fn metadata(
        &self,
        track: &LocalPlaylistTrack,
    ) -> Result<Option<(LocalTrackMetadata, bool)>, Failure> {
        let missing_title = track.title.trim().is_empty();
        let Some(id) = track.spotify_lookup_id() else {
            return if missing_title {
                Err(Failure::Unavailable)
            } else {
                Ok(None)
            };
        };
        let lookup = &self.lookups[id];
        if let Some(client) = &self.catalog {
            if !client.is_current() {
                return Err(Failure::SignInChanged);
            }
            match lookup
                .catalog
                .get_or_init(|| self.catalog_track(client, id))
                .await
            {
                Ok(metadata) => return Ok(Some((metadata.clone(), true))),
                Err(
                    error @ (Failure::RateLimited
                    | Failure::QuotaExhausted
                    | Failure::SignInChanged),
                ) => return Err(*error),
                Err(_) => {}
            }
        }
        if !missing_title {
            return Ok(None);
        }
        lookup
            .embed
            .get_or_init(|| self.embed_title(id))
            .await
            .clone()
            .map(|metadata| Some((metadata, false)))
    }

    async fn catalog_track(&self, client: &ApiClient, id: &str) -> Lookup {
        let response = client.track(id).await;
        if !client.is_current() {
            return Err(Failure::SignInChanged);
        }
        match response {
            Ok(track) if !track.name.trim().is_empty() => Ok(track.into()),
            Err(ApiError::RateLimited) => Err(Failure::RateLimited),
            Err(ApiError::QuotaExhausted) => Err(Failure::QuotaExhausted),
            Err(ApiError::NotSignedIn) => Err(Failure::SignInChanged),
            Err(
                error @ ApiError::SignInExpired {
                    api_source,
                    generation,
                },
            ) => {
                let _ = self.commands.send(Command::WebVerificationFailed {
                    source: api_source,
                    generation,
                    error,
                });
                Err(Failure::SignInChanged)
            }
            _ => Err(Failure::Unavailable),
        }
    }

    async fn embed_title(&self, id: &str) -> Lookup {
        #[derive(serde::Deserialize)]
        struct SpotifyEmbed {
            title: Option<String>,
        }

        let url = spotify_track_url(id).ok_or(Failure::Unavailable)?;
        let mut cooldown = self.cooldown.lock().await;
        if *cooldown > Instant::now() {
            return Err(Failure::RateLimited);
        }
        let response = self
            .http
            .get("https://open.spotify.com/oembed")
            .query(&[("url", url)])
            .timeout(Duration::from_secs(8))
            .send()
            .await
            .map_err(|_| Failure::Temporary)?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let wait = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or(60);
            let now = Instant::now();
            *cooldown = now
                .checked_add(Duration::from_secs(wait))
                .unwrap_or_else(|| now + Duration::from_secs(86_400));
            return Err(Failure::RateLimited);
        }
        if !status.is_success() {
            return Err(if matches!(status.as_u16(), 400 | 401 | 403 | 404 | 410) {
                Failure::Unavailable
            } else {
                Failure::Temporary
            });
        }
        let embed: SpotifyEmbed = response.json().await.map_err(|_| Failure::Temporary)?;
        let title = embed
            .title
            .as_deref()
            .map(str::trim)
            .filter(|title| !title.is_empty())
            .ok_or(Failure::Unavailable)?;
        Ok(LocalTrackMetadata {
            title: title.to_owned(),
            ..LocalTrackMetadata::default()
        })
    }
}

fn warmable_recording(reply: &LocalTrackMatches, known_artist: &HashSet<usize>) -> Option<String> {
    let has_artist = known_artist.contains(&reply.index)
        || reply
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.artist.as_deref())
            .is_some_and(|artist| !artist.trim().is_empty());
    if !has_artist {
        return None;
    }
    match &reply.search {
        LocalTrackSearch::Found {
            selected: Some(candidate),
            ..
        } => Some(candidate.id.clone()),
        _ => None,
    }
}

pub(super) fn discard_retired_track_metadata(replies: &mut [LocalTrackMatches]) {
    for reply in replies.iter_mut().filter(|reply| reply.from_catalog) {
        reply.metadata = None;
        reply.search = LocalTrackSearch::SpotifyFailed(Failure::SignInChanged);
    }
}

async fn find_match(
    resolver: &Resolver,
    track: &LocalPlaylistTrack,
    library_matching: bool,
) -> LocalTrackSearch {
    let query = track.recording_query();
    let Ok(mut candidates) = resolver.search(&query, LOCAL_MATCH_REVIEW_SCORE).await else {
        return LocalTrackSearch::YoutubeFailed;
    };
    candidates.retain(|candidate| youtube_music_url(&candidate.id).is_some());
    let automatic = library_matching
        .then(|| alternate::playlist_match(&query, &candidates).cloned())
        .flatten();
    let assessment = alternate::assess_match(&query, candidates);
    let selected = if library_matching {
        automatic
    } else {
        assessment.selected.filter(|candidate| {
            !query.artists.is_empty()
                && (track.spotify_id.is_none()
                    || alternate::confirms_catalog_track(&query, candidate))
        })
    };
    LocalTrackSearch::Found {
        candidates: assessment.candidates,
        selected,
    }
}
