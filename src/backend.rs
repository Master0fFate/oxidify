//! The bridge between the interface thread and everything asynchronous.
//!
//! egui runs on the main thread and must never block. A dedicated tokio
//! runtime hosts the librespot engine, the Web API client, sign-in, and
//! artwork fetches; the two sides talk through channels. Every event wakes
//! the interface with `request_repaint`, so the app stays event-driven and
//! idle when nothing is happening.

mod local_track_lookup;
mod playlist_cache;
mod top_tracks_cache;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use librespot_core::authentication::Credentials;
use tokio::sync::{mpsc, oneshot, watch};

use crate::alternate::{self, AlternateConfig, AlternateHandle};
use crate::api::client::SessionEpoch;
use crate::api::models::*;
use crate::api::{
    AccountId, ApiError, ApiGateway, ApiSource, NetActivity, Operation, PlayRequest, PlaylistId,
    SessionState, TokenProvider, WebTokens,
};
use crate::images::{ArtLoader, accent_color};
use crate::local_playlists::{LocalPlaylistTrack, LocalTrackMatches};
use crate::paths::AppDirs;
use crate::player::{
    Engine, EngineConfig, EngineEvent, Heard, LoadSpec, LocalState, Playback, PlayerCommand,
    RepeatMode,
};
use crate::settings::{PlaybackBackend, ProxySetting};
use crate::updates::{self, InstallTarget, Release};
use local_track_lookup::discard_retired_track_metadata;

pub type ApiResult<T> = Result<T, ApiError>;
pub type UpdateDownload = Result<updates::PreparedUpdate, String>;

const PREMIUM_NEEDED: &str = "Local playback needs Spotify Premium.";
const REJECTED_GRANT: &str = "Spotify rejected the saved sign-in. Please sign in again.";
const ENGINE_RETRY_DELAYS: [u64; 6] = [5, 15, 60, 120, 300, 600];
const ENGINE_CONNECT_TIMEOUT: Duration = Duration::from_secs(75);
const RESUME_WINDOW: Duration = Duration::from_secs(120);
pub const PLAYLIST_PAGE_SIZE: u32 = 50;
const LOCAL_MATCH_CONCURRENCY: usize = 3;
const LOCAL_MATCH_PASSES: u32 = 3;
const LOCAL_MATCH_REVIEW_SCORE: f32 = 0.35;

#[derive(Clone, Debug, PartialEq)]
pub enum AuthStatus {
    Starting,
    SignedOut,
    WaitingForBrowser { url: String },
    Connecting,
    Connected { username: String },
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum WebSession {
    SignedOut,
    WaitingForSignIn,
    Connecting,
    SignedIn { id: String, name: String },
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteAction {
    Play,
    Pause,
    Next,
    Previous,
    Seek,
    Volume,
    Shuffle,
    Repeat,
}

#[derive(Clone, Debug)]
pub enum ApiRequest {
    Me,
    Devices,
    PlaybackState {
        seq: u64,
    },
    Queue,
    RecentlyPlayed {
        generation: u64,
    },
    TopTracks {
        offset: u32,
        full: bool,
        generation: u64,
        read_cache: bool,
    },
    TopArtists {
        generation: u64,
    },
    Recommendations {
        seed_tracks: Vec<String>,
        seed_artists: Vec<String>,
        generation: u64,
    },
    Discover {
        term: String,
        generation: u64,
    },
    MyPlaylists {
        offset: u32,
        generation: u64,
        revision: u64,
    },
    Playlist {
        id: String,
        generation: u64,
    },
    PlaylistItems {
        id: String,
        offset: u32,
        generation: u64,
    },
    ImportSpotifyPlaylist {
        id: String,
        request: u64,
        by_link: bool,
        artwork_only: bool,
    },
    /// A slice of a playlist read only for who added its songs; the rows
    /// on screen stay untouched.
    PlaylistSample {
        id: String,
        offset: u32,
        generation: u64,
    },
    CreatePlaylist {
        name: String,
        public: bool,
        description: String,
    },
    UpdatePlaylist {
        id: String,
        name: Option<String>,
        description: Option<String>,
        public: Option<bool>,
    },
    AddToPlaylist {
        playlist_id: String,
        playlist_name: String,
        uris: Vec<String>,
        position: Option<u32>,
    },
    RemoveFromPlaylist {
        playlist_id: String,
        uris: Vec<String>,
        snapshot_id: Option<String>,
    },
    ReorderPlaylist {
        playlist_id: String,
        range_start: u32,
        insert_before: u32,
        snapshot_id: Option<String>,
    },
    FollowPlaylist {
        id: String,
        follow: bool,
        revision: u64,
    },
    SavedTracks {
        offset: u32,
        revision: u64,
    },
    SavedAlbums {
        offset: u32,
        revision: u64,
    },
    FollowedArtists {
        after: Option<String>,
        revision: u64,
    },
    SavedShows {
        offset: u32,
        revision: u64,
    },
    SavedEpisodes {
        offset: u32,
        revision: u64,
    },
    SetSaved {
        uris: Vec<String>,
        revisions: Vec<u64>,
        saved: bool,
    },
    Contains {
        uris: Vec<String>,
        revisions: Vec<u64>,
    },
    /// A search as the interface asks for it. The worker splits it into
    /// the two halves below, so each shows as soon as it arrives.
    Search {
        query: String,
        serial: u64,
    },
    /// Songs, artists, albums, podcasts, and episodes: the catalogue,
    /// which a personal app answers fastest.
    SearchCatalogue {
        query: String,
        serial: u64,
    },
    /// Playlists, which only the shared app may search for.
    SearchPlaylists {
        query: String,
        serial: u64,
    },
    Artist {
        id: String,
    },
    ArtistTopTracks {
        id: String,
    },
    ArtistAlbums {
        id: String,
        groups: String,
        offset: u32,
    },
    RelatedArtists {
        id: String,
    },
    Album {
        id: String,
    },
    AlbumTracks {
        id: String,
        offset: u32,
    },
    QueueAlbumTracks {
        id: String,
        offset: u32,
    },
    Show {
        id: String,
    },
    ShowEpisodes {
        id: String,
        offset: u32,
    },
    Track {
        id: String,
    },
    Remote {
        action: RemoteAction,
        device_id: Option<String>,
        play: Option<PlayRequest>,
        position_ms: u32,
        percent: u8,
        flag: bool,
        repeat: String,
    },
    Transfer {
        device_id: String,
        play: bool,
    },
    /// Shuffle on, then start the context, one after the other: sent as two
    /// independent requests they race, and shuffle sometimes lost.
    ShufflePlay {
        device_id: Option<String>,
        play: PlayRequest,
    },
    AddToQueue {
        uri: String,
        device_id: Option<String>,
        label: String,
    },
    AddManyToQueue {
        uris: Vec<String>,
        device_id: Option<String>,
        label: String,
    },
}

impl ApiRequest {
    fn background(&self) -> bool {
        matches!(
            self,
            Self::PlaybackState { .. }
                | Self::RecentlyPlayed { .. }
                | Self::TopTracks { full: false, .. }
                | Self::TopArtists { .. }
                | Self::Recommendations { .. }
                | Self::Discover { .. }
                | Self::MyPlaylists { .. }
                | Self::PlaylistSample { .. }
                | Self::Contains { .. }
        )
    }
}

#[derive(Debug)]
pub enum ApiResponse {
    Me(ApiResult<User>),
    Devices(ApiResult<Vec<Device>>),
    PlaybackState {
        seq: u64,
        result: ApiResult<Option<PlaybackState>>,
    },
    Queue(ApiResult<Queue>),
    RecentlyPlayed {
        generation: u64,
        result: ApiResult<Vec<PlayHistory>>,
    },
    TopTracks {
        offset: u32,
        full: bool,
        generation: u64,
        result: ApiResult<Page<Track>>,
    },
    TopArtists {
        generation: u64,
        result: ApiResult<Vec<Artist>>,
    },
    Recommendations {
        generation: u64,
        result: ApiResult<Vec<Track>>,
    },
    Discover {
        term: String,
        generation: u64,
        result: ApiResult<Vec<Playlist>>,
    },
    MyPlaylists {
        offset: u32,
        generation: u64,
        revision: u64,
        result: ApiResult<Page<Playlist>>,
    },
    Playlist {
        id: String,
        generation: u64,
        result: ApiResult<Playlist>,
    },
    PlaylistItems {
        id: String,
        offset: u32,
        generation: u64,
        result: ApiResult<Page<PlaylistItem>>,
    },
    SpotifyPlaylistImport {
        id: String,
        request: u64,
        result: ApiResult<crate::web_player::ImportedPlaylist>,
    },
    PlaylistSample {
        id: String,
        generation: u64,
        result: ApiResult<Page<PlaylistItem>>,
    },
    PlaylistCreated(ApiResult<Playlist>),
    PlaylistUpdated {
        id: String,
        result: ApiResult<()>,
    },
    PlaylistItemsChanged {
        id: String,
        message: String,
        result: ApiResult<Option<String>>,
    },
    PlaylistFollowChanged {
        id: String,
        followed: bool,
        revision: u64,
        result: ApiResult<()>,
    },
    SavedTracks {
        offset: u32,
        revision: u64,
        result: ApiResult<Page<SavedTrack>>,
    },
    SavedAlbums {
        offset: u32,
        revision: u64,
        result: ApiResult<Page<SavedAlbum>>,
    },
    FollowedArtists {
        after: Option<String>,
        revision: u64,
        result: ApiResult<CursorPage<Artist>>,
    },
    SavedShows {
        offset: u32,
        revision: u64,
        result: ApiResult<Page<SavedShow>>,
    },
    SavedEpisodes {
        offset: u32,
        revision: u64,
        result: ApiResult<Page<SavedEpisode>>,
    },
    SavedChanged {
        uris: Vec<String>,
        revisions: Vec<u64>,
        saved: bool,
        result: ApiResult<()>,
    },
    Contains {
        uris: Vec<String>,
        revisions: Vec<u64>,
        result: ApiResult<Vec<bool>>,
    },
    /// The catalogue half of a search: everything but playlists.
    SearchCatalogue {
        query: String,
        serial: u64,
        result: ApiResult<SearchResults>,
    },
    /// The playlist half of a search.
    SearchPlaylists {
        query: String,
        serial: u64,
        result: ApiResult<SearchResults>,
    },
    Artist {
        id: String,
        result: ApiResult<Artist>,
    },
    ArtistTopTracks {
        id: String,
        result: ApiResult<Vec<Track>>,
    },
    ArtistAlbums {
        id: String,
        groups: String,
        offset: u32,
        result: ApiResult<Page<Album>>,
    },
    RelatedArtists {
        id: String,
        result: ApiResult<Vec<Artist>>,
    },
    Album {
        id: String,
        result: ApiResult<Album>,
    },
    AlbumTracks {
        id: String,
        offset: u32,
        result: ApiResult<Page<Track>>,
    },
    QueueAlbumTracks {
        id: String,
        offset: u32,
        result: ApiResult<Page<Track>>,
    },
    Show {
        id: String,
        result: ApiResult<Show>,
    },
    ShowEpisodes {
        id: String,
        offset: u32,
        result: ApiResult<Page<Episode>>,
    },
    Track {
        id: String,
        result: ApiResult<Track>,
    },
    Remote {
        action: RemoteAction,
        result: ApiResult<()>,
    },
    Transferred {
        device_id: String,
        result: ApiResult<()>,
    },
    QueueAdded {
        label: String,
        result: ApiResult<()>,
    },
}

pub enum Command {
    /// Start (or restart) the Web API sign-in in the browser.
    SignIn {
        client_id: String,
    },
    CancelSignIn,
    SpotifyWebSignIn,
    SpotifyWebCancelSignIn,
    SpotifyWebSignOut,
    SpotifyWebCookie {
        attempt: u64,
        cookie: String,
    },
    SpotifyWebConnected {
        attempt: u64,
        session: WebSessionCandidate,
        cookie: String,
        id: String,
        name: String,
    },
    SpotifyWebFailed {
        attempt: u64,
        error: String,
        expired: bool,
    },
    SpotifyWebCancelled {
        attempt: u64,
    },
    SpotifyWebExpired {
        generation: u64,
        session: Arc<crate::web_player::Session>,
    },
    SpotifyWebLibrary,
    SpotifyWebPlaylist {
        id: String,
        request: u64,
        by_link: bool,
    },
    /// Drop any search still on its way: the field was cleared.
    CancelSearch,
    SignOut,
    /// Authorize local playback on this computer (a separate browser grant).
    AuthorizePlayback,
    /// Reload the engine config (audio settings or playback source changed).
    RestartEngine {
        config: EngineConfig,
        mode: PlaybackBackend,
        alternate: AlternateConfig,
    },
    Player(PlayerCommand),
    Api(ApiRequest),
    ApiCompleted {
        identity: Option<(ApiSource, u64)>,
        response: Box<ApiResponse>,
    },
    Accent {
        url: String,
    },
    Shutdown,
    /// Internal: the Web API browser flow produced a grant.
    WebSignedIn {
        attempt: u64,
        token: Box<crate::auth::StoredToken>,
    },
    WebVerified {
        source: ApiSource,
        generation: u64,
        token: Box<crate::auth::StoredToken>,
        user: Box<User>,
        persist: Option<Arc<WebTokens>>,
    },
    /// Internal: a Web API browser flow or verification ended (success or not).
    SignInEnded {
        attempt: u64,
        error: Option<String>,
    },
    WebVerificationFailed {
        source: ApiSource,
        generation: u64,
        error: ApiError,
    },
    /// Internal: the playback browser flow ended without a credential.
    PlaybackAuthEnded {
        attempt: u64,
        error: String,
    },
    RetryEngine {
        generation: u64,
    },
    /// Internal: the Web API said which plan the account is on (`None` when
    /// it could not tell).
    AccountChecked {
        source: ApiSource,
        generation: u64,
        premium: Option<bool>,
    },
    /// Internal: the playback grant produced a streaming access token.
    PlaybackAuthorized {
        attempt: u64,
        access_token: String,
    },
    /// Internal: an engine connection attempt finished.
    EngineConnected {
        generation: u64,
        engine: Box<Option<Engine>>,
        credentials: Option<Credentials>,
        error: Option<String>,
    },
    /// Internal: librespot's session ended on its own.
    SessionDropped {
        generation: u64,
        resume: Option<LoadSpec>,
    },
    Reconnect,
    /// Look for Spotify Connect receivers on the local network.
    DiscoverReceivers,
    /// Hand the account to a receiver so it joins Spotify Connect.
    ActivateReceiver(Box<crate::zeroconf::Receiver>),
    /// Ask GitHub whether a newer release exists.
    CheckForUpdates {
        manual: bool,
    },
    /// Fetch and verify the package the listener chose to install.
    DownloadUpdate {
        release: Box<Release>,
        finished: oneshot::Sender<UpdateDownload>,
    },
    /// The words of a track, from LRCLIB.
    Lyrics(Box<LyricsRequest>),
    /// Read a playlist's cached items from disk.
    LoadPlaylistCache {
        id: String,
        generation: u64,
    },
    /// Remember a fully loaded playlist on disk under its snapshot.
    StorePlaylistCache {
        id: String,
        snapshot: String,
        items: Vec<PlaylistItem>,
    },
    ClearLibraryCache,
    ClearArtCache,
    /// Read the playlist list as last seen from disk.
    LoadLibraryCache,
    /// Remember the playlist list on disk.
    StoreLibraryCache(Vec<Playlist>),
    /// Read Liked Songs as last seen from disk.
    LoadLikedCache,
    /// Read the plays counted on this computer.
    LoadHistory {
        request_id: u64,
        revision: u64,
    },
    /// Note one play on disk.
    RecordPlay {
        record: Box<crate::history::PlayRecord>,
        revision: u64,
    },
    /// Forget every play counted on this computer.
    ClearHistory {
        revision: u64,
    },
    /// Remember Liked Songs on disk.
    StoreLikedCache(Vec<SavedTrack>),
    /// Resolve user ids to display names through the streaming session.
    UserNames(Vec<String>),
    ImportYoutubeCookies(std::path::PathBuf),
    RemoveYoutubeCookies,
    ImportYouTubePlaylist {
        request: u64,
        id: String,
        music: bool,
    },
    CheckLocalPlaylistRecording {
        request: u64,
        id: String,
    },
    FindLocalPlaylistMatches {
        playlist: u64,
        tracks: Vec<(usize, LocalPlaylistTrack)>,
        library_matching: bool,
    },
}

pub struct LyricsRequest {
    pub id: u64,
    pub uri: String,
    pub query: crate::lyrics::Query,
}

pub enum Event {
    Auth(AuthStatus),
    SpotifyWebSession(WebSession),
    SpotifyWebLibrary {
        account_id: String,
        result: Result<Vec<Playlist>, String>,
    },
    SpotifyWebPlaylistImport {
        id: String,
        request: u64,
        result: Result<crate::web_player::ImportedPlaylist, String>,
    },
    YouTubePlaylistImport {
        request: u64,
        id: String,
        result: Result<alternate::YoutubePlaylistImport, String>,
    },
    Playback(LocalPlayback),
    /// Receivers seen on the local network that Spotify has not listed.
    Receivers(Vec<crate::zeroconf::Receiver>),
    ReceiverActivated {
        name: String,
        result: Result<(), String>,
    },
    Local(Box<LocalState>),
    Api(Box<ApiResponse>),
    TopSongsCache {
        account_id: String,
        generation: u64,
        tracks: Vec<Track>,
    },
    Accent {
        url: String,
        color: Option<[u8; 3]>,
    },
    Error(String),
    LocalPlaylistRecordingChecked {
        request: u64,
        result: Result<alternate::Candidate, String>,
    },
    LocalPlaylistMatches {
        playlist: u64,
        tracks: Vec<LocalTrackMatches>,
    },
    LocalPlaylistTrackDetails {
        playlist: u64,
        rows: Vec<usize>,
        details: crate::local_playlists::LocalTrackMetadata,
    },
    LocalPlaylistMatchesProgress {
        playlist: u64,
        retrying: bool,
        done: usize,
        total: usize,
    },
    /// The result of a GitHub update check, including failures.
    UpdateChecked {
        manual: bool,
        result: Result<Option<Release>, String>,
    },
    /// The words of a track, or `None` when nobody has transcribed it.
    Lyrics {
        id: u64,
        uri: String,
        result: Result<Option<crate::lyrics::Lyrics>, String>,
    },
    /// A playlist's items as last cached, with the snapshot they belong to.
    PlaylistCache {
        account_id: String,
        id: String,
        generation: u64,
        snapshot: String,
        items: Vec<PlaylistItem>,
    },
    LibraryCacheCleared(Result<u64, String>),
    ArtCacheCleared(Result<u64, String>),
    YoutubeCookies(Result<Option<usize>, String>),
    /// The playlist list as last cached.
    LibraryCache {
        account_id: String,
        playlists: Vec<Playlist>,
    },
    /// Liked Songs as last cached.
    LikedCache {
        account_id: String,
        items: Vec<SavedTrack>,
    },
    /// The plays counted on this computer, oldest first.
    History {
        account_id: String,
        request_id: u64,
        revision: u64,
        records: Vec<crate::history::PlayRecord>,
    },
    HistoryCleared {
        account_id: String,
        revision: u64,
        result: Result<(), String>,
    },
    /// A user id resolved to a display name (`None` when nothing answers).
    UserName {
        id: String,
        name: Option<String>,
    },
}

/// The state of playback on this computer, independent of Web API sign-in.
#[derive(Clone, Debug, PartialEq)]
pub enum LocalPlayback {
    /// Not authorized; local playback is unavailable but the app still works.
    Unavailable,
    /// The browser is open for the playback grant.
    Authorizing,
    /// Connecting the librespot engine.
    Connecting,
    /// This computer is a ready Spotify Connect device.
    Ready {
        device_id: String,
    },
    /// This computer plays matched third-party audio locally. Not Connect.
    AlternateReady {
        source: String,
    },
    Failed(String),
}

/// After Alternate is stopped, Spotify Connect is idle unless an engine is up
/// or a connection is already in flight. `None` means do not overwrite status.
pub fn spotify_idle_status(has_engine: bool, connecting: bool) -> Option<LocalPlayback> {
    if has_engine || connecting {
        None
    } else {
        Some(LocalPlayback::Unavailable)
    }
}

/// What to do after a stored Web grant is loaded, before `/me` returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreProfileSessionPlan {
    pub dispatch_me: bool,
    pub start_local_engine: bool,
}

/// Restore/sign-in may talk to `/me`. They must not start librespot or Alternate.
pub fn pre_profile_session_plan(has_web_token: bool) -> Option<PreProfileSessionPlan> {
    if !has_web_token {
        return None;
    }
    Some(PreProfileSessionPlan {
        dispatch_me: true,
        start_local_engine: false,
    })
}

/// Wakes whichever window currently exists, if any.
///
/// Background services (the runtime, MPRIS, the tray) outlive individual
/// windows: the window is destroyed when it closes to the tray and created
/// again on demand. They therefore hold this handle instead of an
/// `egui::Context`.
#[derive(Clone, Default)]
pub struct Waker(Arc<std::sync::Mutex<Option<egui::Context>>>);

impl Waker {
    pub fn attach(&self, ctx: &egui::Context) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(ctx.clone());
    }

