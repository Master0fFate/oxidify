//! Sample data for screenshots and headless rendering tests.
//!
//! Nothing here talks to Spotify: the backend is switched offline, the
//! session is marked connected, and every page is filled with plausible
//! content. Cover art comes from a public placeholder service so the artwork
//! pipeline (download, disk cache, accent colour) is exercised too.

use std::path::Path;
use std::time::Instant;

use crate::alternate::Candidate;

use crate::api::models::{
    Album, Artist, ArtistRef, Context, Copyright, Device, Episode, Followers, Image, Owner,
    Page as ApiPage, PlayHistory, PlayableItem, PlaybackState, Playlist, PlaylistItem, Queue,
    ResumePoint, SavedAlbum, SavedEpisode, SavedShow, SavedTrack, SearchResults, Show, Track,
    TrackCount, User,
};
use crate::app::{App, RemoteSnapshot};
use crate::backend::{AuthStatus, LocalPlayback};
use crate::local_playlists::LocalPlaylist;
use crate::model::*;
use crate::player::{LoadSpec, LocalState, Playback};

fn image(seed: u32) -> Vec<Image> {
    vec![
        Image {
            url: format!("https://picsum.photos/seed/oxidify{seed}/640/640"),
            width: Some(640),
            height: Some(640),
        },
        Image {
            url: format!("https://picsum.photos/seed/oxidify{seed}/300/300"),
            width: Some(300),
            height: Some(300),
        },
        Image {
            url: format!("https://picsum.photos/seed/oxidify{seed}/64/64"),
            width: Some(64),
            height: Some(64),
        },
    ]
}

const ARTISTS: &[&str] = &[
    "Bonobo",
    "Khruangbin",
    "Nils Frahm",
    "Little Simz",
    "Floating Points",
    "Jon Hopkins",
    "Sault",
    "Four Tet",
];

const ALBUMS: &[(&str, usize, &str)] = &[
    ("Fragments", 0, "2022"),
    ("Mordechai", 1, "2020"),
    ("All Melody", 2, "2018"),
    ("Sometimes I Might Be Introvert", 3, "2021"),
    ("Promises", 4, "2021"),
    ("Immunity", 5, "2013"),
    ("Untitled (Black Is)", 6, "2020"),
    ("There Is Love in You", 7, "2010"),
];

const TRACKS: &[&str] = &[
    "Rosewood",
    "Otomo",
    "Shadows",
    "Tides",
    "Elysian",
    "Closer",
    "Counterpart",
    "Sapien",
    "From You",
    "Day by Day",
    "Age of Phase",
    "Polyghost",
    "Time Moves Slow",
    "August 10",
    "So Rare",
    "Fugue",
    "Encores",
    "Sunlight",
    "My Friend the Forest",
    "Kaleidoscope",
];

const PLAYLISTS: &[&str] = &[
    "Discover Weekly",
    "Late night focus",
    "Sunday morning",
    "Running 2026",
    "Release Radar",
    "Berlin nights",
    "Dinner party",
    "Deep work",
    "Road trip",
    "Kitchen jams",
];

fn artist_ref(index: usize) -> ArtistRef {
    ArtistRef {
        id: Some(format!("art{index}")),
        name: ARTISTS[index % ARTISTS.len()].to_string(),
        uri: Some(format!("spotify:artist:art{index}")),
    }
}

fn artist(index: usize) -> Artist {
    Artist {
        id: format!("art{index}"),
        name: ARTISTS[index % ARTISTS.len()].to_string(),
        uri: format!("spotify:artist:art{index}"),
        images: image(100 + index as u32),
        genres: vec!["electronic".into(), "downtempo".into(), "ambient".into()],
        followers: Some(Followers {
            total: 1_284_930 + index as u64 * 10_431,
        }),
        popularity: Some(70),
        ..Artist::default()
    }
}

fn album(index: usize) -> Album {
    let (name, artist_index, year) = ALBUMS[index % ALBUMS.len()];
    Album {
        id: format!("alb{index}"),
        name: name.to_string(),
        uri: format!("spotify:album:alb{index}"),
        album_type: Some(if index % 4 == 3 {
            "single".into()
        } else {
            "album".into()
        }),
        total_tracks: Some(12),
        images: image(200 + index as u32),
        artists: vec![artist_ref(artist_index)],
        release_date: Some(format!("{year}-03-1{}", index % 9)),
        label: Some("Ninja Tune".into()),
        copyrights: vec![Copyright {
            text: format!("{year} Ninja Tune"),
            kind: "C".into(),
        }],
        ..Album::default()
    }
}

fn track(index: usize) -> Track {
    let album_index = index % ALBUMS.len();
    let mut album = album(album_index);
    album.tracks = None;
    Track {
        id: Some(format!("trk{index}")),
        name: TRACKS[index % TRACKS.len()].to_string(),
        uri: format!("spotify:track:trk{index}"),
        duration_ms: 180_000 + (index as u32 * 37_000) % 240_000,
        explicit: index % 7 == 3,
        artists: vec![artist_ref(album_index)],
        album: Some(album),
        track_number: Some((index % 12) as u32 + 1),
        disc_number: Some(1),
        popularity: Some(60 + (index % 40) as u8),
        ..Track::default()
    }
}

fn playlist(index: usize) -> Playlist {
    let name = PLAYLISTS[index % PLAYLISTS.len()];
    let spotify_owned = matches!(name, "Discover Weekly" | "Release Radar");
    Playlist {
        id: format!("pl{index}"),
        name: name.to_string(),
        uri: format!("spotify:playlist:pl{index}"),
        description: Some(if spotify_owned {
            "Your weekly mixtape of fresh music. Enjoy new music and deep cuts picked for you. Updates every Monday.".into()
        } else {
            String::new()
        }),
        images: image(300 + index as u32),
        owner: Owner {
            id: Some(if spotify_owned {
                "spotify".into()
            } else {
                "demo".into()
            }),
            display_name: Some(if spotify_owned {
                "Spotify".into()
            } else {
                "Carmine".into()
            }),
            uri: None,
        },
        public: Some(index.is_multiple_of(2)),
        collaborative: false,
        snapshot_id: Some("snap".into()),
        tracks: Some(TrackCount {
            total: 30 + index as u32 * 7,
        }),
        ..Playlist::default()
    }
}

fn episode(index: usize, show_index: usize) -> Episode {
    Episode {
        id: format!("ep{show_index}_{index}"),
        name: format!("Episode {}: {}", 120 - index, TRACKS[(index * 3) % TRACKS.len()]),
        uri: format!("spotify:episode:ep{show_index}_{index}"),
        duration_ms: 2_400_000 + (index as u32 * 311_000) % 2_000_000,
        description: "A conversation about how software gets made, why some tools feel fast, and what we can learn from the people who build them. Recorded live.".into(),
        images: image(400 + index as u32),
        release_date: Some(format!("2026-0{}-{:02}", 1 + index % 8, 1 + index % 27)),
        resume_point: Some(ResumePoint {
            fully_played: index.is_multiple_of(5),
            resume_position_ms: if index % 3 == 1 { 600_000 } else { 0 },
        }),
        show: Some(show(show_index)),
        ..Episode::default()
    }
}