    pub fn detach(&self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    pub fn wake(&self) {
        if let Some(ctx) = self.0.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            ctx.request_repaint();
        }
    }
}

#[derive(Clone)]
struct SessionScope {
    epoch: Arc<SessionEpoch>,
    mine: u64,
}

impl SessionScope {
    fn current(&self) -> bool {
        self.epoch.current.load(Ordering::SeqCst) == self.mine
    }

    fn publish<T>(&self, action: impl FnOnce() -> T) -> Option<T> {
        let _publication = self
            .epoch
            .publication
            .lock()
            .unwrap_or_else(|lock| lock.into_inner());
        self.current().then(action)
    }
}

struct ScopedCommand {
    epoch: u64,
    account: Option<AccountId>,
    command: Command,
}

#[derive(Clone)]
struct CommandSender {
    sender: mpsc::UnboundedSender<ScopedCommand>,
    scope: SessionScope,
}

impl CommandSender {
    fn send(&self, command: Command) -> Result<(), ()> {
        self.sender
            .send(ScopedCommand {
                epoch: self.scope.mine,
                account: None,
                command,
            })
            .map_err(|_| ())
    }
}

struct EventEnvelope {
    event: Event,
    epoch: Option<u64>,
    grant: Option<(Arc<ApiGateway>, ApiSource, u64)>,
    engine: Option<(Arc<AtomicU64>, u64)>,
}

#[derive(Clone)]
struct EventSender {
    sender: std::sync::mpsc::Sender<EventEnvelope>,
    scope: SessionScope,
    grant: Option<(Arc<ApiGateway>, ApiSource, u64)>,
    engine: Option<(Arc<AtomicU64>, u64)>,
}

impl EventSender {
    fn current(&self) -> bool {
        self.scope.current()
            && self
                .grant
                .as_ref()
                .is_none_or(|(api, source, generation)| api.generation(*source) == *generation)
            && self
                .engine
                .as_ref()
                .is_none_or(|(current, mine)| current.load(Ordering::SeqCst) == *mine)
    }

    fn send(&self, event: Event) -> Result<(), ()> {
        let global = matches!(
            event,
            Event::Accent { .. }
                | Event::ArtCacheCleared(_)
                | Event::UpdateChecked { .. }
                | Event::YoutubeCookies(_)
                | Event::LocalPlaylistMatches { .. }
                | Event::LocalPlaylistRecordingChecked { .. }
                | Event::LocalPlaylistTrackDetails { .. }
                | Event::LocalPlaylistMatchesProgress { .. }
                | Event::SpotifyWebSession(_)
                | Event::SpotifyWebLibrary { .. }
                | Event::SpotifyWebPlaylistImport { .. }
                | Event::YouTubePlaylistImport { .. }
        );
        let scoped_catalog = self.grant.is_some()
            && matches!(
                event,
                Event::LocalPlaylistMatches { .. } | Event::LocalPlaylistTrackDetails { .. }
            );
        self.sender
            .send(EventEnvelope {
                event,
                epoch: (!global || scoped_catalog).then_some(self.scope.mine),
                grant: self.grant.clone(),
                engine: self.engine.clone(),
            })
            .map_err(|_| ())
    }
}

type DiskOperation = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

pub struct WebSessionCandidate(Option<Arc<crate::web_player::Session>>);

impl Drop for WebSessionCandidate {
    fn drop(&mut self) {
        if let Some(session) = self.0.take() {
            session.invalidate();
        }
    }
}

struct PlaybackCredentialStage(std::path::PathBuf);

impl PlaybackCredentialStage {
    fn new(parent: &std::path::Path) -> std::io::Result<Self> {
        std::fs::create_dir_all(parent)?;
        let path = parent.join(format!(".playback-{}", rand::random::<u64>()));
        let directory = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut directory = std::fs::DirBuilder::new();
                directory.mode(0o700);
                directory
            }
            #[cfg(not(unix))]
            {
                std::fs::DirBuilder::new()
            }
        };
        directory.create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for PlaybackCredentialStage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The interface's handle to the runtime.
pub struct Backend {
    commands: mpsc::UnboundedSender<ScopedCommand>,
    events: std::sync::mpsc::Receiver<EventEnvelope>,
    epoch: Arc<SessionEpoch>,
    api: Arc<ApiGateway>,
    art: ArtLoader,
    activity: Arc<NetActivity>,
    thread: Option<std::thread::JoinHandle<()>>,
    offline: bool,
}

impl Backend {
    fn http_client(proxy: &ProxySetting) -> reqwest::Result<reqwest::Client> {
        Self::http_builder(proxy)?
            .redirect(Self::http_redirects())
            .build()
    }

    fn http_redirects() -> reqwest::redirect::Policy {
        let normal = reqwest::redirect::Policy::default();
        reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().first().is_some_and(|url| {
                crate::images::youtube_playlist_cover(url.as_str(), None).is_some()
                    || (crate::local_playlists::spotify_cover_url(url.as_str())
                        && !crate::local_playlists::spotify_cover_url(attempt.url().as_str()))
            }) {
                attempt.stop()
            } else {
                normal.redirect(attempt)
            }
        })
    }

    fn http_builder(proxy: &ProxySetting) -> reqwest::Result<reqwest::ClientBuilder> {
        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("oxidify/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(30));
        match proxy {
            ProxySetting::Off => builder = builder.no_proxy(),
            ProxySetting::System => {}
            ProxySetting::Manual {
                address,
                username,
                password,
            } => {
                let mut proxy = reqwest::Proxy::all(address)?;
                if !username.is_empty() {
                    proxy = proxy.basic_auth(username, password);
                }
                builder = builder.proxy(proxy);
            }
        }
        Ok(builder)
    }

    pub fn spawn(
        dirs: AppDirs,
        engine_config: EngineConfig,
        web_client_id: Option<String>,
        waker: Waker,
        playback_mode: PlaybackBackend,
        alternate: AlternateConfig,
        proxy: ProxySetting,
    ) -> Self {
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = std::sync::mpsc::channel();
        let epoch = Arc::new(SessionEpoch::default());
        let worker_epoch = Arc::clone(&epoch);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("oxidify-runtime")
            .enable_all()
            .build()
            .expect("unable to start the async runtime");
        let http = match Self::http_client(&proxy) {
            Ok(http) => http,
            Err(error) => {
                log::error!(
                    "the proxy settings are unusable ({error}); connecting without a proxy"
                );
                reqwest::Client::builder()
                    .user_agent(concat!("oxidify/", env!("CARGO_PKG_VERSION")))
                    .timeout(Duration::from_secs(30))
                    .redirect(Self::http_redirects())
                    .build()
                    .expect("unable to build the HTTP client")
            }
        };
        let art = ArtLoader::new(
            http.clone(),
            runtime.handle().clone(),
            dirs.art_cache_dir(),
            dirs.playlist_covers_dir(),
        );
        let pruning = art.clone();
        runtime.spawn_blocking(move || match pruning.prune_disk_cache() {
            Ok(0) => {}
            Ok(bytes) => log::info!("pruned {bytes} bytes of cached artwork"),
            Err(error) => log::debug!("unable to prune the artwork cache: {error}"),
        });
        let activity = Arc::new(NetActivity::default());
        let api = Arc::new(ApiGateway::with_epoch(
            http.clone(),
            Arc::clone(&activity),
            Some(Arc::clone(&epoch)),
        ));
        let worker_api = Arc::clone(&api);
        let worker_art = art.clone();
        let worker_commands = command_tx.clone();
        let thread = std::thread::Builder::new()
            .name("oxidify-backend".to_string())
            .spawn(move || {
                runtime.block_on(async move {
                    let mut worker = Worker::new(
                        dirs,
                        engine_config,
                        web_client_id,
                        http,
                        worker_art,
                        worker_api,
                        event_tx,
                        worker_commands,
                        worker_epoch,
                        waker,
                        playback_mode,
                        alternate,
                        proxy,
                    );
                    worker.run(command_rx).await;
                });
                // Give librespot's own threads a moment to release the audio device.
                runtime.shutdown_timeout(Duration::from_secs(2));
            })
            .expect("unable to start the backend thread");

        Self {
            commands: command_tx,
            events: event_rx,
            epoch,
            api,
            art,
            activity,
            thread: Some(thread),
            offline: false,
        }
    }

    /// Live network activity, for the interface's busy indicator.
    pub fn activity(&self) -> &NetActivity {
        &self.activity
    }

    /// Stops Spotify-bound commands from leaving the process; artwork and
    /// shutdown still work. Used by the demo mode and by headless tests.
    #[cfg_attr(not(any(test, feature = "demo")), allow(dead_code))]
    pub fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    pub fn send(&self, command: Command) {
        if self.offline
            && !matches!(
                command,
                Command::Accent { .. } | Command::ClearArtCache | Command::Shutdown
            )
        {
            return;
        }
        let changes_session = matches!(&command, Command::SignOut)
            || matches!(&command, Command::SignIn { client_id } if crate::auth::valid_client_id(client_id));
        let epoch = if changes_session {
            let _publication = self
                .epoch
                .publication
                .lock()
                .unwrap_or_else(|lock| lock.into_inner());
            self.epoch.current.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            self.session_epoch()
        };
        let account = if matches!(
            command,
            Command::LoadHistory { .. }
                | Command::RecordPlay { .. }
                | Command::ClearHistory { .. }
                | Command::LoadPlaylistCache { .. }
                | Command::StorePlaylistCache { .. }
                | Command::LoadLibraryCache
                | Command::StoreLibraryCache(_)
                | Command::LoadLikedCache
                | Command::StoreLikedCache(_)
        ) {
            self.api.account()
        } else {
            None
        };
        let _ = self.commands.send(ScopedCommand {
            epoch,
            account,
            command,
        });
    }

    pub fn session_epoch(&self) -> u64 {
        self.epoch.current.load(Ordering::SeqCst)
    }

    pub fn api(&self, request: ApiRequest) {
        self.send(Command::Api(request));
    }

    pub fn player(&self, command: PlayerCommand) {
        self.send(Command::Player(command));
    }

    pub fn poll(&self) -> Vec<Event> {
        let epoch = self.session_epoch();
        self.events
            .try_iter()
            .filter_map(|envelope| {
                let epoch_current = envelope.epoch.is_none_or(|mine| mine == epoch);
                if (!epoch_current && !matches!(envelope.event, Event::LocalPlaylistMatches { .. }))
                    || envelope
                        .engine
                        .as_ref()
                        .is_some_and(|(current, mine)| current.load(Ordering::SeqCst) != *mine)
                {
                    return None;
                }
                if epoch_current
                    && envelope
                        .grant
                        .as_ref()
                        .is_none_or(|(api, source, generation)| {
                            api.generation(*source) == *generation
                                && (!matches!(
                                    envelope.event,
                                    Event::LocalPlaylistMatches { .. }
                                        | Event::LocalPlaylistTrackDetails { .. }
                                ) || api.verification_client(*source).is_current())
                        })
                {
                    return Some(envelope.event);
                }
                if let Event::LocalPlaylistMatches {
                    playlist,
                    mut tracks,
                } = envelope.event
                {
                    discard_retired_track_metadata(&mut tracks);
                    return Some(Event::LocalPlaylistMatches { playlist, tracks });
                }
                let Event::Api(mut response) = envelope.event else {
                    return None;
                };
                let ApiResponse::SpotifyPlaylistImport { result, .. } = response.as_mut() else {
                    return None;
                };
                if !matches!(result, Err(ApiError::SignInExpired { .. })) {
                    *result = Err(ApiError::PlaylistImportInterrupted);
                }
                Some(Event::Api(response))
            })
            .collect()
    }

    pub fn art(&self) -> &ArtLoader {
        &self.art
    }

    pub(crate) fn choose_playlist_cover(
        &self,
        ctx: egui::Context,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<Option<u64>, String>>, String> {
        let art = self.art.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("playlist-cover-picker".into())
            .spawn(move || {
                let result = rfd::FileDialog::new()
                    .set_title("Choose playlist cover")
                    .add_filter("Images", &["jpg", "jpeg", "png", "webp", "bmp"])
                    .pick_file()
                    .map(|path| art.save_playlist_cover(&path))
                    .transpose();
                if let Err(Ok(Some(id))) = sender.send(result) {
                    art.delete_playlist_cover(id);
                }
                ctx.request_repaint();
            })
            .map_err(|_| "Couldn’t open the image picker.".to_string())?;
        Ok(receiver)
    }

    pub(crate) fn choose_spotify_export_file(
        &self,
        ctx: egui::Context,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<Option<String>, String>>, String> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("spotify-export-picker".into())
            .spawn(move || {
                let result = rfd::FileDialog::new()
                    .set_title("Choose Spotify Playlist JSON")
                    .add_filter("Playlist JSON", &["json"])
                    .pick_file()
                    .map(|path| {
                        let mut text = String::new();
                        let limit = crate::local_playlists::MAX_SPOTIFY_EXPORT_BYTES;
                        let mut file = std::fs::File::open(&path)
                            .map_err(|_| "Couldn’t open the Spotify export file.".to_string())?;
                        let mut limited = std::io::Read::take(
                            &mut file,
                            u64::try_from(limit + 1).unwrap_or(u64::MAX),
                        );
                        std::io::Read::read_to_string(&mut limited, &mut text).map_err(|_| {
                            "The Spotify export file isn’t valid UTF-8 text.".to_string()
                        })?;
                        if text.len() > limit {
                            return Err(
                                "The Spotify playlist file is larger than 4 MiB.".to_string()
                            );
                        }
                        Ok(text)
                    })
                    .transpose();
                if sender.send(result).is_err() {
                    log::debug!("Spotify export picker outlived the app");
                }
                ctx.request_repaint();
            })
            .map_err(|_| "Couldn’t open the file picker.".to_string())?;
        Ok(receiver)
    }

    pub(crate) fn delete_playlist_cover(&self, id: u64) {
        let art = self.art.clone();
        let _ = std::thread::Builder::new()
            .name("remove-playlist-cover".into())
            .spawn(move || {
                art.delete_playlist_cover(id);
            });
    }

    pub fn shutdown(&mut self) {
        self.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        // `eframe::run_native` can fail before `main` reaches App::shutdown.
        // Do not detach the worker in that path: it owns the local playback
        // engine, including alternate audio.
        self.shutdown();
    }
}

struct Worker {
    proxy: ProxySetting,
    dirs: AppDirs,
    engine_config: EngineConfig,
    web_client_id: Option<String>,
    http: reqwest::Client,
    api: Arc<ApiGateway>,
    background_api: Arc<tokio::sync::Semaphore>,
    local_match_resolver: Option<Arc<alternate::Resolver>>,
    spotify_embed_cooldown: Arc<tokio::sync::Mutex<Instant>>,
    /// The halves of the search in flight, aborted when a newer one starts
    /// so stale answers never queue behind the request that matters.
    search_tasks: Vec<tokio::task::AbortHandle>,
    update_download: Option<tokio::task::JoinHandle<()>>,
    top_tracks_writes: Arc<top_tracks_cache::Writes>,
    art: ArtLoader,
    events: EventSender,
    commands: CommandSender,
    disk: mpsc::UnboundedSender<DiskOperation>,
    waker: Waker,
    engine: Option<Arc<Engine>>,
    /// The live native mixer's level, consumed with the engine it belongs to.
    heard: Option<Heard>,
    alternate: Option<Arc<AlternateHandle>>,
    playback_mode: PlaybackBackend,
    alternate_config: AlternateConfig,
    /// Drop the next librespot connect result; we switched engines.
    ignore_spotify_engine: bool,
    event_generation: Arc<std::sync::atomic::AtomicU64>,
    /// True while a playback grant or engine connection is in flight, so a
    /// second attempt does not pile up.
    engine_busy: bool,
    restart_pending: bool,
    connecting_generation: u64,
    connecting_credentials: Option<Credentials>,
    authorization_attempt: u64,
    playback_attempt: u64,
    signed_in: bool,
    /// The plan, once the Web API has answered.
    premium: Option<bool>,
    cancel_signin: Option<watch::Sender<bool>>,
    web_signin_task: Option<tokio::task::JoinHandle<()>>,
    web_account: Option<(String, String)>,
    web_session: Option<Arc<crate::web_player::Session>>,
    web_event_generation: Arc<AtomicU64>,
    web_sign_in: Option<tokio::task::JoinHandle<()>>,
    web_sign_in_requested: bool,
    spotify_web_attempt: u64,
    spotify_web_profile: Option<std::path::PathBuf>,
    expected_personal_account: Option<AccountId>,
    reconnects: Vec<Instant>,
    resume: Option<(LoadSpec, Instant)>,
    engine_retries: usize,
    engine_retry_generation: u64,
    engine_retry_quiet: bool,
    authorize_if_rejected: bool,
}

impl Worker {
    #[allow(clippy::too_many_arguments)]
    fn new(
        dirs: AppDirs,
        engine_config: EngineConfig,
        web_client_id: Option<String>,
        http: reqwest::Client,
        art: ArtLoader,
        api: Arc<ApiGateway>,
        events: std::sync::mpsc::Sender<EventEnvelope>,
        commands: mpsc::UnboundedSender<ScopedCommand>,
        epoch: Arc<SessionEpoch>,
        waker: Waker,
        playback_mode: PlaybackBackend,
        alternate_config: AlternateConfig,
        proxy: ProxySetting,
    ) -> Self {
        let scope = SessionScope { mine: 0, epoch };
        let events = EventSender {
            sender: events,
            scope: scope.clone(),
            grant: None,
            engine: None,
        };
        let commands = CommandSender {
            sender: commands,
            scope,
        };
        let (disk, mut operations) = mpsc::unbounded_channel::<DiskOperation>();
        tokio::spawn(async move {
            while let Some(operation) = operations.recv().await {
                operation.await;
            }
        });
        Self {
            dirs,
            engine_config,
            web_client_id,
            api,
            background_api: Arc::new(tokio::sync::Semaphore::new(4)),
            search_tasks: Vec::new(),
            update_download: None,
            local_match_resolver: None,
            spotify_embed_cooldown: Arc::new(tokio::sync::Mutex::new(Instant::now())),
            top_tracks_writes: Arc::default(),
            http,
            art,
            events,
            commands,
            disk,
            waker,
            engine: None,
            heard: None,
            alternate: None,
            playback_mode,
            alternate_config,
            proxy,
            ignore_spotify_engine: false,
            event_generation: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            engine_busy: false,
            restart_pending: false,
            connecting_generation: 0,
            connecting_credentials: None,
            authorization_attempt: 0,
            playback_attempt: 0,
            signed_in: false,
            premium: None,
            cancel_signin: None,
            web_signin_task: None,
            web_account: None,
            web_session: None,
            web_event_generation: Arc::new(AtomicU64::new(0)),
            web_sign_in: None,
            web_sign_in_requested: false,
            spotify_web_attempt: 0,
            spotify_web_profile: None,
            expected_personal_account: None,
            reconnects: Vec::new(),
            resume: None,
            engine_retries: 0,
            engine_retry_generation: 0,
            engine_retry_quiet: false,
            authorize_if_rejected: false,
        }
    }

    fn emit(&self, event: Event) {
        let mut events = self.events.clone();
        let source = match &event {
            Event::Auth(_) | Event::Api(_) => {
                if self.api.shared_ready() {
                    Some(ApiSource::Shared)
                } else if self.api.personal_ready() || self.web_signin_task.is_some() {
                    Some(ApiSource::Personal)
                } else {
                    None
                }
            }
            _ => None,
        };
        events.grant =
            source.map(|source| (Arc::clone(&self.api), source, self.api.generation(source)));
        if matches!(event, Event::Playback(_) | Event::Local(_)) {
            events.engine = Some((
                Arc::clone(&self.event_generation),
                self.event_generation.load(Ordering::SeqCst),
            ));
        }
        let _ = events.send(event);
        self.waker.wake();
    }

    async fn run(&mut self, mut commands: mpsc::UnboundedReceiver<ScopedCommand>) {
        if self.events.scope.current() {
            self.restore_session();
        }
        while let Some(ScopedCommand {
            epoch,
            account,
            command,
        }) = commands.recv().await
        {
            if matches!(command, Command::Shutdown) {
                break;
            }
            if epoch != self.events.scope.epoch.current.load(Ordering::SeqCst)
                && !matches!(
                    command,
                    Command::SignOut
                        | Command::RecordPlay { .. }
                        | Command::ClearHistory { .. }
                        | Command::Accent { .. }
                        | Command::ClearArtCache
                        | Command::CheckForUpdates { .. }
                        | Command::DownloadUpdate { .. }
                        | Command::ImportYoutubeCookies(_)
                        | Command::RemoveYoutubeCookies
                        | Command::FindLocalPlaylistMatches { .. }
                        | Command::CheckLocalPlaylistRecording { .. }
                        | Command::ImportYouTubePlaylist { .. }
                        | Command::SpotifyWebSignIn
                        | Command::SpotifyWebCancelSignIn
                        | Command::SpotifyWebSignOut
                        | Command::SpotifyWebLibrary
                        | Command::SpotifyWebPlaylist { .. }
                        | Command::SpotifyWebCookie { .. }
                        | Command::SpotifyWebCancelled { .. }
                        | Command::SpotifyWebConnected { .. }
                        | Command::SpotifyWebFailed { .. }
                        | Command::SpotifyWebExpired { .. }
                )
            {
                if let Command::EngineConnected {
                    generation, engine, ..
                } = command
                {
                    if let Some(engine) = *engine {
                        engine.shutdown();
                    }
                    if generation == self.connecting_generation {
                        self.engine_busy = false;
                        self.connecting_credentials = None;
                        if self.events.scope.current()
                            && self.signed_in
                            && self.playback_mode == PlaybackBackend::Spotify
                            && self.premium == Some(true)
                            && std::mem::take(&mut self.restart_pending)
                        {
                            self.ignore_spotify_engine = false;
                            self.resume_engine();
                        }
                    }
                }
                continue;
            }
            if epoch == self.events.scope.epoch.current.load(Ordering::SeqCst)
                || matches!(command, Command::SignOut)
            {
                self.events.scope.mine = epoch;
                self.commands.scope.mine = epoch;
            }
            match command {
                Command::Shutdown => break,
                Command::SignIn { client_id } => {
                    let client_id = client_id.trim();
                    if !crate::auth::valid_client_id(client_id) {
                        let message = "Copy the 32-character Client ID from your own app in Spotify’s dashboard.".into();
                        if self.signed_in {
                            self.emit(Event::Error(message));
                        } else {
                            self.emit(Event::Auth(AuthStatus::Failed(message)));
                        }
                        continue;
                    }
                    self.connecting_credentials = None;
                    self.web_client_id = Some(client_id.to_owned());
                    self.signed_in = false;
                    self.premium = None;
                    self.stop_all_engines().await;
                    self.api.clear_all();
                    self.cancel_web_attempt().await;
                    self.expected_personal_account = None;
                    self.sign_in_personal(client_id);
                }
                Command::CancelSignIn => {
                    if self.signed_in {
                        continue;
                    }
                    self.authorization_attempt += 1;
                    self.cancel_web_attempt().await;
                    self.api.clear_all();
                    self.expected_personal_account = None;
                    self.emit(Event::Auth(AuthStatus::SignedOut));
                }
                Command::SignOut => self.sign_out().await,
                Command::SpotifyWebSignIn => self.spotify_web_sign_in(),
                Command::SpotifyWebCancelSignIn => self.spotify_web_cancel(),
                Command::SpotifyWebSignOut => self.spotify_web_forget(),
                Command::SpotifyWebCookie { attempt, cookie } => {
                    if attempt == self.spotify_web_attempt {
                        self.spotify_web_cookie(cookie);
                    }
                }
                Command::SpotifyWebConnected {
                    attempt,
                    mut session,
                    cookie,
                    id,
                    name,
                } => {
                    if attempt == self.spotify_web_attempt {
                        self.spotify_web_connected(session.0.take().unwrap(), cookie, id, name);
                    }
                }
                Command::SpotifyWebExpired {
                    generation,
                    session,
                } => {
                    if self.web_event_generation.load(Ordering::SeqCst) == generation
                        && self
                            .web_session
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &session))
                    {
                        self.spotify_web_retire();
                        if !self.web_sign_in_requested {
                            self.emit(Event::SpotifyWebSession(WebSession::SignedOut));
                        }
                    }
                }
                Command::SpotifyWebLibrary => self.spotify_web_library(),
                Command::SpotifyWebPlaylist {
                    id,
                    request,
                    by_link,
                } => self.spotify_web_playlist(id, request, by_link),
                Command::SpotifyWebFailed {
                    attempt,
                    error,
                    expired,
                } => {
                    if attempt == self.spotify_web_attempt {
                        self.spotify_web_failed(error, expired);
                    }
                }
                Command::SpotifyWebCancelled { attempt } => {
                    if attempt == self.spotify_web_attempt {
                        self.web_sign_in = None;
                        self.web_sign_in_requested = false;
                        self.spotify_web_forget_profile();
                        self.spotify_web_restore_ui();
                    }
                }
                Command::AuthorizePlayback => {
                    if self.playback_mode == PlaybackBackend::Alternate {
                        self.emit(Event::Error(
                            "Spotify Connect is off. Alternate local audio does not use Premium playback authorization.".into(),
                        ));
                    } else {
                        self.authorize_playback();
                    }
                }
                Command::RestartEngine {
                    config,
                    mode,
                    alternate,
                } => {
                    self.switch_playback(config, mode, alternate).await;
                }
                Command::Player(command) => self.player_command(command),
                Command::Api(ApiRequest::Search { query, serial }) => self.search(query, serial),
                Command::CancelSearch => self.cancel_search(),
                Command::Api(request) => {
                    self.dispatch(request);
                }
                Command::ApiCompleted { identity, response } => {
                    let current = identity.is_none_or(|(source, generation)| {
                        self.api.generation(source) == generation
                    });
                    if current {
                        observe_playlists(&self.api, &response);
                        if let ApiResponse::Me(result) = response.as_ref() {
                            let premium = result
                                .as_ref()
                                .ok()
                                .and_then(|user| user.product.as_deref())
                                .map(|product| {
                                    crate::app::is_confirmed_premium_product(Some(product))
                                });
                            if let Some((source, generation)) = identity {
                                let _ = self.commands.send(Command::AccountChecked {
                                    source,
                                    generation,
                                    premium,
                                });
                            }
                        }
                    }
                    if current
                        || matches!(response.as_ref(), ApiResponse::SpotifyPlaylistImport { .. })
                    {
                        let mut events = self.events.clone();
                        events.grant = identity.map(|(source, generation)| {
                            (Arc::clone(&self.api), source, generation)
                        });
                        let _ = events.send(Event::Api(response));
                        self.waker.wake();
                    }
                }
                Command::Accent { url } => self.accent(url),
                Command::WebSignedIn { attempt, token } => {
                    if self.web_signin_task.is_some() && attempt == self.authorization_attempt {
                        self.on_web_signed_in(ApiSource::Personal, *token, true);
                        self.emit(Event::Auth(AuthStatus::Connecting));
                    }
                }
                Command::WebVerified {
                    source,
                    generation,
                    token,
                    user,
                    persist,
                } => self.on_web_verified(source, generation, *token, *user, persist),
                Command::WebVerificationFailed {
                    source,
                    generation,
                    error,
                } => {
                    if self.api.clear_if_current(source, generation) {
                        if matches!(error, ApiError::SignInExpired { .. }) {
                            self.events.scope.publish(|| {
                                crate::auth::StoredToken::remove(&self.token_path(source));
                            });
                        }
                        let other_available = self.api.account().is_some();
                        let restoring_personal = source == ApiSource::Shared
                            && !self.signed_in
                            && self.restore_personal_session();
                        if !other_available && !restoring_personal {
                            if self.signed_in {
                                self.signed_in = false;
                                self.premium = None;
                                self.stop_all_engines().await;
                            }
                            self.emit(Event::Auth(AuthStatus::Failed(web_sign_in_error(
                                source, &error,
                            ))));
                        } else if source == ApiSource::Personal {
                            self.emit(Event::Error(web_sign_in_error(source, &error)));
                        }
                        self.finish_authorization(source);
                    }
                }
                Command::PlaybackAuthorized {
                    attempt,
                    access_token,
                } => {
                    if attempt == self.playback_attempt {
                        let cancelled = self
                            .cancel_signin
                            .as_ref()
                            .is_none_or(|cancel| *cancel.borrow());
                        self.cancel_signin = None;
                        if !cancelled
                            && self.signed_in
                            && self.playback_mode == PlaybackBackend::Spotify
                        {
                            self.connect_engine(Credentials::with_access_token(access_token));
                        }
                    }
                }
                Command::EngineConnected {
                    generation,
                    engine,
                    credentials,
                    error,
                } => self.on_engine_connected(generation, *engine, credentials, error),
                Command::SignInEnded { attempt, error } => {
                    if self.web_signin_task.is_some() && attempt == self.authorization_attempt {
                        self.api.clear(ApiSource::Personal);
                        self.emit(Event::Auth(match error {
                            Some(error) => AuthStatus::Failed(error),
                            None => AuthStatus::SignedOut,
                        }));
                        self.finish_authorization(ApiSource::Personal);
                    }
                }
                Command::RetryEngine { generation } => self.retry_engine(generation),
                Command::PlaybackAuthEnded { attempt, error } => {
                    if attempt == self.playback_attempt {
                        self.cancel_signin = None;
                        self.emit(Event::Playback(if error.contains("cancelled") {
                            LocalPlayback::Unavailable
                        } else {
                            LocalPlayback::Failed(error)
                        }));
                    }
                }
                Command::AccountChecked {
                    source,
                    generation,
                    premium,
                } => {
                    if self.api.generation(source) == generation {
                        self.on_account_checked(premium);
                    }
                }
                Command::SessionDropped { generation, resume } => {
                    if self.event_generation.load(Ordering::SeqCst) == generation {
                        self.resume = resume.map(|spec| (spec, Instant::now()));
                        self.reconnect_engine();
                    }
                }
                Command::Reconnect => self.reconnect_engine(),
                Command::DiscoverReceivers => self.discover_receivers(),
                Command::ActivateReceiver(receiver) => self.activate_receiver(*receiver),
                Command::CheckForUpdates { manual } => self.check_for_updates(manual),
                Command::DownloadUpdate { release, finished } => {
                    self.download_update(*release, finished);
                }
                Command::Lyrics(request) => self.fetch_lyrics(*request),
                Command::LoadPlaylistCache { id, generation } => {
                    self.load_playlist_cache(account, id, generation)
                }
                Command::StorePlaylistCache {
                    id,
                    snapshot,
                    items,
                } => self.store_playlist_cache(account, id, snapshot, items),
                Command::ClearLibraryCache => self.clear_library_cache(),
                Command::ClearArtCache => self.clear_art_cache(),
                Command::LoadLibraryCache => self.load_library_cache(account),
                Command::StoreLibraryCache(playlists) => {
                    self.store_library_cache(account, "playlists.json", &playlists)
                }
                Command::LoadLikedCache => self.load_liked_cache(account),
                Command::LoadHistory {
                    request_id,
                    revision,
                } => self.load_history(account, epoch, request_id, revision),
                Command::RecordPlay { record, revision } => {
                    self.record_play(account, epoch, *record, revision)
                }
                Command::ClearHistory { revision } => self.clear_history(account, epoch, revision),
                Command::ImportYoutubeCookies(path) => self.change_youtube_cookies(Some(path)),
                Command::RemoveYoutubeCookies => self.change_youtube_cookies(None),
                Command::ImportYouTubePlaylist { request, id, music } => {
                    let config = self.alternate_config.clone();
                    let dirs = self.dirs.clone();
                    let proxy = self.proxy.clone();
                    let events = self.events.clone();
                    let waker = self.waker.clone();
                    tokio::spawn(async move {
                        let result =
                            alternate::import_youtube_playlist(&config, &dirs, &proxy, &id, music)
                                .await;
                        let _ = events.send(Event::YouTubePlaylistImport {
                            request,
                            id,
                            result,
                        });
                        waker.wake();
                    });
                }
                Command::CheckLocalPlaylistRecording { request, id } => {
                    let http = self.http.clone();
                    let events = self.events.clone();
                    let waker = self.waker.clone();
                    tokio::spawn(async move {
                        let result = match alternate::NativeYoutube::new(http) {
                            Ok(provider) => provider.recording(&id).await.map_err(|_| "YouTube couldn’t verify this recording. Check the link and try again.".to_owned()),
                            Err(_) => Err("Couldn’t start YouTube lookup.".to_owned()),
                        };
                        let _ =
                            events.send(Event::LocalPlaylistRecordingChecked { request, result });
                        waker.wake();
                    });
                }
                Command::FindLocalPlaylistMatches {
                    playlist,
                    tracks,
                    library_matching,
                } => {
                    let catalog = (epoch == self.events.scope.mine && self.events.scope.current())
                        .then(|| self.api.client_for(Operation::Catalog).ok())
                        .flatten();
                    self.find_local_playlist_matches(playlist, tracks, catalog, library_matching);
                }
                Command::StoreLikedCache(items) => {
                    self.store_library_cache(account, "liked.json", &items)
                }
                Command::UserNames(ids) => self.fetch_user_names(ids),
            }
        }
        self.stop_all_engines().await;
        let (finished, drained) = tokio::sync::oneshot::channel();
        let _ = self.disk.send(Box::pin(async move {
            let _ = finished.send(());
        }));
        let _ = drained.await;
        // An approved update can finish after the listener closes the window.
        if let Some(download) = self.update_download.take() {
            let _ = download.await;
        }
    }

    fn player_command(&self, command: PlayerCommand) {
        if let Some(alternate) = &self.alternate {
            if let Err(error) = alternate.command(command) {
                self.emit(Event::Error(format!("Playback error: {error}")));
            }
            return;
        }
        match &self.engine {
            Some(engine) => {
                if let Err(error) = engine.command(command) {
                    self.emit(Event::Error(format!("Playback error: {error}")));
                }
            }
            None => self.emit(Event::Error(
                "Local playback isn't set up on this computer yet".into(),
            )),
        }
    }

    async fn stop_all_engines(&mut self) {
        self.restart_pending = false;
        self.playback_attempt += 1;
        if self.web_signin_task.is_none()
            && let Some(cancel) = self.cancel_signin.take()
        {
            let _ = cancel.send(true);
        }
        self.event_generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.resume = None;
        self.cancel_engine_retry();
        self.authorize_if_rejected = false;
        self.stop_spotify_only();
        if let Some(alternate) = self.alternate.take() {
            alternate.shutdown().await;
        }
    }

    // ---- Web API sign-in --------------------------------------------------

    /// On startup, resume saved Web API grants and load `/me`. Local
    /// playback waits until the account plan is known: the verification
    /// step ends in `on_account_checked`, which never starts librespot for
    /// an account that is not explicit Premium. Alternate routing is chosen
    /// by the interface after it receives the same `/me` response.
    fn restore_session(&mut self) {
        self.migrate_legacy_token();
        if let Some(token) = crate::auth::StoredToken::load(&self.dirs.shared_web_token_file())
            .filter(|token| token.has_scopes(crate::auth::WEB_SCOPES))
        {
            self.emit(Event::Auth(AuthStatus::Connecting));
            self.on_web_signed_in(ApiSource::Shared, token, false);
        } else if !self.restore_personal_session() {
            self.emit(Event::Auth(AuthStatus::SignedOut));
        }
        self.spotify_web_restore();
    }

    fn restore_personal_session(&mut self) -> bool {
        let shared_session = self.api.state(ApiSource::Shared);
        let Some(token) = self.web_client_id.as_deref().and_then(|client_id| {
            crate::auth::StoredToken::load(&self.dirs.personal_web_token_file())
                .filter(|token| token.client_id == client_id)
                .filter(|token| {
                    shared_session.account().is_some() || token.verified_account.is_some()
                })
        }) else {
            return false;
        };
        if !token.has_scopes(crate::auth::WEB_SCOPES) {
            let message = "Your Spotify permissions changed. Sign in again to update them.".into();
            if self.signed_in {
                self.emit(Event::Error(message));
            } else {
                self.emit(Event::Auth(AuthStatus::Failed(message)));
            }
            return true;
        }
        if !self.signed_in {
            self.emit(Event::Auth(AuthStatus::Connecting));
        }
        self.expected_personal_account = match shared_session {
            SessionState::Ready { account } => Some(account),
            _ => None,
        };
        self.on_web_signed_in(ApiSource::Personal, token, false);
        true
    }

    fn migrate_legacy_token(&self) {
        if let Err(error) = crate::auth::StoredToken::migrate_legacy(
            &self.dirs.legacy_web_token_file(),
            &self.dirs.shared_web_token_file(),
            &self.dirs.personal_web_token_file(),
        ) {
            log::warn!("unable to migrate the previous Spotify sign-in: {error}");
        }
    }

    fn token_path(&self, source: ApiSource) -> std::path::PathBuf {
        match source {
            ApiSource::Shared => self.dirs.shared_web_token_file(),
            ApiSource::Personal => self.dirs.personal_web_token_file(),
        }
    }

    fn on_web_signed_in(
        &mut self,
        source: ApiSource,
        token: crate::auth::StoredToken,
        persist: bool,
    ) {
        let persist =
            persist || (source == ApiSource::Personal && token.verified_account.is_none());
        let tokens = WebTokens::new(
            self.http.clone(),
            token,
            self.token_path(source),
            source,
            self.api.generation_arc(source),
        );
        if persist {
            tokens.defer_persistence();
        }
        let generation = self
            .api
            .begin_verification(source, TokenProvider::Web(Arc::clone(&tokens)));
        let client = self.api.verification_client(source);
        let gateway = Arc::clone(&self.api);
        let commands = self.commands.clone();
        let scope = self.events.scope.clone();
        tokio::spawn(async move {
            let mut wait = Duration::from_secs(2);
            let error = loop {
                if !scope.current() || gateway.generation(source) != generation {
                    return;
                }
                match client.me().await {
                    Ok(user) => {
                        let _ = commands.send(Command::WebVerified {
                            source,
                            generation,
                            token: Box::new(tokens.verified_snapshot(&user.id).await),
                            user: Box::new(user),
                            persist: persist.then_some(tokens),
                        });
                        return;
                    }
                    Err(
                        error @ (ApiError::SignInExpired { .. }
                        | ApiError::QuotaExhausted
                        | ApiError::RateLimited
                        | ApiError::Decode(_)),
                    ) => break error,
                    Err(error) if error.status().is_some_and(|status| status < 500) => break error,
                    Err(error) => {
                        log::warn!("Spotify sign-in verification will retry: {error}");
                        tokio::time::sleep(wait).await;
                        wait = (wait * 2).min(Duration::from_secs(60));
                        if !scope.current() || gateway.generation(source) != generation {
                            return;
                        }
                    }
                }
            };
            let _ = commands.send(Command::WebVerificationFailed {
                source,
                generation,
                error,
            });
        });
    }

    fn on_web_verified(
        &mut self,
        source: ApiSource,
        generation: u64,
        token: crate::auth::StoredToken,
        user: User,
        persist: Option<Arc<WebTokens>>,
    ) {
        if self.api.generation(source) != generation
            || !matches!(self.api.state(source), SessionState::Authorizing)
        {
            return;
        }
        if source == ApiSource::Personal
            && self.web_client_id.as_deref() != Some(token.client_id.as_str())
        {
            self.api.clear(source);
            self.web_sign_in_failed(
                "The Client ID changed during sign-in. Please try again.".into(),
            );
            self.finish_authorization(source);
            return;
        }
        if token
            .verified_account
            .as_deref()
            .is_some_and(|id| id != user.id)
        {
            self.api.clear(source);
            self.web_sign_in_failed(
                "The saved sign-in belongs to a different Spotify account. Please sign in again."
                    .into(),
            );
            self.finish_authorization(source);
            return;
        }
        let expected_account = self
            .expected_personal_account
            .as_ref()
            .filter(|_| source == ApiSource::Personal);
        if expected_account.is_some_and(|account| account.as_str() != user.id) {
            self.api.clear(source);
            self.web_sign_in_failed(
                "Sign in to the same Spotify account you already use in Oxidify.".into(),
            );
            self.finish_authorization(source);
            return;
        }
        if let Err(error) =
            self.api
                .install_if_current(source, generation, AccountId::new(user.id.clone()))
        {
            self.api.clear(source);
            if self.signed_in {
                self.emit(Event::Error(error.to_string()));
            } else {
                self.emit(Event::Auth(AuthStatus::Failed(error.to_string())));
            }
            self.finish_authorization(source);
            return;
        }
        if let Some(tokens) = persist {
            match self.events.scope.publish(|| -> anyhow::Result<bool> {
                if !self.signed_in && expected_account.is_none() {
                    for path in [
                        self.dirs.credentials_dir().join("credentials.json"),
                        self.dirs.shared_web_token_file(),
                        self.dirs.legacy_web_token_file(),
                    ] {
                        if let Err(error) = std::fs::remove_file(path)
                            && error.kind() != std::io::ErrorKind::NotFound
                        {
                            return Err(error.into());
                        }
                    }
                }
                self.api
                    .persist_token(source, generation, &token, &self.token_path(source))
            }) {
                None | Some(Ok(false)) => return,
                Some(Err(error)) => {
                    log::warn!("unable to save the Spotify sign-in: {error}");
                    self.api.clear(source);
                    self.web_sign_in_failed("Oxidify couldn’t save your Spotify sign-in. Check that it can write to your app data folder, then try again.".into());
                    self.finish_authorization(source);
                    return;
                }
                Some(Ok(true)) => tokens.enable_persistence(),
            }
        }
        if !self.signed_in {
            self.signed_in = true;
            self.emit(Event::Auth(AuthStatus::Connected {
                username: user.name().to_string(),
            }));
            let premium = user
                .product
                .as_deref()
                .map(|product| crate::app::is_confirmed_premium_product(Some(product)));
            self.emit(Event::Api(Box::new(ApiResponse::Me(Ok(user)))));
            self.on_account_checked(premium);
        }
        self.finish_authorization(source);
        if source == ApiSource::Shared
            && self.api.state(ApiSource::Personal) == SessionState::Unavailable
        {
            self.restore_personal_session();
        }
    }

    async fn cancel_web_attempt(&mut self) {
        if let Some(cancel) = self.cancel_signin.take() {
            let _ = cancel.send(true);
        }
        if let Some(task) = self.web_signin_task.take() {
            task.abort();
            let _ = task.await;
        }
    }

    fn spotify_web_restore(&mut self) {
        match crate::web_player::load_cookie(&self.dirs.spotify_web_session_file()) {
            Some(cookie) => self.spotify_web_connect(cookie),
            None => self.emit(Event::SpotifyWebSession(WebSession::SignedOut)),
        }
    }

    fn spotify_web_sign_in(&mut self) {
        if self.web_sign_in.is_some() {
            return;
        }
        self.spotify_web_attempt = self.spotify_web_attempt.wrapping_add(1);
        self.web_sign_in_requested = true;
        self.spotify_web_open();
    }

    fn spotify_web_connect(&mut self, cookie: String) {
        self.emit(Event::SpotifyWebSession(WebSession::Connecting));
        let http = match Backend::http_builder(&self.proxy)
            .and_then(|builder| builder.redirect(reqwest::redirect::Policy::none()).build())
        {
            Ok(http) => http,
            Err(_) => {
                self.spotify_web_failed(
                    "Couldn't configure Spotify import networking.".into(),
                    false,
                );
                return;
            }
        };
        let cache_dir = self.dirs.cache.clone();
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        let attempt = self.spotify_web_attempt;
        self.web_sign_in = Some(tokio::spawn(async move {
            let mut candidate = WebSessionCandidate(None);
            let profile = async {
                let session =
                    Arc::new(crate::web_player::Session::connect(http, &cookie, &cache_dir).await?);
                candidate.0 = Some(Arc::clone(&session));
                let profile = session.profile().await?;
                Ok::<_, crate::web_player::Error>(profile)
            }
            .await;
            let command = match profile {
                Ok(profile) => Command::SpotifyWebConnected {
                    attempt,
                    session: candidate,
                    cookie,
                    id: profile.id,
                    name: profile.name,
                },
                Err(error) => Command::SpotifyWebFailed {
                    attempt,
                    expired: matches!(error, crate::web_player::Error::SignedOut),
                    error: error.to_string(),
                },
            };
            let _ = commands.send(command);
            waker.wake();
        }));
    }

    fn spotify_web_open(&mut self) {
        self.emit(Event::SpotifyWebSession(WebSession::WaitingForSignIn));
        let credentials_dir = self.dirs.credentials_dir();
        let profile_dir = std::fs::create_dir_all(&credentials_dir).and_then(|()| {
            tempfile::Builder::new()
                .prefix(".spotify-import-")
                .tempdir_in(&credentials_dir)
        });
        let profile_dir = match profile_dir {
            Ok(dir) => dir.keep(),
            Err(_) => {
                self.spotify_web_failed(
                    "Couldn't create a private Spotify sign-in profile.".into(),
                    false,
                );
                return;
            }
        };
        self.spotify_web_profile = Some(profile_dir.clone());
        let proxy = self.proxy.clone();
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        let attempt = self.spotify_web_attempt;
        self.web_sign_in = Some(tokio::spawn(async move {
            let outcome = crate::web_player::sign_in::sign_in(profile_dir, proxy).await;
            let command = match outcome {
                crate::web_player::sign_in::Outcome::Cookie(cookie) => {
                    Command::SpotifyWebCookie { attempt, cookie }
                }
                crate::web_player::sign_in::Outcome::Cancelled => {
                    Command::SpotifyWebCancelled { attempt }
                }
                crate::web_player::sign_in::Outcome::Failed(error) => Command::SpotifyWebFailed {
                    attempt,
                    error,
                    expired: false,
                },
            };
            let _ = commands.send(command);
            waker.wake();
        }));
    }

    fn spotify_web_cookie(&mut self, cookie: String) {
        self.web_sign_in = None;
        self.spotify_web_profile = None;
        self.spotify_web_connect(cookie);
    }

    fn spotify_web_connected(
        &mut self,
        session: Arc<crate::web_player::Session>,
        cookie: String,
        id: String,
        name: String,
    ) {
        self.web_sign_in = None;
        if self.web_sign_in_requested
            && crate::web_player::save_cookie(&self.dirs.spotify_web_session_file(), &cookie)
                .is_err()
        {
            session.invalidate();
            self.spotify_web_failed(
                "Couldn't save the Spotify import sign-in on this device.".into(),
                false,
            );
            return;
        }
        self.web_sign_in_requested = false;
        self.spotify_web_retire();
        self.web_session = Some(session);
        self.web_account = Some((id.clone(), name.clone()));
        self.emit(Event::SpotifyWebSession(WebSession::SignedIn { id, name }));
    }

    fn spotify_web_failed(&mut self, error: String, expired: bool) {
        self.web_sign_in = None;
        self.spotify_web_forget_profile();
        let replacing = self.web_sign_in_requested;
        self.web_sign_in_requested = false;
        if replacing && self.web_session.is_some() && self.web_account.is_some() {
            self.spotify_web_restore_ui();
            self.emit(Event::Error(error));
        } else if expired && !replacing {
            self.spotify_web_retire();
            self.emit(Event::SpotifyWebSession(WebSession::SignedOut));
        } else {
            self.emit(Event::SpotifyWebSession(WebSession::Failed(error)));
        }
    }

    fn spotify_web_cancel(&mut self) {
        self.spotify_web_attempt = self.spotify_web_attempt.wrapping_add(1);
        if let Some(task) = self.web_sign_in.take() {
            task.abort();
        }
        self.web_sign_in_requested = false;
        self.spotify_web_forget_profile();
        self.spotify_web_restore_ui();
    }

    fn spotify_web_forget(&mut self) {
        self.spotify_web_attempt = self.spotify_web_attempt.wrapping_add(1);
        if let Some(task) = self.web_sign_in.take() {
            task.abort();
        }
        self.web_sign_in_requested = false;
        self.spotify_web_retire();
        let removal = crate::web_player::remove_cookie(&self.dirs.spotify_web_session_file());
        self.spotify_web_forget_profile();
        match removal {
            Ok(()) => self.emit(Event::SpotifyWebSession(WebSession::SignedOut)),
            Err(_) => {
                let error = "Couldn't remove the saved Spotify import sign-in. It may return after restart. Check the credentials folder permissions and delete spotify-web-session manually.".to_owned();
                self.emit(Event::SpotifyWebSession(WebSession::Failed(error.clone())));
                self.emit(Event::Error(error));
            }
        }
    }

    fn spotify_web_retire(&mut self) {
        self.web_event_generation.fetch_add(1, Ordering::SeqCst);
        self.web_account = None;
        if let Some(session) = self.web_session.take() {
            session.invalidate();
        }
    }

    fn spotify_web_restore_ui(&self) {
        let state = match (&self.web_session, &self.web_account) {
            (Some(_), Some((id, name))) => WebSession::SignedIn {
                id: id.clone(),
                name: name.clone(),
            },
            _ => WebSession::SignedOut,
        };
        self.emit(Event::SpotifyWebSession(state));
    }

    fn spotify_web_library(&self) {
        let (Some(session), Some((account_id, _))) =
            (self.web_session.clone(), self.web_account.clone())
        else {
            return;
        };
        let mut events = self.events.clone();
        events.engine = Some((
            Arc::clone(&self.web_event_generation),
            self.web_event_generation.load(Ordering::SeqCst),
        ));
        let waker = self.waker.clone();
        let commands = self.commands.clone();
        let generation = self.web_event_generation.load(Ordering::SeqCst);
        tokio::spawn(async move {
            let result = session.library().await;
            if matches!(result, Err(crate::web_player::Error::SignedOut)) {
                let _ = commands.send(Command::SpotifyWebExpired {
                    generation,
                    session,
                });
                waker.wake();
                return;
            }
            let result = result.map_err(|error| error.to_string());
            let _ = events.send(Event::SpotifyWebLibrary { account_id, result });
            waker.wake();
        });
    }

    fn spotify_web_playlist(&self, id: String, request: u64, by_link: bool) {
        let Some(session) = self.web_session.clone() else {
            self.emit(Event::SpotifyWebPlaylistImport {
                id,
                request,
                result: Err("Sign in to Spotify first.".into()),
            });
            return;
        };
        let max_tracks = crate::local_playlists::MAX_TRACKS;
        let mut events = self.events.clone();
        events.engine = Some((
            Arc::clone(&self.web_event_generation),
            self.web_event_generation.load(Ordering::SeqCst),
        ));
        let waker = self.waker.clone();
        let commands = self.commands.clone();
        let generation = self.web_event_generation.load(Ordering::SeqCst);
        tokio::spawn(async move {
            let result = if by_link {
                session.playlist_by_id(&id, max_tracks).await
            } else {
                session.playlist(&id, max_tracks).await
            };
            if matches!(result, Err(crate::web_player::Error::SignedOut)) {
                let _ = commands.send(Command::SpotifyWebExpired {
                    generation,
                    session,
                });
                waker.wake();
                return;
            }
            let result = result.map_err(|error| error.to_string());
            let _ = events.send(Event::SpotifyWebPlaylistImport {
                id,
                request,
                result,
            });
            waker.wake();
        });
    }

    fn spotify_web_forget_profile(&mut self) {
        if let Some(profile_dir) = self.spotify_web_profile.take() {
            tokio::spawn(async move {
                crate::web_player::sign_in::forget(&profile_dir).await;
            });
        }
    }

    fn finish_authorization(&mut self, source: ApiSource) {
        if source == ApiSource::Personal && self.web_signin_task.take().is_some() {
            self.cancel_signin = None;
        }
    }

    fn sign_in_personal(&mut self, client_id: &str) {
        let grant = match crate::auth::Grant::personal_web_api(client_id) {
            Ok(grant) => grant,
            Err(error) => {
                self.web_sign_in_failed(error.to_string());
                return;
            }
        };
        let listener = match crate::auth::bind_redirect(grant.redirect_port) {
            Ok(listener) => listener,
            Err(error) => {
                self.web_sign_in_failed(error.to_string());
                return;
            }
        };
        let flow = crate::auth::begin(grant.clone());
        let url = flow.url.clone();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.cancel_signin = Some(cancel_tx);
        self.authorization_attempt += 1;
        let attempt = self.authorization_attempt;
        self.api
            .set_state(ApiSource::Personal, SessionState::Authorizing);
        let http = self.http.clone();
        let commands = self.commands.clone();
        self.web_signin_task = Some(tokio::spawn(async move {
            let result = async {
                if let Err(error) = open::that_detached(&flow.url) {
                    log::warn!("unable to open a browser: {error}");
                }
                let code = crate::auth::wait_for_code(listener, &flow.state, cancel_rx).await?;
                let response =
                    crate::auth::exchange_code(&http, &grant, &code, &flow.verifier).await?;
                crate::auth::StoredToken::from_response(&grant.client_id, response, None)
            }
            .await;
            match result {
                Ok(token) => {
                    let _ = commands.send(Command::WebSignedIn {
                        attempt,
                        token: Box::new(token),
                    });
                }
                Err(error) => {
                    let message = error.to_string();
                    let error = (!message.contains("cancelled")).then_some(message);
                    let _ = commands.send(Command::SignInEnded { attempt, error });
                }
            }
        }));
        self.emit(Event::Auth(AuthStatus::WaitingForBrowser { url }));
    }

    fn web_sign_in_failed(&self, message: String) {
        if self.signed_in {
            self.emit(Event::Error(message));
        } else {
            self.emit(Event::Auth(AuthStatus::Failed(message)));
        }
    }

    async fn sign_out(&mut self) {
        self.connecting_credentials = None;
        self.signed_in = false;
        self.premium = None;
        self.stop_all_engines().await;
        self.cancel_web_attempt().await;
        self.expected_personal_account = None;
        self.api.clear_all();
        self.api
            .clear_and_remove(ApiSource::Shared, &self.dirs.shared_web_token_file());
        self.api
            .clear_and_remove(ApiSource::Personal, &self.dirs.personal_web_token_file());
        crate::auth::StoredToken::remove(&self.dirs.legacy_web_token_file());
        let _ = std::fs::remove_file(self.dirs.credentials_dir().join("credentials.json"));
        self.emit(Event::Playback(LocalPlayback::Unavailable));
        self.emit(Event::Auth(AuthStatus::SignedOut));
    }

    // ---- local playback engine -------------------------------------------

    fn engine_notify(&self) -> crate::player::Notify {
        let mut events = self.events.clone();
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        let current = Arc::clone(&self.event_generation);
        let mine = current.load(std::sync::atomic::Ordering::SeqCst);
        events.engine = Some((Arc::clone(&current), mine));
        let last = Arc::new(std::sync::Mutex::new(None));
        Arc::new(move |event| {
            if current.load(std::sync::atomic::Ordering::SeqCst) != mine {
                return;
            }
            match event {
                EngineEvent::State(state) => {
                    if state.connected && state.track.is_some() {
                        *last.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) =
                            Some(state.clone());
                    }
                    let _ = events.send(Event::Local(Box::new(state)));
                    waker.wake();
                }
                EngineEvent::SessionEnded => {
                    let resume = last
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .take()
                        .and_then(|state| resume_spec(&state));
                    let _ = commands.send(Command::SessionDropped {
                        generation: mine,
                        resume,
                    });
                }
            }
        })
    }

    async fn switch_playback(
        &mut self,
        config: EngineConfig,
        mode: PlaybackBackend,
        alternate: AlternateConfig,
    ) {
        self.stop_all_engines().await;
        // A requested settings value is newer than the engine being stopped.
        // Carry its volume first, then install this explicit configuration.
        self.engine_config = config;
        self.playback_mode = mode;
        if self.alternate_config != alternate {
            self.local_match_resolver = None;
        }
        self.alternate_config = alternate;
        match self.playback_mode {
            PlaybackBackend::Alternate => self.start_alternate().await,
            PlaybackBackend::Spotify => {
                if self.signed_in {
                    self.restart_pending = self.engine_busy;
                    self.resume_engine();
                } else {
                    self.emit(Event::Playback(LocalPlayback::Unavailable));
                }
            }
        }
    }

    async fn start_alternate(&mut self) {
        if self.alternate.is_some() {
            return;
        }
        self.stop_spotify_only();
        // Metadata for matches comes from the Spotify Web API catalog.
        // Only the catalog client is handed over; Spotify tokens never
        // reach Piped, yt-dlp, or any other alternate provider.
        let api = self.api.client_for(Operation::Catalog).unwrap_or_else(|_| {
            Arc::new(crate::api::ApiClient::new(
                self.http.clone(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Personal,
            ))
        });
        let config = self.alternate_config.clone();
        let http = self.http.clone();
        let notify = self.engine_notify();
        let dirs = self.dirs.clone();
        let eq = Arc::clone(&self.engine_config.eq);
        let proxy = self.proxy.clone();
        let resolver = self.local_match_resolver.clone();
        let started = tokio::task::spawn_blocking(move || {
            let resolver = Arc::new(alternate::Resolver::from_config_shared(
                &config,
                &dirs,
                http.clone(),
                proxy,
                resolver.as_deref(),
            )?);
            let handle = alternate::spawn(config, api, http, notify, Arc::clone(&resolver), eq)?;
            Ok::<_, String>((handle, resolver))
        })
        .await
        .unwrap_or_else(|error| Err(format!("Alternate playback failed to start: {error}")));
        match started {
            Ok((handle, resolver)) => {
                let source = self.alternate_config.source_summary();
                self.local_match_resolver = Some(resolver);
                self.alternate = Some(Arc::new(handle));
                self.emit(Event::Playback(LocalPlayback::AlternateReady { source }));
            }
            Err(message) => {
                self.emit(Event::Playback(LocalPlayback::Failed(message)));
            }
        }
    }

    fn stop_spotify_only(&mut self) {
        self.event_generation.fetch_add(1, Ordering::SeqCst);
        // Take the handle as well as the engine, so a retired engine cannot
        // overwrite a later setting or an alternate engine's configuration.
        if let Some(heard) = self.heard.take() {
            self.engine_config.initial_volume = heard.level();
        }
        if let Some(engine) = self.engine.take() {
            engine.shutdown();
        }
        if self.engine_busy {
            self.ignore_spotify_engine = true;
        }
    }

    /// Bring the engine up from a credential stored by a previous playback
    /// authorization, if there is one. Silent when there is nothing to resume.
    fn resume_engine(&mut self) {
        if self.playback_mode == PlaybackBackend::Alternate {
            return;
        }
        if self.engine.is_some() || self.engine_busy || self.premium != Some(true) {
            return;
        }
        if let Some(credentials) = self.saved_playback_credentials() {
            self.connect_engine(credentials);
        } else if let Some(status) = spotify_idle_status(self.engine.is_some(), self.engine_busy) {
            self.emit(Event::Playback(status));
        }
    }

    fn saved_playback_credentials(&self) -> Option<Credentials> {
        self.engine_config
            .open_cache()
            .ok()
            .and_then(|cache| cache.credentials())
    }

    fn schedule_engine_retry(&mut self) {
        let delay = ENGINE_RETRY_DELAYS[self.engine_retries.min(ENGINE_RETRY_DELAYS.len() - 1)];
        self.engine_retries += 1;
        self.engine_retry_generation += 1;
        let generation = self.engine_retry_generation;
        log::info!("local playback connection failed; trying again in {delay}s");
        let commands = self.commands.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let _ = commands.send(Command::RetryEngine { generation });
        });
    }

    fn cancel_engine_retry(&mut self) {
        self.engine_retries = 0;
        self.engine_retry_generation += 1;
    }

    fn retry_engine(&mut self, generation: u64) {
        if generation != self.engine_retry_generation
            || !self.signed_in
            || self.playback_mode != PlaybackBackend::Spotify
            || self.engine.is_some()
            || self.engine_busy
            || self.cancel_signin.is_some()
        {
            return;
        }
        self.engine_retry_quiet = true;
        self.resume_engine();
        if !self.engine_busy {
            self.engine_retry_quiet = false;
        }
    }

    /// Reconnect the engine after its session dropped or audio settings changed.
    fn reconnect_engine(&mut self) {
        if self.playback_mode == PlaybackBackend::Alternate {
            return;
        }
        if !self.signed_in {
            return;
        }
        self.stop_spotify_only();
        let now = Instant::now();
        self.reconnects
            .retain(|attempt| now.duration_since(*attempt) < Duration::from_secs(600));
        self.restart_pending = false;
        if self.reconnects.len() >= 6 {
            self.emit(Event::Playback(LocalPlayback::Failed(
                "Local playback keeps dropping. Press Try again in Settings.".into(),
            )));
            return;
        }
        self.reconnects.push(now);
        self.restart_pending = self.engine_busy;
        log::info!(
            "local playback session ended; reconnecting ({} of 6 in ten minutes)",
            self.reconnects.len()
        );
        self.resume_engine();
    }

    fn authorize_playback(&mut self) {
        if self.cancel_signin.is_some() {
            return;
        }
        if self.engine_busy {
            if std::mem::take(&mut self.engine_retry_quiet) {
                self.authorize_if_rejected = true;
                self.emit(Event::Playback(LocalPlayback::Connecting));
            }
            return;
        }
        if self.premium == Some(false) {
            self.emit(Event::Playback(LocalPlayback::Failed(
                PREMIUM_NEEDED.into(),
            )));
            return;
        }
        if self.signed_in
            && self.engine.is_none()
            && let Some(credentials) = self.saved_playback_credentials()
        {
            self.cancel_engine_retry();
            self.authorize_if_rejected = true;
            self.connect_engine(credentials);
            return;
        }
        self.authorize_playback_in_browser();
    }

    /// Start (or re-enter) the playback authorization in the browser. This is
    /// a distinct grant from the Web API sign-in: it uses Spotify's streaming
    /// client identity, the one librespot can play with.
    fn authorize_playback_in_browser(&mut self) {
        if self.engine_busy || self.cancel_signin.is_some() {
            return;
        }
        let grant = crate::auth::Grant::playback();
        let listener = match crate::auth::bind_redirect(grant.redirect_port) {
            Ok(listener) => listener,
            Err(error) => {
                self.emit(Event::Playback(LocalPlayback::Failed(error.to_string())));
                return;
            }
        };
        self.cancel_engine_retry();
        let flow = crate::auth::begin(grant.clone());
        let (cancel_tx, cancel_rx) = watch::channel(false);
        self.cancel_signin = Some(cancel_tx);
        self.playback_attempt += 1;
        let attempt = self.playback_attempt;
        self.emit(Event::Playback(LocalPlayback::Authorizing));
        let http = self.http.clone();
        let commands = self.commands.clone();
        tokio::spawn(async move {
            let result = async {
                if let Err(error) = open::that_detached(&flow.url) {
                    log::warn!("unable to open a browser: {error}");
                }
                let code = crate::auth::wait_for_code(listener, &flow.state, cancel_rx).await?;
                crate::auth::exchange_code(&http, &grant, &code, &flow.verifier).await
            }
            .await;
            match result {
                Ok(token) => {
                    let _ = commands.send(Command::PlaybackAuthorized {
                        attempt,
                        access_token: token.access_token,
                    });
                }
                Err(error) => {
                    let _ = commands.send(Command::PlaybackAuthEnded {
                        attempt,
                        error: error.to_string(),
                    });
                }
            }
        });
    }

    /// Spawn an engine connection so a slow or hung librespot handshake can
    /// never block the command loop (this was the cause of the app freezing
    /// on "Connecting to Spotify"). `Engine::connect` stores the reusable
    /// credential itself, so authorizing once is enough.
    fn connect_engine(&mut self, credentials: Credentials) {
        if self.engine_busy {
            return;
        }
        if !self.signed_in || self.premium != Some(true) {
            self.emit(Event::Playback(LocalPlayback::Failed(
                PREMIUM_NEEDED.into(),
            )));
            return;
        }
        // Reauthorizing can replace an engine that is still running, too.
        // Retire it before cloning the configuration for its replacement.
        self.stop_spotify_only();
        self.engine_busy = true;
        self.ignore_spotify_engine = false;
        self.restart_pending = false;
        let generation = self.event_generation.load(Ordering::SeqCst);
        self.connecting_generation = generation;
        self.connecting_credentials = Some(credentials.clone());
        if !self.engine_retry_quiet {
            self.emit(Event::Playback(LocalPlayback::Connecting));
        }
        let mut config = self.engine_config.clone();
        let notify = self.engine_notify();
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            let stage = match PlaybackCredentialStage::new(&config.credentials_dir) {
                Ok(stage) => stage,
                Err(error) => {
                    let _ = commands.send(Command::EngineConnected {
                        generation,
                        engine: Box::new(None),
                        credentials: None,
                        error: Some(error.to_string()),
                    });
                    return;
                }
            };
            config.credentials_dir = stage.0.clone();
            let cache = match config.open_cache() {
                Ok(cache) => cache,
                Err(error) => {
                    let _ = commands.send(Command::EngineConnected {
                        generation,
                        engine: Box::new(None),
                        credentials: None,
                        error: Some(error.to_string()),
                    });
                    return;
                }
            };
            let saved = cache.clone();
            let attempt = tokio::time::timeout(
                ENGINE_CONNECT_TIMEOUT,
                Engine::connect(&config, credentials, cache, notify),
            )
            .await;
            let outcome = match attempt {
                Ok(Ok(engine)) => Command::EngineConnected {
                    generation,
                    engine: Box::new(Some(engine)),
                    credentials: saved.credentials(),
                    error: None,
                },
                Ok(Err(error)) => {
                    log::error!("engine connect failed: {error:#}");
                    Command::EngineConnected {
                        generation,
                        engine: Box::new(None),
                        credentials: None,
                        error: Some(friendly_connect_error(&error)),
                    }
                }
                Err(_) => Command::EngineConnected {
                    generation,
                    engine: Box::new(None),
                    credentials: None,
                    error: Some("Connecting to Spotify timed out".into()),
                },
            };
            let _ = commands.send(outcome);
            waker.wake();
        });
    }

    fn on_engine_connected(
        &mut self,
        generation: u64,
        engine: Option<Engine>,
        credentials: Option<Credentials>,
        error: Option<String>,
    ) {
        if generation != self.connecting_generation {
            if let Some(engine) = engine {
                engine.shutdown();
            }
            return;
        }
        self.engine_busy = false;
        let original = self.connecting_credentials.take();
        if self.signed_in
            && let Some(credentials) = &credentials
        {
            self.save_playback_credentials(credentials);
        }
        let quiet = std::mem::take(&mut self.engine_retry_quiet);
        let authorize_if_rejected = std::mem::take(&mut self.authorize_if_rejected);
        if self.ignore_spotify_engine
            || generation != self.event_generation.load(Ordering::SeqCst)
            || !self.signed_in
            || self.playback_mode != PlaybackBackend::Spotify
        {
            self.ignore_spotify_engine = false;
            if let Some(engine) = engine {
                engine.shutdown();
            }
            if self.signed_in
                && self.playback_mode == PlaybackBackend::Spotify
                && self.premium == Some(true)
                && std::mem::take(&mut self.restart_pending)
            {
                if let Some(credentials) = credentials.or(original) {
                    self.connect_engine(credentials);
                } else {
                    self.resume_engine();
                }
            }
            return;
        }
        match engine {
            Some(engine) => {
                let device_id = engine.device_id().to_string();
                self.heard = Some(engine.heard());
                let engine = Arc::new(engine);
                if let Some((resume, dropped_at)) = self.resume.take()
                    && dropped_at.elapsed() < RESUME_WINDOW
                {
                    self.apply_resume(&engine, resume);
                }
                self.engine = Some(engine);
                self.reconnects.clear();
                self.cancel_engine_retry();
                self.emit(Event::Playback(LocalPlayback::Ready { device_id }));
            }
            None => {
                let message = error.unwrap_or_else(|| "Local playback is unavailable".into());
                let rejected = message == REJECTED_GRANT;
                if authorize_if_rejected && rejected {
                    self.authorize_playback_in_browser();
                    return;
                }
                let entitlement = connect_error_is_entitlement(&message);
                let retrying =
                    !entitlement && !rejected && self.saved_playback_credentials().is_some();
                if entitlement {
                    self.reconnects.clear();
                } else if retrying {
                    self.schedule_engine_retry();
                }
                if !quiet || !retrying {
                    self.emit(Event::Playback(LocalPlayback::Failed(message)));
                }
            }
        }
    }

    fn save_playback_credentials(&self, credentials: &Credentials) {
        let path = self.dirs.credentials_dir().join("credentials.json");
        let temporary = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
        let result = (|| -> anyhow::Result<()> {
            let bytes = serde_json::to_vec(credentials)?;
            crate::auth::write_private(&temporary, &bytes)?;
            if let Some(result) = self
                .events
                .scope
                .publish(|| std::fs::rename(&temporary, &path))
            {
                result?;
            }
            Ok(())
        })();
        let _ = std::fs::remove_file(temporary);
        if let Err(error) = result {
            log::warn!("unable to save the playback sign-in: {error}");
        }
    }

    fn apply_resume(&self, engine: &Engine, resume: LoadSpec) {
        log::info!(
            "picking {} up again at {} ms on the new session",
            resume.uris.first().map(String::as_str).unwrap_or(""),
            resume.position_ms
        );
        if let Err(error) = engine.command(PlayerCommand::Load(resume.clone())) {
            log::warn!("unable to pick playback up again: {error}");
            return;
        }
        if let Some(shuffle) = resume.shuffle {
            let _ = engine.command(PlayerCommand::Shuffle(shuffle));
        }
    }

    /// Record the account plan, but let `App` choose and restart the effective
    /// engine after it receives the same `/me` response. Only an explicit
    /// Premium result may ever reach librespot; missing and unknown products
    /// are routed to Alternate by the interface.
    fn on_account_checked(&mut self, premium: Option<bool>) {
        self.premium = premium;
        if premium != Some(true) {
            self.restart_pending = false;
            self.playback_attempt += 1;
            if self.web_signin_task.is_none()
                && let Some(cancel) = self.cancel_signin.take()
            {
                let _ = cancel.send(true);
            }
            self.stop_spotify_only();
        } else if self.restart_pending
            && !self.engine_busy
            && self.playback_mode == PlaybackBackend::Spotify
        {
            self.restart_pending = false;
            self.resume_engine();
        }
    }

    // ---- receivers on the local network -----------------------------------

    /// Browses for receivers Spotify's device list does not know about. The
    /// browse blocks, so it runs off the runtime's worker threads.
    fn discover_receivers(&self) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::task::spawn_blocking(move || {
            match crate::zeroconf::discover(std::time::Duration::from_secs(3)) {
                Ok(receivers) => {
                    let _ = events.send(Event::Receivers(receivers));
                    waker.wake();
                }
                Err(error) => log::debug!("no receivers found on the network: {error}"),
            }
        });
    }

    /// Hands the stored playback credential to a receiver, which makes it log
    /// in and appear in the ordinary device list.
    fn activate_receiver(&self, receiver: crate::zeroconf::Receiver) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let credentials_dir = self.dirs.credentials_dir();
        tokio::task::spawn_blocking(move || {
            let name = receiver.name.clone();
            let result = (|| -> Result<(), String> {
                let credentials = crate::zeroconf::Credentials::load(&credentials_dir)
                    .map_err(|_| {
                        "Enable playback on this computer first, so there is an account to hand over"
                            .to_string()
                    })?;
                let http = reqwest::blocking::Client::builder()
                    .timeout(std::time::Duration::from_secs(8))
                    .no_proxy()
                    .build()
                    .map_err(|error| error.to_string())?;
                let info = crate::zeroconf::get_info(&http, &receiver)
                    .map_err(|error| error.to_string())?;
                crate::zeroconf::add_user(&http, &receiver, &info, &credentials, "Oxidify")
                    .map_err(|error| error.to_string())
            })();
            let _ = events.send(Event::ReceiverActivated { name, result });
            waker.wake();
        });
    }

    fn check_for_updates(&self, manual: bool) {
        let http = self.http.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            let target = tokio::task::spawn_blocking(InstallTarget::detect)
                .await
                .ok()
                .flatten();
            let result = updates::newer_release(&http, target)
                .await
                .map_err(|error| format!("{error:#}"));
            let _ = events.send(Event::UpdateChecked { manual, result });
            waker.wake();
        });
    }

    fn download_update(&mut self, release: Release, finished: oneshot::Sender<UpdateDownload>) {
        let http = self.http.clone();
        let waker = self.waker.clone();
        self.update_download = Some(tokio::spawn(async move {
            let result = async {
                let target = tokio::task::spawn_blocking(InstallTarget::detect)
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("This installation needs a manual update"))?;
                updates::download(&http, &release, target).await
            }
            .await
            .map_err(|error| format!("{error:#}"));
            let _ = finished.send(result);
            waker.wake();
        }));
    }

    fn fetch_lyrics(&self, request: LyricsRequest) {
        let http = self.http.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        let cache_dir = self.dirs.lyrics_cache_dir();
        let engine = self.engine.clone();
        tokio::spawn(async move {
            // Spotify's own words go first: they follow the recording
            // exactly. Everything else, a signed-out session included,
            // falls back to LRCLIB.
            let result = match spotify_lyrics(engine, &request.uri, &cache_dir).await {
                Some(found) => Ok(Some(found)),
                None => crate::lyrics::fetch(&http, &cache_dir, &request.query)
                    .await
                    .map_err(|error| format!("{error:#}")),
            };
            let _ = events.send(Event::Lyrics {
                id: request.id,
                uri: request.uri,
                result,
            });
            waker.wake();
        });
    }

    /// Hand the interface a playlist's cached items, if any are on disk.
    /// Whether they are still true is the interface's call: it compares
    /// the snapshot against the live playlist before adopting them.
    fn load_playlist_cache(&self, account: Option<AccountId>, id: String, generation: u64) {
        let Some(account) = account else {
            return;
        };
        let events = self.events.clone();
        let waker = self.waker.clone();
        let dir = self.dirs.account_playlist_cache_dir(account.as_str());
        let account_id = account.as_str().to_string();
        tokio::spawn(async move {
            let Some(cached) = playlist_cache::load(&dir, &account_id, &id).await else {
                return;
            };
            let _ = events.send(Event::PlaylistCache {
                generation,
                account_id,
                id,
                snapshot: cached.snapshot,
                items: cached.items,
            });
            waker.wake();
        });
    }

    fn store_playlist_cache(
        &self,
        account: Option<AccountId>,
        id: String,
        snapshot: String,
        items: Vec<PlaylistItem>,
    ) {
        let Some(account) = account else {
            return;
        };
        let dir = self.dirs.account_playlist_cache_dir(account.as_str());
        let account_id = account.as_str().to_string();
        let scope = self.events.scope.clone();
        let _ = self.disk.send(Box::pin(async move {
            if !scope.current() {
                return;
            }
            let staging = dir.join(format!(".pending-{}", rand::random::<u64>()));
            playlist_cache::store(&staging, &account_id, &id, snapshot, items).await;
            publish_file(
                playlist_cache::file_path(&staging, &id),
                playlist_cache::file_path(&dir, &id),
                scope,
            )
            .await;
            let _ = tokio::fs::remove_dir_all(staging).await;
        }));
    }

    fn clear_library_cache(&self) {
        let events = self.events.clone();
        let waker = self.waker.clone();
        let roots = [
            self.dirs.playlist_cache_dir(),
            self.dirs.library_cache_dir(),
        ];
        let _ = self.disk.send(Box::pin(async move {
            if !events.current() {
                return;
            }
            let mut result = Ok(0u64);
            for root in &roots {
                result = match (result, playlist_cache::clear_dir(root).await) {
                    (Ok(total), Ok(bytes)) => Ok(total.saturating_add(bytes)),
                    (Err(error), _) | (_, Err(error)) => Err(error),
                };
            }
            let _ = events.send(Event::LibraryCacheCleared(
                result.map_err(|error| error.to_string()),
            ));
            waker.wake();
        }));
    }

    fn clear_art_cache(&self) {
        let art = self.art.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::task::spawn_blocking(move || {
            let result = art.clear_disk_cache().map_err(|error| error.to_string());
            let _ = events.send(Event::ArtCacheCleared(result));
            waker.wake();
        });
    }

    /// The playlist list as last seen, so Your Library is there before
    /// Spotify answers; the live list replaces it when it lands.
    fn load_library_cache(&self, account: Option<AccountId>) {
        let Some(account) = account else {
            return;
        };
        let path = self
            .dirs
            .account_library_cache_dir(account.as_str())
            .join("playlists.json");
        let account_id = account.as_str().to_string();
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            let Some(playlists) = read_json::<Vec<Playlist>>(&path).await else {
                return;
            };
            let _ = events.send(Event::LibraryCache {
                account_id,
                playlists,
            });
            waker.wake();
        });
    }

    /// Liked Songs as last seen; the live first page says whether they
    /// are still current.
    fn load_liked_cache(&self, account: Option<AccountId>) {
        let Some(account) = account else {
            return;
        };
        let path = self
            .dirs
            .account_library_cache_dir(account.as_str())
            .join("liked.json");
        let account_id = account.as_str().to_string();
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            let Some(items) = read_json::<Vec<SavedTrack>>(&path).await else {
                return;
            };
            let _ = events.send(Event::LikedCache { account_id, items });
            waker.wake();
        });
    }

    fn load_history(&self, account: Option<AccountId>, epoch: u64, request_id: u64, revision: u64) {
        let Some(account) = account else {
            return;
        };
        let path = self.dirs.history_file(account.as_str());
        let account_id = account.as_str().to_string();
        let mut events = self.events.clone();
        events.scope.mine = epoch;
        let waker = self.waker.clone();
        let _ = self.disk.send(Box::pin(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if !events.current() {
                    return;
                }
                let records = crate::history::read(&path);
                let _ = events.send(Event::History {
                    account_id,
                    request_id,
                    revision,
                    records,
                });
                waker.wake();
            })
            .await;
        }));
    }

    fn record_play(
        &self,
        account: Option<AccountId>,
        epoch: u64,
        record: crate::history::PlayRecord,
        _revision: u64,
    ) {
        let Some(account) = account else {
            return;
        };
        let path = self.dirs.history_file(account.as_str());
        let mut events = self.events.clone();
        events.scope.mine = epoch;
        let waker = self.waker.clone();
        let _ = self.disk.send(Box::pin(async move {
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(error) = crate::history::append(&path, &record) {
                    let _ = events.send(Event::Error(format!("Couldn't note a play: {error}")));
                    waker.wake();
                }
            })
            .await;
        }));
    }

    fn clear_history(&self, account: Option<AccountId>, epoch: u64, revision: u64) {
        let Some(account) = account else {
            return;
        };
        let path = self.dirs.history_file(account.as_str());
        let account_id = account.as_str().to_owned();
        let mut events = self.events.clone();
        events.scope.mine = epoch;
        let waker = self.waker.clone();
        let _ = self.disk.send(Box::pin(async move {
            let _ = tokio::task::spawn_blocking(move || {
                let result = match std::fs::remove_file(path) {
                    Ok(()) => Ok(()),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(error) => Err(error.to_string()),
                };
                let _ = events.send(Event::HistoryCleared {
                    account_id,
                    revision,
                    result,
                });
                waker.wake();
            })
            .await;
        }));
    }

    fn change_youtube_cookies(&self, source: Option<std::path::PathBuf>) {
        let target = self.dirs.youtube_cookies_file();
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::task::spawn_blocking(move || {
            let result = match source {
                Some(source) => alternate::import_youtube_cookies(&source, &target).map(Some),
                None => alternate::remove_youtube_cookies(&target).map(|()| None),
            };
            let _ = events.send(Event::YoutubeCookies(result));
            waker.wake();
        });
    }

    fn store_library_cache<T: serde::Serialize>(
        &self,
        account: Option<AccountId>,
        name: &str,
        value: &T,
    ) {
        let Some(account) = account else {
            return;
        };
        let path = self
            .dirs
            .account_library_cache_dir(account.as_str())
            .join(name);
        let Ok(text) = serde_json::to_string(value) else {
            return;
        };
        let scope = self.events.scope.clone();
        let _ = self
            .disk
            .send(Box::pin(write_atomically(path, text, scope)));
    }

    /// Ask Spotify who is behind each user id. Only the streaming session
    /// can ask; without one the interface shows the bare ids.
    fn fetch_user_names(&self, ids: Vec<String>) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            for id in ids {
                let name = engine.user_display_name(&id).await;
                let _ = events.send(Event::UserName { id, name });
                waker.wake();
            }
        });
    }

    // ---- api ----------------------------------------------------------------

    /// Stops the search halves still in flight.
    fn cancel_search(&mut self) {
        for task in self.search_tasks.drain(..) {
            task.abort();
        }
    }

    fn search(&mut self, query: String, serial: u64) {
        self.cancel_search();
        if query.trim().is_empty() {
            return;
        }
        if self.api.personal_ready() && !self.api.shared_ready() {
            let combined = self.dispatch(ApiRequest::Search { query, serial });
            self.search_tasks.push(combined);
        } else {
            self.search_split(query, serial);
        }
    }

    /// A search goes out as two requests at once: the catalogue, which a
    /// personal app answers quickly, and the playlists, which only the
    /// shared app may look for. Each half shows as it lands, and a newer
    /// search aborts both halves of the older one.
    fn search_split(&mut self, query: String, serial: u64) {
        let catalogue = self.dispatch(ApiRequest::SearchCatalogue {
            query: query.clone(),
            serial,
        });
        let playlists = self.dispatch(ApiRequest::SearchPlaylists { query, serial });
        self.search_tasks.push(catalogue);
        self.search_tasks.push(playlists);
    }

    fn dispatch(&self, request: ApiRequest) -> tokio::task::AbortHandle {
        let api = Arc::clone(&self.api);
        let operation = operation_for(&api, &request);
        let source = api.source_for(operation);
        let selected = api.client_for(operation);
        let identity = Some(
            selected
                .as_ref()
                .ok()
                .and_then(|client| client.identity())
                .unwrap_or_else(|| (source, api.generation(source))),
        );
        let background_api = Arc::clone(&self.background_api);
        let background = request.background();
        let mut events = self.events.clone();
        events.grant = identity.map(|(source, generation)| (Arc::clone(&api), source, generation));
        let waker = self.waker.clone();
        let commands = self.commands.clone();
        let disk = self.disk.clone();
        let cache_dir = self.dirs.cache.clone();
        let cache_account = match &request {
            ApiRequest::TopTracks {
                offset: 0,
                full: true,
                ..
            } => api.account(),
            _ => None,
        };
        let cache_writes = Arc::clone(&self.top_tracks_writes);
        let cache_epoch = cache_account.as_ref().map(|_| cache_writes.begin());
        let importing = matches!(&request, ApiRequest::ImportSpotifyPlaylist { .. });
        tokio::spawn(async move {
            let current = || {
                if importing {
                    events.scope.current()
                } else {
                    events.current()
                }
            };
            if !current() {
                return;
            }
            if let (
                Some(account),
                ApiRequest::TopTracks {
                    generation,
                    read_cache: true,
                    ..
                },
            ) = (&cache_account, &request)
                && let Some(page) = top_tracks_cache::load(&cache_dir, account.as_str()).await
                && events.current()
            {
                let _ = events.send(Event::TopSongsCache {
                    account_id: account.as_str().to_owned(),
                    generation: *generation,
                    tracks: page.items,
                });
                waker.wake();
            }
            let _background_permit = if background {
                background_api.acquire_owned().await.ok()
            } else {
                None
            };
            if !current() {
                return;
            }
            let combined_search = matches!(request, ApiRequest::Search { .. });
            let (mut response, expired) = handle(selected, request).await;
            if !current() {
                return;
            }
            if let (
                Some(account),
                Some(epoch),
                ApiResponse::TopTracks {
                    result: Ok(page), ..
                },
            ) = (&cache_account, cache_epoch, &response)
            {
                let root = cache_dir;
                let account = account.as_str().to_owned();
                let page = page.clone();
                let scope = events.scope.clone();
                let _ = disk.send(Box::pin(async move {
                    if !scope.current() {
                        return;
                    }
                    let staging = root.join(format!(".top-tracks-{}", rand::random::<u64>()));
                    cache_writes.store(epoch, &staging, &account, page).await;
                    publish_file(
                        staging.join("top-tracks.json"),
                        root.join("top-tracks.json"),
                        scope,
                    )
                    .await;
                    let _ = tokio::fs::remove_dir_all(staging).await;
                }));
            }
            if let Some((api_source, generation)) = expired {
                let _ = commands.send(Command::WebVerificationFailed {
                    source: api_source,
                    generation,
                    error: ApiError::SignInExpired {
                        api_source,
                        generation,
                    },
                });
                if !importing {
                    return;
                }
            }
            let playlists = if combined_search
                && let ApiResponse::SearchCatalogue {
                    query,
                    serial,
                    result,
                } = &mut response
            {
                Some(ApiResponse::SearchPlaylists {
                    query: query.clone(),
                    serial: *serial,
                    result: result
                        .as_mut()
                        .map(|results| SearchResults {
                            playlists: results.playlists.take(),
                            ..SearchResults::default()
                        })
                        .map_err(|error| error.clone()),
                })
            } else {
                None
            };
            let _ = commands.send(Command::ApiCompleted {
                identity,
                response: Box::new(response),
            });
            if let Some(playlists) = playlists {
                let _ = commands.send(Command::ApiCompleted {
                    identity,
                    response: Box::new(playlists),
                });
            }
        })
        .abort_handle()
    }

    fn accent(&self, url: String) {
        let art = self.art.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            let color = match art.fetch(&url).await {
                Ok(bytes) => tokio::task::spawn_blocking(move || accent_color(&bytes))
                    .await
                    .ok()
                    .flatten(),
                Err(_) => None,
            };
            let _ = events.send(Event::Accent { url, color });
            waker.wake();
        });
    }

    fn find_local_playlist_matches(
        &mut self,
        playlist: u64,
        tracks: Vec<(usize, LocalPlaylistTrack)>,
        catalog: Option<Arc<crate::api::ApiClient>>,
        library_matching: bool,
    ) {
        if self.local_match_resolver.is_none() {
            match alternate::Resolver::from_config(
                &self.alternate_config,
                &self.dirs,
                self.http.clone(),
                self.proxy.clone(),
            ) {
                Ok(resolver) => self.local_match_resolver = Some(Arc::new(resolver)),
                Err(error) => self.emit(Event::Error(format!(
                    "Couldn’t start YouTube search: {error}"
                ))),
            }
        }
        let mut finished_events = self.events.clone();
        if let Some((source, generation)) = catalog.as_ref().and_then(|client| client.identity()) {
            finished_events.grant = Some((Arc::clone(&self.api), source, generation));
        }
        let lookup = local_track_lookup::LocalTrackLookup::new(
            self.http.clone(),
            catalog,
            Arc::clone(&self.spotify_embed_cooldown),
            self.commands.clone(),
            &tracks,
            library_matching,
        );
        let resolver = self.local_match_resolver.clone();
        let events = self.events.clone();
        let waker = self.waker.clone();
        tokio::spawn(async move {
            let lookup = Arc::new(lookup);
            if library_matching {
                let groups = local_track_lookup::LocalTrackLookup::group_metadata(&tracks);
                let matcher = Arc::clone(&lookup).run(
                    playlist,
                    tracks,
                    resolver,
                    events.clone(),
                    finished_events.clone(),
                    waker.clone(),
                );
                tokio::join!(
                    lookup.publish_metadata(playlist, groups, &events, &finished_events, &waker),
                    matcher,
                );
            } else {
                lookup
                    .run(playlist, tracks, resolver, events, finished_events, waker)
                    .await;
            }
        });
    }
}