fn show(index: usize) -> Show {
    Show {
        id: format!("sh{index}"),
        name: ["Rework", "Song Exploder", "The Rest Is History", "Darknet Diaries"][index % 4].into(),
        uri: format!("spotify:show:sh{index}"),
        publisher: ["37signals", "Hrishikesh Hirway", "Goalhanger", "Jack Rhysider"][index % 4].into(),
        description: "A podcast about a better way to work and run your business. Hosted by the founders of 37signals.".into(),
        images: image(500 + index as u32),
        total_episodes: Some(84),
        ..Show::default()
    }
}

fn page<T>(items: Vec<T>) -> ApiPage<T> {
    let total = items.len() as u32;
    ApiPage {
        items,
        total,
        limit: total,
        offset: 0,
        next: None,
    }
}

const LOCAL_PLAYLIST_ID: u64 = 1;
const LOCAL_SOURCE: &str = "Simulated playback";

fn local_playlist_fixture() -> (LocalPlaylist, Vec<Vec<Candidate>>) {
    let mut playlist = LocalPlaylist::from_clipboard(
        LOCAL_PLAYLIST_ID,
        "Night Drive",
        "M83 - Midnight City\nDaft Punk - Digital Love\nPhoenix - Lisztomania\nThe Lantern Hours - Exit 17 (Demo)",
    )
    .expect("valid demo playlist");
    let candidate = |id: &str, title: &str, uploader: &str, ms| Candidate {
        id: id.into(),
        title: title.into(),
        uploader: uploader.into(),
        duration_ms: Some(ms),
    };
    let candidates = vec![
        vec![candidate("demoTrack01", "Midnight City", "M83", 243_000)],
        vec![
            candidate("demoTrack02", "Digital Love", "Daft Punk - Topic", 301_000),
            candidate(
                "demoTrack03",
                "Digital Love (Live Rework)",
                "Night Window Sessions",
                327_000,
            ),
        ],
        vec![candidate("demoTrack04", "Lisztomania", "Phoenix", 242_000)],
        vec![],
    ];
    for (track, ms) in playlist
        .tracks
        .iter_mut()
        .zip([243_000, 301_000, 242_000, 217_000])
    {
        track.duration_ms = Some(ms);
    }
    for index in [0, 2] {
        playlist.tracks[index].selected = candidates[index].first().cloned();
    }
    (playlist, candidates)
}

fn load_local_playlists(path: &Path) -> Option<Vec<LocalPlaylist>> {
    match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .inspect_err(|error| log::warn!("unable to read demo playlists: {error}"))
            .ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            log::warn!("unable to read demo playlists: {error}");
            None
        }
    }
}