fn web_sign_in_error(source: ApiSource, error: &ApiError) -> String {
    match error {
        ApiError::QuotaExhausted => "This Spotify app has reached its request limit. Try again after Spotify resets it.".into(),
        ApiError::RateLimited => "Spotify is getting too many requests right now. Wait a minute and try again.".into(),
        ApiError::Status { status: 403, message } if source == ApiSource::Personal => personal_profile_denied(message).into(),
        _ if source == ApiSource::Shared => "Spotify refused your saved sign-in. Reconnect with a developer app, or import playlists without signing in.".into(),
        _ => format!("Spotify sign-in failed. {error}"),
    }
}

fn personal_profile_denied(message: &str) -> &'static str {
    let message = message.to_ascii_lowercase();
    if message.contains("user is not registered")
        || message.contains("user may not be registered")
        || message.contains("user not registered")
    {
        "Spotify says this account needs access. Open Spotify Dashboard → your app’s Settings → User Management. Add the email shown on your Spotify Account page, or ask the app owner to add it. Then sign in with that same account in your browser."
    } else if message.contains("active premium subscription required for the owner") {
        "Spotify says the app owner needs active Premium. Check their plan, or use Paste track list or Use a Spotify data export without signing in."
    } else if message.contains("insufficient scope")
        || message.contains("insufficient client scope")
        || message.contains("insufficient_scope")
    {
        "Spotify says this sign-in is missing a permission. Sign in again and approve access when Spotify asks."
    } else {
        "Spotify refused to share your profile (403). Check that Web API is selected, the app owner has active Premium, and the account in your browser matches the one in Spotify Dashboard → your app’s Settings → User Management. You can also use Paste track list or Use a Spotify data export without signing in."
    }
}