pub fn persist_local_playlists(app: &App, path: &Path) -> std::io::Result<()> {
    let directory = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(file.as_file_mut(), &app.settings.local_playlists)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn populate_local(app: &mut App, path: Option<&Path>) {
    app.backend.set_offline(true);
    app.offline = true;
    app.auth = AuthStatus::SignedOut;
    app.user = None;
    app.show_sign_in = false;
    app.demo_local_mode = true;
    app.remote = None;
    app.local_device_id = None;
    app.local_ready = true;
    app.local_playback = LocalPlayback::AlternateReady {
        source: LOCAL_SOURCE.into(),
    };
    app.local = LocalState {
        connected: true,
        volume: app.settings.volume,
        ..LocalState::default()
    };
    app.settings.playback_backend = crate::settings::PlaybackBackend::Alternate;
    app.settings.sidebar_visible = true;
    app.settings.sidebar_collapsed = false;
    app.history.clear();
    app.history.push(Page::Home);
    app.history_index = 0;

    let (fixture, candidates) = local_playlist_fixture();
    let saved = path.and_then(load_local_playlists);
    if let Some(playlist) = saved
        .as_ref()
        .and_then(|lists| lists.iter().find(|list| list.id == LOCAL_PLAYLIST_ID))
    {
        let choices = playlist
            .tracks
            .iter()
            .map(|track| {
                fixture
                    .tracks
                    .iter()
                    .position(|sample| sample.title == track.title && sample.artist == track.artist)
                    .map(|index| candidates[index].clone())
            })
            .collect();
        app.local_playlist_candidates.insert(playlist.id, choices);
    } else if saved.is_none() {
        app.local_playlist_candidates
            .insert(fixture.id, candidates.into_iter().map(Some).collect());
    }
    app.settings.local_playlists = saved.unwrap_or_else(|| vec![fixture]);
}

pub(crate) fn local_interaction(app: &App) -> bool {
    app.offline
        && app.demo_local_mode
        && matches!(&app.local_playback, LocalPlayback::AlternateReady { source } if source == LOCAL_SOURCE)
}

pub(crate) fn play_local(state: &LocalState, spec: LoadSpec) -> Option<LocalState> {
    let mut tracks = spec.known_tracks.into_iter();
    let track = match spec.offset_index {
        Some(index) => tracks
            .nth(index as usize)
            .filter(|track| track.video_id.is_some())?,
        None => tracks.find(|track| track.video_id.is_some())?,
    };
    let mut state = state.clone();
    state.position_ms = spec.position_ms;
    state.position_at = spec.play.then(Instant::now);
    state.playback = if spec.play {
        Playback::Playing
    } else {
        Playback::Paused
    };
    state.resolved_video_id = track.video_id.clone();
    state.track = Some(track);
    state.queue = tracks.filter(|track| track.video_id.is_some()).collect();
    state.queue_revision = crate::model::next_view_revision();
    state.shuffle = spec.shuffle.unwrap_or(false);
    state.repeat = spec.repeat;
    state.source_label = Some(LOCAL_SOURCE.into());
    Some(state)
}

pub(crate) fn play_local_queue_row(
    state: &LocalState,
    index: Option<u32>,
    uri: &str,
) -> Option<LocalState> {
    let (track, remaining) = match index {
        None => (state.track.as_ref()?, state.queue.as_slice()),
        Some(index) => state.queue.get(index as usize..)?.split_first()?,
    };
    if track.uri != uri {
        return None;
    }
    play_local(
        state,
        LoadSpec {
            offset_index: Some(0),
            known_tracks: std::iter::once(track).chain(remaining).cloned().collect(),
            play: true,
            shuffle: Some(state.shuffle),
            repeat: state.repeat,
            ..LoadSpec::default()
        },
    )
}

pub(crate) fn toggle_local(state: &LocalState) -> Option<LocalState> {
    if !state.is_active() {
        return None;
    }
    let mut next = state.clone();
    next.position_ms = state.position_now();
    if state.playback == Playback::Playing {
        next.playback = Playback::Paused;
        next.position_at = None;
    } else {
        next.playback = Playback::Playing;
        next.position_at = Some(Instant::now());
    }
    Some(next)
}

pub fn populate(app: &mut App) {
    app.backend.set_offline(true);
    app.offline = true;
    app.auth = AuthStatus::Connected {
        username: "demo".into(),
    };
    app.local_device_id = Some("local-demo".into());
    app.local_ready = true;
    app.local_playback = crate::backend::LocalPlayback::Ready {
        device_id: "local-demo".into(),
    };
    app.user = Some(User {
        id: "demo".into(),
        display_name: Some("Carmine".into()),
        images: image(1),
        product: Some("premium".into()),
        country: Some("DE".into()),
        uri: Some("spotify:user:demo".into()),
    });

    let playlists: Vec<Playlist> = (0..PLAYLISTS.len()).map(playlist).collect();
    for playlist in &playlists {
        app.saved.insert(playlist.uri.clone(), true);
    }
    app.library.playlists = Loadable::Loaded(playlists.clone());

    let tracks: Vec<Track> = (0..40).map(track).collect();
    for (index, track) in tracks.iter().enumerate() {
        app.saved.insert(track.uri.clone(), index % 3 == 0);
    }

    // Playlist page.
    let mut playlist_page = PlaylistPage {
        playlist: Loadable::Loaded(playlists[1].clone()),
        ..PlaylistPage::default()
    };
    playlist_page.items.absorb(
        0,
        page(
            tracks
                .iter()
                .enumerate()
                .map(|(index, track)| PlaylistItem {
                    added_at: Some(format!(
                        "2026-0{}-{:02}T10:00:00Z",
                        1 + index % 8,
                        1 + index % 27
                    )),
                    is_local: false,
                    // A second pair of hands, so the page reads as made
                    // together: the Added By column and the byline show.
                    added_by: Some(crate::api::models::UserRef {
                        id: Some(if index % 3 == 1 { "kasia" } else { "sam" }.into()),
                    }),
                    item: Some(PlayableItem::Track(track.clone())),
                    track: None,
                })
                .collect(),
        ),
    );
    playlist_page.contributors.insert("kasia".into());
    playlist_page.contributors.insert("sam".into());
    app.playlist_pages.insert("pl1".into(), playlist_page);
    app.set_user_name("kasia".into(), Some("Kasia".into()));
    app.set_user_name("sam".into(), Some("Sam".into()));
    let mut discover_page = PlaylistPage {
        playlist: Loadable::Loaded(playlists[0].clone()),
        ..PlaylistPage::default()
    };
    discover_page.items.absorb(
        0,
        page(
            tracks
                .iter()
                .rev()
                .take(30)
                .map(|track| PlaylistItem {
                    added_at: Some("2026-08-24T05:00:00Z".into()),
                    is_local: false,
                    added_by: None,
                    item: Some(PlayableItem::Track(track.clone())),
                    track: None,
                })
                .collect(),
        ),
    );
    app.playlist_pages.insert("pl0".into(), discover_page);

    // Album page.
    let mut album_page = AlbumPage {
        album: Loadable::Loaded(album(0)),
        ..AlbumPage::default()
    };
    album_page
        .tracks
        .absorb(0, page(tracks.iter().take(12).cloned().collect()));
    app.album_pages.insert("alb0".into(), album_page);
    app.saved.insert("spotify:album:alb0".into(), true);

    // Artist page.
    let mut artist_page = ArtistPage {
        artist: Loadable::Loaded(artist(0)),
        top_tracks: Loadable::Loaded(tracks.iter().take(10).cloned().collect()),
        related: Loadable::Loaded((1..8).map(artist).collect()),
        ..ArtistPage::default()
    };
    let mut albums = PagedList::default();
    albums.absorb(0, page((0..8).map(album).collect()));
    artist_page
        .albums
        .insert(DiscographyFilter::All.groups().to_string(), albums);
    app.artist_pages.insert("art0".into(), artist_page);
    app.saved.insert("spotify:artist:art0".into(), true);

    // Show page.
    let mut show_page = ShowPage {
        show: Loadable::Loaded(show(0)),
        ..ShowPage::default()
    };
    show_page
        .episodes
        .absorb(0, page((0..15).map(|index| episode(index, 0)).collect()));
    app.show_pages.insert("sh0".into(), show_page);

    // Library.
    app.library.liked.absorb(
        0,
        page(
            tracks
                .iter()
                .filter(|track| app.saved.get(&track.uri) == Some(&true))
                .map(|track| SavedTrack {
                    added_at: Some("2026-06-12T08:30:00Z".into()),
                    track: track.clone(),
                })
                .collect(),
        ),
    );
    app.library.albums.absorb(
        0,
        page(
            (0..8)
                .map(|index| SavedAlbum {
                    added_at: None,
                    album: album(index),
                })
                .collect(),
        ),
    );
    app.library.artists.items = (0..8).map(artist).collect();
    app.library.artists.loaded_once = true;
    app.library.artists.complete = true;
    app.library.shows.absorb(
        0,
        page(
            (0..4)
                .map(|index| SavedShow {
                    added_at: None,
                    show: show(index),
                })
                .collect(),
        ),
    );
    app.library.episodes.absorb(
        0,
        page(
            (0..6)
                .map(|index| SavedEpisode {
                    added_at: None,
                    episode: episode(index, index % 4),
                })
                .collect(),
        ),
    );

    // Home.
    app.home.requested = true;
    app.home.loaded_at = Some(Instant::now());
    app.home.recently_played = Loadable::Loaded(
        tracks
            .iter()
            .skip(5)
            .take(12)
            .map(|track| PlayHistory {
                track: track.clone(),
                played_at: Some("2026-08-26T21:12:00Z".into()),
                context: None,
            })
            .collect(),
    );
    // Sixty days of plays, heavier lately, so the listening page has a
    // chart with a shape, favourites, and a streak.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    app.plays = (0..420u64)
        .map(|index| {
            let days_back = (index * 7 % 61) * (index % 3 + 1) / 3;
            let track = &tracks[(index as usize * 13 + (index as usize / 9)) % 23];
            crate::history::PlayRecord {
                at: now - days_back * 86_400 - (index * 977) % 70_000,
                uri: track.uri.clone(),
                name: track.name.clone(),
                artists: track
                    .artists
                    .iter()
                    .map(|artist| artist.name.clone())
                    .collect(),
                artist_ids: track
                    .artists
                    .iter()
                    .map(|artist| artist.id.clone())
                    .collect(),
                album: track
                    .album
                    .as_ref()
                    .map(|album| album.name.clone())
                    .unwrap_or_default(),
                album_id: track.album.as_ref().map(|album| album.id.clone()),
                image: track.image(64).map(str::to_string),
                duration_ms: track.duration_ms,
            }
        })
        .collect();
    app.plays.sort_by_key(|record| record.at);
    app.home.top_artists = Loadable::Loaded((0..8).map(artist).collect());
    app.home.top_tracks = Loadable::Loaded(tracks.iter().skip(10).take(10).cloned().collect());
    app.home.top_songs = Loadable::Loaded(tracks.iter().skip(10).cloned().collect());
    app.home.top_songs_revision = crate::model::next_view_revision();
    app.home.top_songs_complete = true;
    app.home.recommendations = Loadable::Loaded(tracks.iter().skip(20).take(10).cloned().collect());
    for term in DISCOVER_TERMS {
        let matching: Vec<Playlist> = playlists
            .iter()
            .filter(|playlist| playlist.name.to_lowercase().contains(&term.to_lowercase()))
            .cloned()
            .collect();
        app.home
            .discover
            .insert((*term).to_string(), Loadable::Loaded(matching));
    }

    // Search.
    app.search.query = "Bonobo".into();
    app.search.committed = "Bonobo".into();
    app.search.results = Loadable::Loaded(SearchResults {
        tracks: Some(page(tracks.iter().take(10).cloned().collect())),
        artists: Some(page((0..6).map(artist).collect())),
        albums: Some(page((0..6).map(album).collect())),
        playlists: Some(page(playlists.iter().take(6).cloned().collect())),
        shows: Some(page((0..4).map(show).collect())),
        episodes: Some(page((0..4).map(|index| episode(index, 1)).collect())),
    });
    app.settings.search_history = vec!["Khruangbin".into(), "ambient".into(), "Rework".into()];

    // Playback: a remote speaker is playing the second playlist.
    app.queue = Loadable::Loaded(Queue {
        currently_playing: Some(PlayableItem::Track(tracks[0].clone())),
        queue: tracks
            .iter()
            .skip(1)
            .take(12)
            .cloned()
            .map(PlayableItem::Track)
            .collect(),
    });
    app.devices = vec![
        Device {
            id: Some("local-demo".into()),
            name: "Oxidify".into(),
            is_active: false,
            is_restricted: false,
            volume_percent: Some(70),
            supports_volume: Some(true),
            kind: "computer".into(),
        },
        Device {
            id: Some("remote1".into()),
            name: "Kitchen speaker".into(),
            is_active: true,
            is_restricted: false,
            volume_percent: Some(62),
            supports_volume: Some(true),
            kind: "speaker".into(),
        },
        Device {
            id: Some("remote2".into()),
            name: "Pixel 9".into(),
            is_active: false,
            is_restricted: false,
            volume_percent: Some(40),
            supports_volume: Some(true),
            kind: "smartphone".into(),
        },
    ];
    // A speaker announcing itself over ZeroConf that the account has not
    // adopted yet, so the device picker shows the row that offers to hand it
    // the account.
    app.receivers = vec![crate::zeroconf::Receiver {
        name: "House Spotify".into(),
        address: std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 42)),
        port: 5555,
        path: "/zc".into(),
    }];
    app.remote = Some(RemoteSnapshot {
        state: PlaybackState {
            device: Some(app.devices[1].clone()),
            repeat_state: "off".into(),
            shuffle_state: true,
            context: Some(Context {
                uri: playlists[1].uri.clone(),
                kind: "playlist".into(),
            }),
            timestamp: 0,
            progress_ms: Some(83_000),
            is_playing: true,
            item: Some(PlayableItem::Track(tracks[0].clone())),
            currently_playing_type: Some("track".into()),
        },
        received_at: Instant::now(),
    });
    for track in &tracks {
        if let Some(id) = &track.id {
            app.track_cache.insert(id.clone(), track.clone());
        }
    }
}