/// Connect failures that mean this account cannot use librespot / Connect.
pub fn connect_error_is_entitlement(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("premium")
        || (lower.contains("free")
            && (lower.contains("account") || lower.contains("support") || lower.contains('"')))
        || (lower.contains("open") && lower.contains("support"))
}

fn friendly_connect_error(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    let lower = text.to_lowercase();
    if lower.contains("badcredentials") || lower.contains("bad credentials") {
        REJECTED_GRANT.to_string()
    } else if connect_error_is_entitlement(&text) {
        PREMIUM_NEEDED.to_string()
    } else if lower.contains("dns") || lower.contains("connect") || lower.contains("resolve") {
        format!("Couldn't reach Spotify: {text}")
    } else {
        text
    }
}

fn operation_for(api: &ApiGateway, request: &ApiRequest) -> Operation {
    match request {
        ApiRequest::Me => Operation::CanonicalAccount,
        ApiRequest::Devices
        | ApiRequest::PlaybackState { .. }
        | ApiRequest::Queue
        | ApiRequest::Remote { .. }
        | ApiRequest::Transfer { .. }
        | ApiRequest::ShufflePlay { .. }
        | ApiRequest::AddToQueue { .. }
        | ApiRequest::AddManyToQueue { .. } => Operation::Playback,
        ApiRequest::RecentlyPlayed { .. }
        | ApiRequest::TopTracks { .. }
        | ApiRequest::TopArtists { .. }
        | ApiRequest::SavedTracks { .. }
        | ApiRequest::SavedAlbums { .. }
        | ApiRequest::FollowedArtists { .. }
        | ApiRequest::SavedShows { .. }
        | ApiRequest::SavedEpisodes { .. }
        | ApiRequest::SetSaved { .. } => Operation::UserData,
        // Development Mode cannot answer membership for playlists it omits.
        ApiRequest::Contains { uris, .. } => {
            if uris.iter().any(|uri| uri.starts_with("spotify:playlist:")) {
                Operation::UnsupportedDevelopmentMode
            } else {
                Operation::UserData
            }
        }
        ApiRequest::MyPlaylists { .. } => Operation::PlaylistLibrary,
        ApiRequest::CreatePlaylist { .. } => Operation::PlaylistCreation,
        ApiRequest::Discover { .. }
        | ApiRequest::Search { .. }
        | ApiRequest::SearchPlaylists { .. } => Operation::PlaylistSearch,
        ApiRequest::SearchCatalogue { .. } => Operation::Catalog,
        ApiRequest::Playlist { id, .. } => Operation::PlaylistMetadata(api.playlist_access(id)),
        ApiRequest::PlaylistItems { id, .. }
        | ApiRequest::PlaylistSample { id, .. }
        | ApiRequest::ImportSpotifyPlaylist { id, .. } => {
            Operation::PlaylistItems(api.playlist_access(id))
        }
        ApiRequest::UpdatePlaylist { id, .. } | ApiRequest::FollowPlaylist { id, .. } => {
            Operation::PlaylistMutation(api.playlist_access(id))
        }
        ApiRequest::AddToPlaylist { playlist_id, .. }
        | ApiRequest::RemoveFromPlaylist { playlist_id, .. }
        | ApiRequest::ReorderPlaylist { playlist_id, .. } => {
            Operation::PlaylistMutation(api.playlist_access(playlist_id))
        }
        ApiRequest::Recommendations { .. } | ApiRequest::RelatedArtists { .. } => {
            Operation::UnsupportedDevelopmentMode
        }
        ApiRequest::ArtistTopTracks { .. } => Operation::ArtistTopTracks,
        ApiRequest::Artist { .. }
        | ApiRequest::ArtistAlbums { .. }
        | ApiRequest::Album { .. }
        | ApiRequest::AlbumTracks { .. }
        | ApiRequest::QueueAlbumTracks { .. }
        | ApiRequest::Show { .. }
        | ApiRequest::ShowEpisodes { .. }
        | ApiRequest::Track { .. } => Operation::Catalog,
    }
}

fn observe_playlists(api: &ApiGateway, response: &ApiResponse) {
    match response {
        ApiResponse::Discover {
            result: Ok(playlists),
            ..
        } => api.observe_playlists(playlists),
        ApiResponse::MyPlaylists {
            result: Ok(page), ..
        } => api.observe_playlists(&page.items),
        ApiResponse::Playlist {
            result: Ok(playlist),
            ..
        }
        | ApiResponse::PlaylistCreated(Ok(playlist)) => api.observe_playlist(playlist),
        ApiResponse::SearchPlaylists {
            result: Ok(results),
            ..
        } => {
            if let Some(playlists) = &results.playlists {
                api.observe_playlists(&playlists.items);
            }
        }
        ApiResponse::PlaylistUpdated {
            id,
            result: Err(error),
        }
        | ApiResponse::PlaylistItemsChanged {
            id,
            result: Err(error),
            ..
        }
        | ApiResponse::PlaylistItems {
            id,
            result: Err(error),
            ..
        }
        | ApiResponse::SpotifyPlaylistImport {
            id,
            result: Err(error),
            ..
        }
        | ApiResponse::PlaylistSample {
            id,
            result: Err(error),
            ..
        }
        | ApiResponse::PlaylistFollowChanged {
            id,
            result: Err(error),
            ..
        } if error.status() == Some(403) => {
            api.invalidate_playlist_access(&PlaylistId::new(id.clone()));
        }
        _ => {}
    }
}