/// Words to go with the sample track, timed so that the one being sung
/// sits mid-panel at the demo's playback position.
#[cfg(feature = "demo")]
fn sample_lyrics() -> crate::lyrics::Lyrics {
    let lines = [
        (40_000, "Streetlights blinking down the river road"),
        (46_500, "Every window holding someone's evening"),
        (53_000, "I keep the radio low so you can sleep"),
        (59_500, "Counting mile markers like a rosary"),
        (66_000, "We left the city with the tank half full"),
        (72_500, "And a map that only shows the way back"),
        (79_000, "But the night is wide and the road is long"),
        (85_500, "And there's nowhere I would rather be"),
        (92_000, "Coffee going cold in the cup holder"),
        (98_500, "Your hand asleep on the gear stick"),
        (105_000, "Somewhere past the county line"),
        (111_500, "The stars come out to see us through"),
        (118_000, "Still the night is wide and the road is long"),
        (124_500, "And there's nowhere I would rather be"),
    ];
    crate::lyrics::Lyrics {
        lines: lines
            .iter()
            .map(|(at_ms, text)| crate::lyrics::Line {
                at_ms: Some(*at_ms),
                text: (*text).to_string(),
            })
            .collect(),
        synced: true,
        instrumental: false,
    }
}

#[cfg(feature = "demo")]
pub fn set_fixture(app: &mut App, fixture: DemoFixture) {
    if app.demo_fixture == Some(fixture) {
        return;
    }
    app.demo_fixture = Some(fixture);
    let normal = fixture == DemoFixture::Demo;
    if let Some(user) = &mut app.user {
        user.images = if normal { image(1) } else { Vec::new() };
    }
    let count = match fixture {
        DemoFixture::Demo => 40,
        DemoFixture::Worst => 40,
        DemoFixture::Empty => 0,
        DemoFixture::One => 1,
        DemoFixture::Large => 1_000,
    };
    app.track_cache.retain(|id, _| !id.starts_with("stress"));
    let mut tracks: Vec<Track> = (0..count).map(|index| {
        let mut track = track(index);
        if !normal {
            track.id = Some(format!("stress{index}"));
            track.uri = format!("spotify:track:stress{index}");
            let names = [
                ("Symphony No. 9 in D Minor, Op. 125: IV. Presto – Allegro assai (Live at the Royal Albert Hall)", "Aleksandra Wiśniewska-Kowalczyk"),
                ("J", "Jo"),
                ("Một ngày mùa đông", "Nguyễn Thị Minh"),
                ("夜に駆ける", "宇多田ヒカル"),
                ("أغنية المساء", "فيروز"),
                ("Starlight", "🎹✨"),
            ];
            let (name, artist) = names[index % names.len()];
            track.name = name.into();
            track.artists = vec![ArtistRef { id: None, name: artist.into(), uri: None }];
            if index == 6 { track.artists.clear(); }
            if index % 6 == 2 { track.album = None; }
            if let Some(album) = &mut track.album { album.images.clear(); }
            track.duration_ms = match index % 6 { 0 => 0, 1 => 14_400_000, _ => track.duration_ms };
        }
        track
    }).collect();
    let playing = tracks.first().cloned().unwrap_or_else(|| {
        let mut track = track(0);
        track.id = Some("stress-empty".into());
        track.uri = "spotify:track:stress-empty".into();
        track.album = None;
        track
    });
    if tracks.is_empty()
        && let Some(id) = &playing.id
    {
        app.track_cache.insert(id.clone(), playing.clone());
    }
    for track in &tracks {
        if let Some(id) = &track.id {
            app.track_cache.insert(id.clone(), track.clone());
        }
    }
    if let Some(remote) = &mut app.remote {
        remote.state.item = Some(PlayableItem::Track(playing.clone()));
    }
    if let Some(queue) = app.queue.get_mut() {
        queue.currently_playing = Some(PlayableItem::Track(playing));
    }
    let mut playlist = playlist(1);
    playlist.tracks = Some(TrackCount {
        total: count as u32,
    });
    if !normal {
        playlist.name = "A very long playlist for Aleksandra Wiśniewska-Kowalczyk".into();
        playlist.owner.display_name = Some("Aleksandra Wiśniewska-Kowalczyk".into());
        playlist.images.clear();
    }
    if let Some(playlists) = app.library.playlists.get_mut() {
        for (index, entry) in playlists.iter_mut().enumerate() {
            if normal {
                *entry = self::playlist(index);
            } else {
                entry.images.clear();
            }
        }
        if let Some(entry) = playlists.get_mut(1) {
            *entry = playlist.clone();
        }
    }
    if let Some(page) = app.playlist_pages.get_mut("pl1") {
        page.playlist = Loadable::Loaded(playlist);
        page.items.reset();
        page.items.absorb(
            0,
            self::page(
                tracks
                    .drain(..)
                    .enumerate()
                    .map(|(index, track)| PlaylistItem {
                        added_at: Some(format!(
                            "2026-0{}-{:02}T10:00:00Z",
                            1 + index % 8,
                            1 + index % 27
                        )),
                        is_local: false,
                        added_by: Some(crate::api::models::UserRef {
                            id: Some(if index % 3 == 1 { "kasia" } else { "sam" }.into()),
                        }),
                        item: Some(PlayableItem::Track(track)),
                        track: None,
                    })
                    .collect(),
            ),
        );
        page.table_rows = None;
    }
}

/// Applies `--demo-page` and `--demo-show`.
#[cfg(feature = "demo")]
pub fn apply_flags(app: &mut App, page: Option<&str>, show: Option<&str>) {
    // Whatever the settings on this machine say, a shot is of the big
    // window unless the mini player is asked for.
    app.settings.winamp_window = false;
    if page == Some("sign-in") {
        app.auth = AuthStatus::SignedOut;
        app.user = None;
        app.show_sign_in = true;
        app.settings.web_client_id = None;
    } else if let Some(page) = page.and_then(Page::decode) {
        app.open(page);
    }
    for surface in show.unwrap_or("").split(',').map(str::trim) {
        match surface {
            "stress" => set_fixture(app, DemoFixture::Worst),
            "queue" => app.show_queue_panel = true,
            "now-playing" => app.show_now_playing_panel = true,
            "collapsed" => app.settings.sidebar_collapsed = true,
            "grid" => app.settings.sidebar_grid = true,
            "green" => app.settings.accent = crate::settings::Accent::Green,
            "podcasts" => app.home.filter = HomeFilter::Podcasts,
            "fulllyrics" => {
                app.lyrics_uri = app.now_playing().map(|now| now.uri);
                app.lyrics = Loadable::Loaded(Some(sample_lyrics()));
                app.lyrics_following = true;
                app.show_lyrics_panel = true;
                app.fullscreen_lyrics = true;
            }
            "devices" => app.show_devices = true,
            "shortcuts" => app.dialog = Some(Dialog::Shortcuts),
            "jump" => {
                app.dialog = Some(Dialog::Jump);
                app.jump.query = "night".into();
            }
            "update" => app.show_demo_update(crate::app::UpdateStatus::Available),
            "update-downloading" => app.show_demo_update(crate::app::UpdateStatus::Downloading),
            "update-ready" => app.show_demo_update(crate::app::UpdateStatus::Ready),
            "spotify-playlist-picker" if page != Some("sign-in") => {
                app.actions.push(Action::OpenSpotifyPlaylistPicker);
            }
            "spotify-import-sign-in" if page == Some("sign-in") => {
                app.actions.push(Action::OpenSpotifyPlaylistPicker);
            }
            "local-playlists"
            | "local-playlists-review"
            | "local-playlists-edit"
            | "local-playlists-matching"
            | "local-library"
                if page == Some("sign-in") =>
            {
                let mut playlist = crate::local_playlists::LocalPlaylist::from_clipboard(
                    1,
                    "Road trip",
                    "Daft Punk - One More Time\nDaft Punk - Digital Love\nPhoenix - Lisztomania\nDaft Punk - Aerodynamic",
                )
                .expect("valid demo playlist");
                let candidate =
                    |id: &str, title: &str, uploader: &str, ms: u32| crate::alternate::Candidate {
                        id: id.into(),
                        title: title.into(),
                        uploader: uploader.into(),
                        duration_ms: Some(ms),
                    };
                playlist.tracks[0].selected = Some(candidate(
                    "FGBhQbmPwH8",
                    "Daft Punk - One More Time (Official Audio)",
                    "Daft Punk",
                    320_000,
                ));
                app.settings.local_playlists.push(playlist);
                app.local_playlist_selected = Some(1);
                if surface == "local-library" {
                    app.demo_local_mode = true;
                }
                if surface == "local-playlists-matching" {
                    app.local_playlist_matching.insert(1);
                    app.local_playlist_progress = Some((1, 4, false));
                }
                app.local_playlist_candidates.insert(
                    1,
                    vec![
                        Some(vec![candidate(
                            "FGBhQbmPwH8",
                            "Daft Punk - One More Time (Official Audio)",
                            "Daft Punk",
                            320_000,
                        )]),
                        Some(vec![
                            candidate(
                                "dDDCeyJRB9c",
                                "Daft Punk - Digital Love (Live)",
                                "Daft Punk",
                                301_000,
                            ),
                            candidate("5q0tMWAlign4", "Digital Love", "Daft Punk - Topic", 301_000),
                        ]),
                        Some(vec![]),
                        Some(vec![]),
                    ],
                );
            }
            "create" => {
                app.dialog = Some(Dialog::CreatePlaylist {
                    name: "Autumn drives".into(),
                    public: false,
                    add_uris: vec!["spotify:track:trk1".into()],
                })
            }
            "light" => {
                app.settings.theme = crate::settings::ThemeChoice::Light;
                app.actions.push(Action::SettingsChanged);
            }
            "focus" => app.settings.sidebar_visible = false,
            "login" => {
                app.show_sign_in = true;
                app.auth = AuthStatus::WaitingForBrowser {
                    url: "https://accounts.spotify.com/authorize?demo=1".into(),
                };
                app.user = None;
            }
            // The built-in skin, whatever the settings say, so shots are
            // the same everywhere and never show someone else's art.
            "winamp" => {
                app.settings.winamp_window = true;
                app.settings.skin = None;
            }
            "playlist" => app.settings.playlist_open = true,
            "shade" => app.settings.winamp_shaded = true,
            "playlist-shade" => app.settings.playlist_shaded = true,
            "eq" => {
                app.settings.eq_open = true;
                app.settings.eq_on = true;
                app.settings.eq_bands_db = crate::eq::PRESETS[13].bands_db;
            }
            "pins" => {
                app.settings.pinned_contexts =
                    vec!["spotify:playlist:pl2".into(), "spotify:playlist:pl4".into()];
            }
            "sorted" => {
                app.table_sorts.insert(
                    Page::Playlist("pl1".into()),
                    crate::model::TableSort {
                        column: crate::model::SortColumn::Added,
                        ascending: false,
                    },
                );
            }
            "lyrics" => {
                app.lyrics_uri = app.now_playing().map(|now| now.uri);
                app.lyrics = Loadable::Loaded(Some(sample_lyrics()));
                app.lyrics_following = true;
                app.show_lyrics_panel = true;
            }
            // Titles in scripts the interface font does not cover.
            "scripts" => {
                let titles = [
                    ("\u{591c}\u{306b}\u{99c6}\u{3051}\u{308b}", "YOASOBI"),
                    (
                        "\u{8d77}\u{98ce}\u{4e86}",
                        "\u{4e70}\u{8fa3}\u{6912}\u{4e5f}\u{7528}\u{5238}",
                    ),
                    (
                        "\u{bd04}\u{c5ec}\u{b984}\u{ac00}\u{c744}\u{aca8}\u{c6b8} (Still Life)",
                        "BIGBANG",
                    ),
                    (
                        "\u{6253}\u{4e0a}\u{82b1}\u{706b}",
                        "DAOKO, \u{7c73}\u{6d25}\u{7384}\u{5e2b}",
                    ),
                    (
                        "\u{5149}\u{5e74}\u{4e4b}\u{5916}",
                        "G.E.M. \u{9093}\u{7d2b}\u{68cb}",
                    ),
                    ("\u{bc24}\u{d3b8}\u{c9c0}", "IU"),
                    ("Lemon", "\u{7c73}\u{6d25}\u{7384}\u{5e2b}"),
                    (
                        "\u{7ea2}\u{8272}\u{9ad8}\u{8ddf}\u{978b}",
                        "\u{8521}\u{5065}\u{96c5}",
                    ),
                ];
                let rename = |track: &mut Track, (title, artist): (&str, &str)| {
                    track.name = title.to_string();
                    track.artists = vec![ArtistRef {
                        id: None,
                        name: artist.to_string(),
                        uri: None,
                    }];
                };
                if let Some(page) = app.playlist_pages.get_mut("pl1") {
                    for (entry, names) in page.items.items.iter_mut().zip(titles) {
                        if let Some(PlayableItem::Track(track)) = &mut entry.item {
                            rename(track, names);
                        }
                    }
                    page.items.revision = crate::model::next_view_revision();
                }
                if let Loadable::Loaded(queue) = &mut app.queue {
                    for (item, names) in queue.queue.iter_mut().zip(titles) {
                        if let PlayableItem::Track(track) = item {
                            rename(track, names);
                        }
                    }
                }
                if let Some(remote) = &mut app.remote
                    && let Some(PlayableItem::Track(track)) = &mut remote.state.item
                {
                    rename(track, titles[0]);
                }
                if let Some(track) = app.track_cache.get_mut("trk0") {
                    rename(track, titles[0]);
                }
                if let Loadable::Loaded(playlists) = &mut app.library.playlists {
                    let names = [
                        "\u{901a}\u{52e4}\u{306e}BGM",
                        "\u{7761}\u{524d}\u{6b4c}\u{5355}",
                        "\u{cd9c}\u{adfc}\u{ae38} \u{d50c}\u{b808}\u{c774}\u{b9ac}\u{c2a4}\u{d2b8}",
                    ];
                    for (playlist, name) in playlists.iter_mut().skip(3).zip(names) {
                        playlist.name = name.to_string();
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppOptions;
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    fn frame(ctx: &egui::Context, app: &mut App) {
        frame_events(ctx, app, Vec::new());
    }

    fn frame_events(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            app.frame_ui(ui);
        });
        output.textures_delta.clear();
    }

    /// Every page, panel, and dialog lays out without panicking.
    #[test]
    fn every_surface_renders_headless() {
        let root = std::env::temp_dir().join(format!("oxidify-render-test-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let ctx = egui::Context::default();
        let waker = crate::backend::Waker::default();
        waker.attach(&ctx);
        let mut app = App::new(
            &waker,
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.attach(&ctx);
        populate(&mut app);

        let pages = [
            Page::Home,
            Page::TopSongs,
            Page::Search,
            Page::LikedSongs,
            Page::Albums,
            Page::Artists,
            Page::Podcasts,
            Page::Episodes,
            Page::Stats,
            Page::Playlist("pl1".into()),
            Page::Playlist("missing".into()),
            Page::Album("alb0".into()),
            Page::Artist("art0".into()),
            Page::Show("sh0".into()),
            Page::Queue,
            Page::Settings,
        ];
        for page in pages {
            app.open(page.clone());
            for _ in 0..3 {
                frame(&ctx, &mut app);
            }
            assert_eq!(app.page(), &page);
        }
        app.settings.sidebar_visible = false;
        frame(&ctx, &mut app);
        app.settings.sidebar_visible = true;
        app.show_queue_panel = true;
        app.show_devices = true;
        frame(&ctx, &mut app);
        app.show_devices = false;
        app.show_queue_panel = false;
        app.show_now_playing_panel = true;
        for _ in 0..2 {
            frame(&ctx, &mut app);
        }
        app.settings.sidebar_collapsed = true;
        for filter in HomeFilter::ALL {
            app.home.filter = filter;
            app.open(Page::Home);
            frame(&ctx, &mut app);
        }
        app.settings.sidebar_collapsed = false;
        app.settings.sidebar_grid = true;
        app.open(Page::Playlist("pl1".into()));
        for _ in 0..2 {
            frame(&ctx, &mut app);
        }
        app.settings.sidebar_grid = false;
        assert!(app.palette.accent.b() > app.palette.accent.g());
        app.settings.accent = crate::settings::Accent::Green;
        app.actions.push(Action::SettingsChanged);
        frame(&ctx, &mut app);
        assert!(app.palette.accent.g() > app.palette.accent.b());
        app.settings.accent = crate::settings::Accent::Oxide;
        app.actions.push(Action::SettingsChanged);
        frame(&ctx, &mut app);
        assert!(app.palette.accent.b() > app.palette.accent.g());
        app.show_now_playing_panel = false;
        for dialog in [
            Dialog::Shortcuts,
            Dialog::Jump,
            Dialog::CreatePlaylist {
                name: "x".into(),
                public: true,
                add_uris: vec![],
            },
            Dialog::EditPlaylist {
                id: "pl1".into(),
                name: "x".into(),
                description: String::new(),
                public: false,
            },
            Dialog::ConfirmDeletePlaylist {
                id: "pl1".into(),
                name: "x".into(),
                owned: true,
            },
        ] {
            app.dialog = Some(dialog);
            frame(&ctx, &mut app);
        }
        app.settings.theme = crate::settings::ThemeChoice::Light;
        app.actions.push(Action::SettingsChanged);
        app.open(Page::Home);
        for _ in 0..3 {
            frame(&ctx, &mut app);
        }
        assert!(!app.palette.dark);
        app.auth = AuthStatus::SignedOut;
        app.user = None;
        app.settings.web_client_id = None;
        frame(&ctx, &mut app);
        crate::ui::local_playlists::open_paste(&ctx);
        frame(&ctx, &mut app);
        app.actions.push(Action::ImportLocalPlaylist {
            name: "Road trip".into(),
            text: "Daft Punk - One More Time\nPhoenix - Lisztomania".into(),
            replace: None,
        });
        frame(&ctx, &mut app);
        assert_eq!(app.settings.local_playlists[0].tracks.len(), 2);
        app.settings.playback_backend = crate::settings::PlaybackBackend::Alternate;
        app.local_playback = crate::backend::LocalPlayback::AlternateReady {
            source: "demo".into(),
        };
        app.actions.push(Action::PlayLocalPlaylist {
            id: app.settings.local_playlists[0].id,
            track: None,
        });
        frame(&ctx, &mut app);
        assert!(app.optimistic_playing());
        assert!(
            app.pending_play_keys()
                .iter()
                .any(|uri| uri.starts_with("oxidify:local:"))
        );
        frame_events(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        app.auth = AuthStatus::WaitingForBrowser {
            url: "https://accounts.spotify.com/authorize?demo=1".into(),
        };
        frame(&ctx, &mut app);
        #[cfg(feature = "demo")]
        for fixture in ["update", "update-downloading", "update-ready"] {
            apply_flags(&mut app, None, Some(fixture));
            frame(&ctx, &mut app);
        }
        crate::ui::login::show_setup_help(&ctx);
        frame(&ctx, &mut app);
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// A drag in flight renders, and releasing it over an owned playlist
    /// row lands in the same add-to-playlist plumbing the row menu uses.
    #[test]
    fn dropping_a_song_on_a_sidebar_playlist_adds_it() {
        let root = std::env::temp_dir().join(format!("oxidify-drag-test-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let ctx = egui::Context::default();
        let waker = crate::backend::Waker::default();
        waker.attach(&ctx);
        let mut app = App::new(
            &waker,
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.attach(&ctx);
        populate(&mut app);
        app.open(Page::Playlist("pl1".into()));
        for _ in 0..3 {
            frame(&ctx, &mut app);
        }

        // Sweep a held track down the sidebar; somewhere along the sweep
        // the pointer crosses an owned playlist row, and releasing there
        // must mark the playlist edit busy through the existing plumbing.
        // Where exactly the rows sit depends on the loaded fonts, so the
        // sweep does not hardcode a row position.
        let mut dropped = false;
        for step in 0..40 {
            let pos = egui::pos2(120.0, 120.0 + step as f32 * 15.0);
            egui::DragAndDrop::set_payload(
                &ctx,
                DragTrack {
                    uri: "spotify:track:trk0".into(),
                    title: "Fragments".into(),
                    image: None,
                    from: None,
                },
            );
            frame_events(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
            frame_events(
                &ctx,
                &mut app,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(!egui::DragAndDrop::has_any_payload(&ctx));
            if app.playlist_busy || matches!(app.dialog, Some(Dialog::ConfirmAddToPlaylist { .. }))
            {
                dropped = true;
                break;
            }
        }
        assert!(dropped, "no sweep position landed on an owned playlist row");
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Pins are pins: dropping a pinned row at the top of the block
    /// reorders the pins themselves, and the rest of the shelf stays in
    /// its automatic order.
    #[test]
    fn dragging_within_the_pinned_block_reorders_it() {
        let root =
            std::env::temp_dir().join(format!("oxidify-reorder-test-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let ctx = egui::Context::default();
        let waker = crate::backend::Waker::default();
        waker.attach(&ctx);
        let mut app = App::new(
            &waker,
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.attach(&ctx);
        populate(&mut app);
        app.settings.pinned_contexts =
            vec!["spotify:playlist:pl2".into(), "spotify:playlist:pl4".into()];
        for _ in 0..3 {
            frame(&ctx, &mut app);
        }

        // Sweep from the top: the first slot inside the list drops the
        // dragged row right under Liked Songs. Where the list begins
        // depends on the loaded fonts, so the sweep does not hardcode it.
        let mut dropped = false;
        for step in 0..40 {
            let pos = egui::pos2(120.0, 100.0 + step as f32 * 10.0);
            egui::DragAndDrop::set_payload(
                &ctx,
                DragEntry {
                    uri: "spotify:playlist:pl4".into(),
                    title: "Release Radar".into(),
                    image: None,
                },
            );
            frame_events(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
            frame_events(
                &ctx,
                &mut app,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            egui::DragAndDrop::clear_payload(&ctx);
            if app.settings.pinned_contexts.first().map(String::as_str)
                == Some("spotify:playlist:pl4")
            {
                dropped = true;
                break;
            }
        }
        assert!(dropped, "no sweep position landed in the pinned block");
        assert_eq!(
            app.settings.pinned_contexts,
            vec![
                "spotify:playlist:pl4".to_string(),
                "spotify:playlist:pl2".to_string(),
            ],
        );
        assert!(app.settings.sidebar_order.is_empty());
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// A drop between two unpinned playlists creates the custom order too:
    /// nothing was pinned, so the snapshot is simply the shelf as shown
    /// with the moved row in its new place.
    #[test]
    fn dropping_between_unpinned_playlists_creates_the_custom_order() {
        let root =
            std::env::temp_dir().join(format!("oxidify-unpinned-test-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let ctx = egui::Context::default();
        let waker = crate::backend::Waker::default();
        waker.attach(&ctx);
        let mut app = App::new(
            &waker,
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.attach(&ctx);
        populate(&mut app);
        assert!(app.settings.pinned_contexts.is_empty());
        assert!(app.settings.sidebar_order.is_empty());
        for _ in 0..3 {
            frame(&ctx, &mut app);
        }

        // Sweep from the top; the first slot inside the list is the one
        // right under Liked Songs, between what were the first two
        // unpinned playlists.
        let mut dropped = false;
        for step in 0..40 {
            let pos = egui::pos2(120.0, 100.0 + step as f32 * 10.0);
            egui::DragAndDrop::set_payload(
                &ctx,
                DragEntry {
                    uri: "spotify:playlist:pl4".into(),
                    title: "Release Radar".into(),
                    image: None,
                },
            );
            frame_events(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
            frame_events(
                &ctx,
                &mut app,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            egui::DragAndDrop::clear_payload(&ctx);
            if !app.settings.sidebar_order.is_empty() {
                dropped = true;
                break;
            }
        }
        assert!(dropped, "no sweep position landed below Liked Songs");
        let expected: Vec<String> = std::iter::once(4)
            .chain((0..PLAYLISTS.len()).filter(|index| *index != 4))
            .map(|index| format!("spotify:playlist:pl{index}"))
            .collect();
        assert_eq!(app.settings.sidebar_order, expected);
        assert!(app.settings.pinned_contexts.is_empty());
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Dragging a row within an owned playlist's table moves it through
    /// the same MoveInPlaylist action the menu's move items use: the slot
    /// is Spotify's insert-before, which the handler mirrors locally
    /// before asking the server.
    #[test]
    fn dragging_a_row_within_a_playlist_reorders_it() {
        let root = std::env::temp_dir().join(format!("oxidify-move-test-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let ctx = egui::Context::default();
        let waker = crate::backend::Waker::default();
        waker.attach(&ctx);
        let mut app = App::new(
            &waker,
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.attach(&ctx);
        populate(&mut app);
        app.open(Page::Playlist("pl1".into()));
        for _ in 0..3 {
            frame(&ctx, &mut app);
        }
        let order = |app: &App| -> Vec<String> {
            app.playlist_pages["pl1"]
                .items
                .items
                .iter()
                .filter_map(|item| item.playable().map(|playable| playable.uri().to_string()))
                .collect()
        };
        let original = order(&app);
        let from = 5usize;
        let held = |from: usize, uri: &str| DragTrack {
            uri: uri.to_string(),
            title: "Closer".into(),
            image: None,
            from: Some(("pl1".into(), from as u32)),
        };

        // Sweep the held row down the page; above the table nothing
        // bites, and the first slot inside it lands the row above its old
        // place. Where the table begins depends on the loaded fonts, so
        // the sweep does not hardcode it.
        let mut landed = None;
        for step in 0..45 {
            let pos = egui::pos2(700.0, 120.0 + step as f32 * 15.0);
            egui::DragAndDrop::set_payload(&ctx, held(from, &original[from]));
            frame_events(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
            frame_events(
                &ctx,
                &mut app,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            egui::DragAndDrop::clear_payload(&ctx);
            if app.playlist_busy {
                landed = Some(pos);
                break;
            }
        }
        let landed = landed.expect("no sweep position landed inside the table");
        let drop_at = |ctx: &egui::Context, app: &mut App, payload: DragTrack| {
            egui::DragAndDrop::set_payload(ctx, payload);
            frame_events(ctx, app, vec![egui::Event::PointerMoved(landed)]);
            frame_events(
                ctx,
                app,
                vec![egui::Event::PointerButton {
                    pos: landed,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            egui::DragAndDrop::clear_payload(ctx);
        };
        // The handler mirrored the move locally: the dragged row moved
        // up, everything else kept its order.
        let now = order(&app);
        let to = now
            .iter()
            .position(|uri| *uri == original[from])
            .expect("the dragged row vanished");
        assert!(to < from, "the row should have moved up, not to {to}");
        let mut expected = original.clone();
        let moved = expected.remove(from);
        expected.insert(to, moved);
        assert_eq!(now, expected);

        // Dropping the row on the same slot again moves nothing: the slot
        // is insert-before, so a row's own edges are a no-op. A slot sent
        // one row out would move it here.
        app.playlist_busy = false;
        drop_at(&ctx, &mut app, held(to, &expected[to]));
        assert!(!app.playlist_busy, "a row dropped on its own slot moved");
        assert_eq!(order(&app), expected);

        // A sorted view refuses the move: positions on screen no longer
        // match the server's.
        app.table_sorts.insert(
            Page::Playlist("pl1".into()),
            TableSort {
                column: SortColumn::Title,
                ascending: true,
            },
        );
        frame(&ctx, &mut app);
        drop_at(&ctx, &mut app, held(to, &expected[to]));
        assert!(!app.playlist_busy, "a sorted view accepted a move");
        assert_eq!(order(&app), expected);
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// The custom order is a setting like any other: it survives the trip
    /// through the settings file, and older files without it stay in the
    /// automatic order.
    #[test]
    fn custom_sidebar_order_round_trips_through_settings() {
        let settings = Settings {
            sidebar_order: vec![
                "spotify:playlist:pl4".to_string(),
                "spotify:playlist:pl0".to_string(),
            ],
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.sidebar_order, settings.sidebar_order);
        let older: Settings = serde_json::from_str("{}").unwrap();
        assert!(older.sidebar_order.is_empty());
    }

    fn fresh_app(name: &str) -> (std::path::PathBuf, egui::Context, App) {
        let root = std::env::temp_dir().join(format!("oxidify-{name}-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let ctx = egui::Context::default();
        let waker = crate::backend::Waker::default();
        waker.attach(&ctx);
        let mut app = App::new(
            &waker,
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.attach(&ctx);
        populate(&mut app);
        (root, ctx, app)
    }

    /// The column beside the page holds one panel at a time: opening Now
    /// Playing, the queue, or the lyrics closes whichever was open, and
    /// the Now Playing choice is remembered across runs like the queue's.
    #[test]
    fn the_right_column_holds_one_panel_at_a_time() {
        let (root, ctx, mut app) = fresh_app("one-panel");
        app.show_queue_panel = true;
        frame(&ctx, &mut app);
        app.actions.push(Action::ToggleNowPlayingPanel);
        frame(&ctx, &mut app);
        assert!(app.show_now_playing_panel);
        assert!(!app.show_queue_panel);
        assert!(!app.show_lyrics_panel);
        app.actions.push(Action::ToggleLyricsPanel);
        frame(&ctx, &mut app);
        assert!(app.show_lyrics_panel);
        assert!(!app.show_now_playing_panel);
        app.actions.push(Action::ToggleQueuePanel);
        frame(&ctx, &mut app);
        assert!(app.show_queue_panel);
        assert!(!app.show_lyrics_panel);
        app.actions.push(Action::ToggleNowPlayingPanel);
        frame(&ctx, &mut app);
        assert!(app.show_now_playing_panel);
        assert!(!app.show_queue_panel);
        // Closing it leaves the column empty rather than bringing another
        // panel back.
        app.actions.push(Action::ToggleNowPlayingPanel);
        frame(&ctx, &mut app);
        assert!(!app.show_now_playing_panel && !app.show_queue_panel && !app.show_lyrics_panel);
        // Demo mode never writes the session file, so the round trip is
        // taken on the record itself: the new field survives, and older
        // files without it leave the view closed.
        let session = crate::settings::SessionState {
            queue_open: Some(false),
            now_playing_open: Some(true),
            ..Default::default()
        };
        let json = serde_json::to_string(&session).unwrap();
        let restored: crate::settings::SessionState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.now_playing_open, Some(true));
        assert_eq!(restored.queue_open, Some(false));
        let older: crate::settings::SessionState =
            serde_json::from_str(r#"{"queue_open": true}"#).unwrap();
        assert_eq!(older.now_playing_open, None);
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Folding the library is a setting that survives the next start, and
    /// folding a hidden library shows it as the rail rather than leaving
    /// nothing on screen.
    #[test]
    fn folding_the_library_is_remembered_and_unhides_it() {
        let (root, ctx, mut app) = fresh_app("fold");
        assert!(!app.settings.sidebar_collapsed);
        app.actions.push(Action::ToggleSidebarCollapsed);
        frame(&ctx, &mut app);
        assert!(app.settings.sidebar_collapsed);
        app.settings.sidebar_visible = false;
        app.actions.push(Action::ToggleSidebarCollapsed);
        frame(&ctx, &mut app);
        assert!(!app.settings.sidebar_collapsed);
        assert!(app.settings.sidebar_visible);
        app.settings.sidebar_collapsed = true;
        let json = serde_json::to_string(&app.settings).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert!(restored.sidebar_collapsed);
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// The folded rail is still the library: clicking a cover opens its
    /// page. The sweep starts under the rail's header and stops at the
    /// first row, Liked Songs, wherever the loaded fonts put it.
    #[test]
    fn the_folded_library_still_opens_its_rows() {
        let (root, ctx, mut app) = fresh_app("rail");
        app.settings.sidebar_collapsed = true;
        app.open(Page::Home);
        for _ in 0..3 {
            frame(&ctx, &mut app);
        }
        // The header (the icon that opens the library out, and Create)
        // sits in the first hundred points under the top bar; the sweep
        // starts beneath it so it does not unfold the rail on the way.
        let rail_center_x = crate::theme::PANEL_GAP + crate::theme::RAIL_WIDTH / 2.0;
        let mut opened = false;
        for step in 0..40 {
            let pos = egui::pos2(rail_center_x, 165.0 + step as f32 * 10.0);
            frame_events(&ctx, &mut app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame_events(
                    &ctx,
                    &mut app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            if app.page() == &Page::LikedSongs {
                opened = true;
                break;
            }
            assert_eq!(
                app.page(),
                &Page::Home,
                "a click above the rows must open nothing else"
            );
            assert!(
                app.settings.sidebar_collapsed,
                "the sweep unfolded the rail"
            );
        }
        assert!(opened, "no click on the rail opened Liked Songs");
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Home's Podcasts chip asks for the library's podcasts and episodes
    /// when they have not been fetched; All asks for nothing extra, so
    /// opening Home stays as cheap as it was.
    #[test]
    fn the_podcasts_chip_asks_for_the_shelves_it_shows() {
        let (root, ctx, mut app) = fresh_app("podcasts-chip");
        app.library.shows.reset();
        app.library.episodes.reset();
        app.open(Page::Home);
        frame(&ctx, &mut app);
        assert!(!app.library.shows.loading);
        assert!(!app.library.episodes.loading);
        app.actions
            .push(Action::SetHomeFilter(HomeFilter::Podcasts));
        frame(&ctx, &mut app);
        assert_eq!(app.home.filter, HomeFilter::Podcasts);
        frame(&ctx, &mut app);
        assert!(
            app.library.shows.loading,
            "the podcasts shelf was not asked for"
        );
        assert!(
            app.library.episodes.loading,
            "the episodes were not asked for"
        );
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }
}