async fn handle(
    selected: ApiResult<Arc<crate::api::ApiClient>>,
    request: ApiRequest,
) -> (ApiResponse, Option<(ApiSource, u64)>) {
    let expired = std::cell::Cell::new(None);
    macro_rules! routed {
        ($method:ident($($argument:expr),* $(,)?)) => {{
            let result = match &selected {
                Ok(client) => client.$method($($argument),*).await,
                Err(error) => Err(error.clone()),
            };
            if let Err(ApiError::SignInExpired { api_source, generation }) = &result {
                expired.set(Some((*api_source, *generation)));
            }
            result
        }};
    }

    let response = match request {
        ApiRequest::Me => ApiResponse::Me(routed!(me())),
        ApiRequest::Devices => ApiResponse::Devices(routed!(devices())),
        ApiRequest::PlaybackState { seq } => ApiResponse::PlaybackState {
            seq,
            result: routed!(playback_state()),
        },
        ApiRequest::Queue => ApiResponse::Queue(routed!(queue())),
        ApiRequest::RecentlyPlayed { generation } => ApiResponse::RecentlyPlayed {
            generation,
            result: routed!(recently_played(50)).map(|page| page.items),
        },
        ApiRequest::TopTracks {
            offset,
            full,
            generation,
            ..
        } => ApiResponse::TopTracks {
            result: routed!(top_tracks("short_term", if full { 50 } else { 20 }, offset)),
            offset,
            full,
            generation,
        },
        ApiRequest::TopArtists { generation } => ApiResponse::TopArtists {
            generation,
            result: routed!(top_artists("medium_term", 20)).map(|page| page.items),
        },
        ApiRequest::Recommendations {
            seed_tracks,
            seed_artists,
            generation,
        } => ApiResponse::Recommendations {
            generation,
            result: routed!(recommendations(&seed_tracks, &seed_artists, 20)),
        },
        ApiRequest::Discover { term, generation } => {
            let result = routed!(search(&term, &["playlist"]))
                .map(|results| results.playlists.map(|page| page.items).unwrap_or_default());
            ApiResponse::Discover {
                term,
                generation,
                result,
            }
        }
        ApiRequest::MyPlaylists {
            offset,
            generation,
            revision,
        } => ApiResponse::MyPlaylists {
            offset,
            generation,
            revision,
            result: routed!(my_playlists(offset, 50)),
        },
        ApiRequest::Playlist { id, generation } => ApiResponse::Playlist {
            result: routed!(playlist(&id)),
            id,
            generation,
        },
        ApiRequest::PlaylistItems {
            id,
            offset,
            generation,
        } => ApiResponse::PlaylistItems {
            result: routed!(playlist_items(&id, offset, PLAYLIST_PAGE_SIZE)),
            id,
            offset,
            generation,
        },
        ApiRequest::ImportSpotifyPlaylist {
            id,
            request,
            by_link,
            artwork_only,
        } => {
            let max_tracks = crate::local_playlists::MAX_TRACKS;
            let result = if by_link || artwork_only {
                routed!(playlist_import_by_id(
                    &id,
                    PLAYLIST_PAGE_SIZE,
                    max_tracks,
                    !artwork_only
                ))
            } else {
                routed!(playlist_import_tracks(&id, PLAYLIST_PAGE_SIZE, max_tracks)).map(|tracks| {
                    crate::web_player::ImportedPlaylist {
                        name: String::new(),
                        tracks,
                        skipped: 0,
                        cover_url: None,
                    }
                })
            };
            ApiResponse::SpotifyPlaylistImport {
                result,
                id,
                request,
            }
        }
        ApiRequest::PlaylistSample {
            id,
            offset,
            generation,
        } => ApiResponse::PlaylistSample {
            result: routed!(playlist_items(&id, offset, PLAYLIST_PAGE_SIZE)),
            id,
            generation,
        },
        ApiRequest::CreatePlaylist {
            name,
            public,
            description,
        } => ApiResponse::PlaylistCreated(routed!(create_playlist(&name, public, &description))),
        ApiRequest::UpdatePlaylist {
            id,
            name,
            description,
            public,
        } => ApiResponse::PlaylistUpdated {
            result: routed!(update_playlist(
                &id,
                name.as_deref(),
                description.as_deref(),
                public
            )),
            id,
        },
        ApiRequest::AddToPlaylist {
            playlist_id,
            playlist_name,
            uris,
            position,
        } => ApiResponse::PlaylistItemsChanged {
            result: routed!(add_playlist_items(&playlist_id, &uris, position)),
            id: playlist_id,
            message: format!("Added to {playlist_name}"),
        },
        ApiRequest::RemoveFromPlaylist {
            playlist_id,
            uris,
            snapshot_id,
        } => ApiResponse::PlaylistItemsChanged {
            result: routed!(remove_playlist_items(
                &playlist_id,
                &uris,
                snapshot_id.as_deref()
            )),
            id: playlist_id,
            message: "Removed from playlist".to_string(),
        },
        ApiRequest::ReorderPlaylist {
            playlist_id,
            range_start,
            insert_before,
            snapshot_id,
        } => ApiResponse::PlaylistItemsChanged {
            result: routed!(reorder_playlist(
                &playlist_id,
                range_start,
                insert_before,
                snapshot_id.as_deref()
            )),
            id: playlist_id,
            message: String::new(),
        },
        ApiRequest::FollowPlaylist {
            id,
            follow,
            revision,
        } => ApiResponse::PlaylistFollowChanged {
            result: if follow {
                routed!(follow_playlist(&id))
            } else {
                routed!(unfollow_playlist(&id))
            },
            id,
            followed: follow,
            revision,
        },
        ApiRequest::SavedTracks { offset, revision } => ApiResponse::SavedTracks {
            offset,
            revision,
            result: routed!(saved_tracks(offset, 50)),
        },
        ApiRequest::SavedAlbums { offset, revision } => ApiResponse::SavedAlbums {
            offset,
            revision,
            result: routed!(saved_albums(offset, 50)),
        },
        ApiRequest::FollowedArtists { after, revision } => ApiResponse::FollowedArtists {
            result: routed!(followed_artists(after.as_deref(), 50)),
            after,
            revision,
        },
        ApiRequest::SavedShows { offset, revision } => ApiResponse::SavedShows {
            offset,
            revision,
            result: routed!(saved_shows(offset, 50)),
        },
        ApiRequest::SavedEpisodes { offset, revision } => ApiResponse::SavedEpisodes {
            offset,
            revision,
            result: routed!(saved_episodes(offset, 50)),
        },
        ApiRequest::SetSaved {
            uris,
            revisions,
            saved,
        } => ApiResponse::SavedChanged {
            result: if saved {
                routed!(save(&uris))
            } else {
                routed!(unsave(&uris))
            },
            uris,
            revisions,
            saved,
        },
        ApiRequest::Contains { uris, revisions } => ApiResponse::Contains {
            result: routed!(contains(&uris)),
            uris,
            revisions,
        },
        ApiRequest::Search { query, serial } => ApiResponse::SearchCatalogue {
            result: routed!(search(
                &query,
                &["track", "artist", "album", "show", "episode", "playlist"]
            )),
            query,
            serial,
        },
        ApiRequest::SearchCatalogue { query, serial } => ApiResponse::SearchCatalogue {
            result: routed!(search(
                &query,
                &["track", "artist", "album", "show", "episode"]
            )),
            query,
            serial,
        },
        ApiRequest::SearchPlaylists { query, serial } => ApiResponse::SearchPlaylists {
            result: routed!(search(&query, &["playlist"])),
            query,
            serial,
        },
        ApiRequest::Artist { id } => ApiResponse::Artist {
            result: routed!(artist(&id)),
            id,
        },
        ApiRequest::ArtistTopTracks { id } => ApiResponse::ArtistTopTracks {
            result: routed!(artist_top_tracks(&id)),
            id,
        },
        ApiRequest::ArtistAlbums { id, groups, offset } => ApiResponse::ArtistAlbums {
            result: routed!(artist_albums(&id, &groups, offset, 50)),
            id,
            groups,
            offset,
        },
        ApiRequest::RelatedArtists { id } => ApiResponse::RelatedArtists {
            result: routed!(related_artists(&id)),
            id,
        },
        ApiRequest::Album { id } => ApiResponse::Album {
            result: routed!(album(&id)),
            id,
        },
        ApiRequest::AlbumTracks { id, offset } => ApiResponse::AlbumTracks {
            result: routed!(album_tracks(&id, offset, 50)),
            id,
            offset,
        },
        ApiRequest::QueueAlbumTracks { id, offset } => ApiResponse::QueueAlbumTracks {
            result: routed!(album_tracks(&id, offset, 50)),
            id,
            offset,
        },
        ApiRequest::Show { id } => ApiResponse::Show {
            result: routed!(show(&id)),
            id,
        },
        ApiRequest::ShowEpisodes { id, offset } => ApiResponse::ShowEpisodes {
            result: routed!(show_episodes(&id, offset, 50)),
            id,
            offset,
        },
        ApiRequest::Track { id } => ApiResponse::Track {
            result: routed!(track(&id)),
            id,
        },
        ApiRequest::Remote {
            action,
            device_id,
            play,
            position_ms,
            percent,
            flag,
            repeat,
        } => {
            let device = device_id.as_deref();
            let result = match action {
                RemoteAction::Play => routed!(play(device, play.as_ref())),
                RemoteAction::Pause => routed!(pause(device)),
                RemoteAction::Next => routed!(next(device)),
                RemoteAction::Previous => routed!(previous(device)),
                RemoteAction::Seek => routed!(seek(position_ms, device)),
                RemoteAction::Volume => routed!(set_volume(percent, device)),
                RemoteAction::Shuffle => routed!(set_shuffle(flag, device)),
                RemoteAction::Repeat => routed!(set_repeat(&repeat, device)),
            };
            ApiResponse::Remote { action, result }
        }
        ApiRequest::ShufflePlay { device_id, play } => {
            let device = device_id.as_deref();
            let result = match routed!(set_shuffle(true, device)) {
                Ok(()) => routed!(play(device, Some(&play))),
                Err(error) => Err(error),
            };
            ApiResponse::Remote {
                action: RemoteAction::Play,
                result,
            }
        }
        ApiRequest::Transfer { device_id, play } => ApiResponse::Transferred {
            result: routed!(transfer(&device_id, play)),
            device_id,
        },
        ApiRequest::AddToQueue {
            uri,
            device_id,
            label,
        } => ApiResponse::QueueAdded {
            result: routed!(add_to_queue(&uri, device_id.as_deref())),
            label,
        },
        ApiRequest::AddManyToQueue {
            uris,
            device_id,
            label,
        } => ApiResponse::QueueAdded {
            result: routed!(add_many_to_queue(&uris, device_id.as_deref())),
            label,
        },
    };
    (response, expired.get())
}

/// Spotify's transcription of the track, when the local session can ask for
/// one. Answers are cached like LRCLIB's, "none" included; `None` falls
/// back to LRCLIB.
async fn spotify_lyrics(
    engine: Option<Arc<Engine>>,
    uri: &str,
    cache_dir: &std::path::Path,
) -> Option<crate::lyrics::Lyrics> {
    let id = uri.strip_prefix("spotify:track:")?;
    let path = cache_dir.join(format!("spotify-{id}.json"));
    if let Some(cached) = crate::lyrics::cached(&path) {
        return cached;
    }
    match engine?.lyrics_json(uri).await {
        Ok(json) => {
            let found = json.as_ref().and_then(crate::lyrics::from_spotify);
            crate::lyrics::store(&path, &found);
            found
        }
        Err(error) => {
            log::debug!("spotify lyrics unavailable: {error:#}");
            None
        }
    }
}

async fn read_json<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Option<T> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await.ok()?;
    let mut bytes = Vec::new();
    file.take((playlist_cache::MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() > playlist_cache::MAX_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Writes through a temporary file, so a write cut short leaves the
/// previous file whole.
async fn write_atomically(path: std::path::PathBuf, text: String, scope: SessionScope) {
    if !scope.current() {
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if text.len() > playlist_cache::MAX_BYTES {
        return;
    }
    let temporary = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
    if tokio::fs::write(&temporary, text).await.is_ok() {
        publish_file(temporary.clone(), path, scope).await;
    }
    let _ = tokio::fs::remove_file(temporary).await;
}

async fn publish_file(
    temporary: std::path::PathBuf,
    path: std::path::PathBuf,
    scope: SessionScope,
) {
    let _ = tokio::task::spawn_blocking(move || {
        let _ = scope.publish(|| std::fs::rename(temporary, path));
    })
    .await;
}

fn resume_spec(state: &LocalState) -> Option<LoadSpec> {
    let track = state.track.as_ref()?;
    if track.uri.is_empty() {
        return None;
    }
    Some(LoadSpec {
        uris: vec![track.uri.clone()],
        position_ms: state.position_now(),
        play: state.playback == Playback::Playing,
        shuffle: Some(state.shuffle),
        repeat: match state.repeat {
            RepeatMode::Context => RepeatMode::Off,
            mode => mode,
        },
        known_tracks: vec![track.clone()],
        ..LoadSpec::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::LocalTrack;

    /// A fresh, empty state directory and no credentials: these tests never
    /// connect to Spotify, start audio, or use the listener's stored state.
    fn volume_worker() -> Worker {
        let root = std::env::temp_dir().join(format!(
            "oxidify-reconnect-volume-{}",
            rand::random::<u64>()
        ));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let config = EngineConfig {
            device_name: "Oxidify test".into(),
            bitrate_kbps: 320,
            normalisation: false,
            autoplay: false,
            gapless: true,
            backend: None,
            audio_device: None,
            initial_volume: 52_428,
            credentials_dir: dirs.credentials_dir(),
            volume_dir: dirs.volume_dir(),
            audio_cache_dir: None,
            audio_cache_limit: None,
            tap: crate::vis::AudioTap::new(),
            eq: crate::eq::shared(),
            proxy: None,
        };
        let http = reqwest::Client::new();
        let art = ArtLoader::new(
            http.clone(),
            tokio::runtime::Handle::current(),
            dirs.art_cache_dir(),
            dirs.playlist_covers_dir(),
        );
        let (events, _) = std::sync::mpsc::channel();
        let (commands, _) = mpsc::unbounded_channel();
        Worker::new(
            dirs,
            config,
            None,
            http,
            art,
            Arc::new(ApiGateway::new(
                reqwest::Client::new(),
                Arc::new(NetActivity::default()),
            )),
            events,
            commands,
            Arc::default(),
            Waker::default(),
            PlaybackBackend::Spotify,
            AlternateConfig::from_settings(&crate::settings::Settings::default()),
            ProxySetting::System,
        )
    }

    fn remove_volume_worker_files(worker: &Worker) {
        std::fs::remove_dir_all(worker.dirs.config.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn reconnect_keeps_the_live_volume_including_mute() {
        let mut worker = volume_worker();
        worker.signed_in = true;
        worker.premium = Some(true);
        for volume in [3_276, 0, u16::MAX] {
            worker.engine_config.initial_volume = 52_428;
            worker.heard = Some(Heard::at(volume));
            worker.reconnect_engine();
            assert_eq!(worker.engine_config.initial_volume, volume);
            assert!(worker.heard.is_none());
            assert!(!worker.engine_busy, "empty test credentials never connect");
        }
        remove_volume_worker_files(&worker);
    }

    #[tokio::test]
    async fn retiring_an_engine_cannot_overwrite_a_later_setting() {
        let mut worker = volume_worker();
        worker.heard = Some(Heard::at(3_276));
        worker.stop_spotify_only();
        assert_eq!(worker.engine_config.initial_volume, 3_276);
        worker.engine_config.initial_volume = 13_107;
        worker.stop_spotify_only();
        assert_eq!(worker.engine_config.initial_volume, 13_107);
        remove_volume_worker_files(&worker);
    }

    #[tokio::test]
    async fn explicit_restart_uses_the_new_config_after_retiring_the_old_engine() {
        let mut worker = volume_worker();
        worker.heard = Some(Heard::at(3_276));
        let mut config = worker.engine_config.clone();
        config.initial_volume = 13_107;
        worker
            .switch_playback(
                config,
                PlaybackBackend::Spotify,
                worker.alternate_config.clone(),
            )
            .await;
        assert_eq!(worker.engine_config.initial_volume, 13_107);
        assert!(worker.heard.is_none());
        worker.stop_all_engines().await;
        assert_eq!(worker.engine_config.initial_volume, 13_107);
        remove_volume_worker_files(&worker);
    }

    #[tokio::test]
    async fn signing_out_carries_volume_without_retaining_the_old_engine() {
        let mut worker = volume_worker();
        worker.signed_in = true;
        worker.heard = Some(Heard::at(3_276));
        worker.sign_out().await;
        assert_eq!(worker.engine_config.initial_volume, 3_276);
        assert!(worker.heard.is_none());
        assert!(!worker.signed_in);
        remove_volume_worker_files(&worker);
    }

    #[tokio::test]
    async fn losing_confirmed_premium_carries_volume_and_rejects_pending_engine() {
        let mut worker = volume_worker();
        for premium in [Some(false), None] {
            worker.heard = Some(Heard::at(3_276));
            worker.engine_config.initial_volume = 52_428;
            worker.engine_busy = true;
            worker.on_account_checked(premium);
            assert_eq!(worker.engine_config.initial_volume, 3_276);
            assert!(worker.heard.is_none());
            assert!(worker.ignore_spotify_engine);
        }
        remove_volume_worker_files(&worker);
    }

    #[tokio::test]
    async fn alternate_switch_keeps_its_requested_volume_separate() {
        let mut worker = volume_worker();
        worker.heard = Some(Heard::at(3_276));
        let mut config = worker.engine_config.clone();
        config.initial_volume = 13_107;
        let mut alternate = worker.alternate_config.clone();
        alternate.volume = 26_214;
        // No API session is installed, so Alternate cannot start any work.
        worker
            .switch_playback(config, PlaybackBackend::Alternate, alternate)
            .await;
        assert_eq!(worker.engine_config.initial_volume, 13_107);
        assert_eq!(worker.alternate_config.volume, 26_214);
        assert!(worker.heard.is_none());
        worker.reconnect_engine();
        assert_eq!(worker.engine_config.initial_volume, 13_107);
        assert_eq!(worker.alternate_config.volume, 26_214);
        assert!(!worker.engine_busy);
        remove_volume_worker_files(&worker);
    }

    #[test]
    fn full_top_songs_use_foreground_while_home_preview_stays_background() {
        for offset in [0, 50] {
            assert!(
                !ApiRequest::TopTracks {
                    offset,
                    full: true,
                    generation: 1,
                    read_cache: false,
                }
                .background()
            );
            assert!(
                ApiRequest::TopTracks {
                    offset,
                    full: false,
                    generation: 1,
                    read_cache: false,
                }
                .background()
            );
        }
        assert!(
            ApiRequest::MyPlaylists {
                offset: 0,
                generation: 0,
                revision: 0,
            }
            .background()
        );
    }

    #[test]
    fn resume_picks_up_a_playing_track_where_it_reached() {
        let state = LocalState {
            playback: Playback::Playing,
            track: Some(LocalTrack {
                uri: "spotify:track:abc".into(),
                title: "Song".into(),
                duration_ms: 200_000,
                ..LocalTrack::default()
            }),
            position_ms: 30_000,
            position_at: Some(Instant::now() - Duration::from_secs(10)),
            shuffle: true,
            ..LocalState::default()
        };
        let spec = resume_spec(&state).expect("a playing track resumes");
        assert_eq!(spec.uris, vec!["spotify:track:abc".to_string()]);
        assert!(spec.play);
        assert!(spec.position_ms >= 40_000);
        assert_eq!(spec.shuffle, Some(true));
        assert_eq!(spec.known_tracks.len(), 1);
    }

    #[test]
    fn resume_of_a_paused_track_stays_paused_at_its_position() {
        let state = LocalState {
            playback: Playback::Paused,
            track: Some(LocalTrack {
                uri: "spotify:track:abc".into(),
                ..LocalTrack::default()
            }),
            position_ms: 12_000,
            position_at: None,
            ..LocalState::default()
        };
        let spec = resume_spec(&state).expect("a paused track resumes");
        assert!(!spec.play);
        assert_eq!(spec.position_ms, 12_000);
    }

    #[test]
    fn an_engine_with_nothing_playing_has_no_resume() {
        assert!(resume_spec(&LocalState::default()).is_none());
        let idle = LocalState {
            track: Some(LocalTrack::default()),
            ..LocalState::default()
        };
        assert!(resume_spec(&idle).is_none());
    }

    #[test]
    fn spotify_switch_without_engine_is_unavailable() {
        assert_eq!(
            spotify_idle_status(false, false),
            Some(LocalPlayback::Unavailable)
        );
        assert_eq!(spotify_idle_status(true, false), None);
        assert_eq!(spotify_idle_status(false, true), None);
        assert_eq!(spotify_idle_status(true, true), None);
    }

    #[test]
    fn restore_and_web_sign_in_do_not_start_engine_before_profile() {
        assert_eq!(pre_profile_session_plan(false), None);
        let plan = pre_profile_session_plan(true).expect("token");
        assert!(plan.dispatch_me);
        assert!(!plan.start_local_engine);
    }

    #[test]
    fn free_account_connect_errors_are_entitlement() {
        assert!(connect_error_is_entitlement(
            r#"librespot does not support "free" accounts"#
        ));
        assert!(connect_error_is_entitlement(
            "Player command failed: Premium required"
        ));
        assert!(connect_error_is_entitlement(
            "Local playback needs Spotify Premium."
        ));
        assert!(!connect_error_is_entitlement("Couldn't reach Spotify: dns"));
    }
}
