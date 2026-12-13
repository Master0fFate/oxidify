//! The application: state, event handling, and the actions views ask for.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use egui::Color32;

use crate::alternate::{AlternateConfig, MAX_QUEUE_TRACKS, local_from_track};
use crate::api::PlayRequest;
use crate::api::models::{
    Album, ArtistRef, Device, PlayableItem, PlaybackState, Playlist, PlaylistItem, Queue,
    SavedTrack, Track, User, pick_image,
};
use crate::backend::{
    ApiRequest, ApiResponse, AuthStatus, Backend, Command, Event, LocalPlayback, LyricsRequest,
    PLAYLIST_PAGE_SIZE, RemoteAction, UpdateDownload, Waker, WebSession,
};
use crate::discord::{DiscordPresence, Presence};
use crate::local_playlists::{
    LocalPlaylist, LocalTrackLookupFailure, LocalTrackMatches, LocalTrackSearch, MAX_PLAYLISTS,
    RecordingOptions, SpotifyPlaylistSource, YouTubePlaylistSource,
};
use crate::media::{MediaCommand, MediaState, MediaTrack};
use crate::media_controls::MediaService;
use crate::model::*;
use crate::paths::AppDirs;
use crate::player::{
    EngineConfig, LoadSpec, LocalState, LocalTrack, Playback, PlayerCommand, RepeatMode,
};
use crate::playlist_links::{self, PlaylistLink, PlaylistPaste};
use crate::settings::{self, PlaybackBackend, SessionState, Settings, ThemeChoice};
use crate::single_instance::ControlCommand;
use crate::theme::{self, Palette};
use crate::tray::{TrayCommand, TrayService};
use crate::updates::{PreparedUpdate, Release};
use crate::util;
use tokio::sync::oneshot;

const REMOTE_POLL_ACTIVE: Duration = Duration::from_secs(4);
const REMOTE_POLL_IDLE: Duration = Duration::from_secs(20);
/// With the window minimised and nothing playing, the poll only keeps a
/// hidden device list fresh.
const REMOTE_POLL_HIDDEN: Duration = Duration::from_secs(30);
/// How often the resume point is noted while music plays, so a crash or
/// a hard shutdown resumes near where it was.
const RESUME_NOTE_INTERVAL: Duration = Duration::from_secs(30);
const REMOTE_POLL_MIN: Duration = Duration::from_secs(15);
const REMOTE_COMMAND_WINDOW: Duration = Duration::from_secs(10);
const REMOTE_FRESH: Duration = Duration::from_secs(60);
const DEVICES_FRESH: Duration = Duration::from_secs(12);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(280);
const PLAY_CLOCK_SLACK: Duration = Duration::from_secs(2);
const TOAST_LIFETIME: Duration = Duration::from_millis(3200);
const OPTIMISTIC_HOLD: Duration = Duration::from_millis(2500);

/// How long a context the app just started is shown as playing while
/// Spotify's state catches up. During a local takeover the cluster can
/// report the old context, then the new, then the old again; the whole
/// dance settles well inside this window, so no early hand-back.
const ASSUMED_CONTEXT_HOLD: Duration = Duration::from_secs(8);
/// How long the interface trusts its own play/pause over a polled state that
/// has not caught up yet. Spotify can take a moment to report a command it
/// has already carried out, and a button that springs back looks broken.
const PLAYBACK_HOLD: Duration = Duration::from_secs(6);
/// A second look after a command, so the button settles quickly rather than
/// waiting for the ordinary poll.
const REMOTE_RECHECK: Duration = Duration::from_millis(1200);
const CONTAINS_BATCH: usize = 40;

pub(crate) struct DirectRecordingCheck {
    pub request: u64,
    playlist: u64,
    track: usize,
    original_tracks: Vec<crate::local_playlists::LocalPlaylistTrack>,
    pub result: Option<Result<crate::alternate::Candidate, String>>,
}

enum UpdateInstall {
    Downloading(oneshot::Receiver<UpdateDownload>),
    Ready(PreparedUpdate),
    #[cfg(feature = "demo")]
    Demo(UpdateStatus),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdateStatus {
    Manual,
    Available,
    Downloading,
    Ready,
}

pub struct RemoteSnapshot {
    pub state: PlaybackState,
    pub received_at: Instant,
}

/// A context the interface asked Spotify to play and shows as playing
/// before any state says so.
struct AssumedContext {
    uri: String,
    /// `Some` when the play asked for shuffle too.
    shuffle: Option<bool>,
    at: Instant,
}

/// A song on its way to counting as a play.
struct PlayClock {
    uri: String,
    recorded: bool,
    last_position_ms: u32,
    played: Duration,
    last_seen: Option<Instant>,
}

/// The playing item as the interface sees it, whichever device plays it.
#[derive(Clone, Debug, PartialEq)]
pub struct NowPlaying {
    pub local: bool,
    pub device_name: Option<String>,
    pub device_kind: Option<String>,
    pub uri: String,
    pub id: Option<String>,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub subtitle: String,
    pub album_name: String,
    pub album_id: Option<String>,
    pub show_id: Option<String>,
    pub art_url: Option<String>,
    pub art_small: Option<String>,
    pub duration_ms: u32,
    pub position_ms: u32,
    pub playing: bool,
    pub loading: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub volume_percent: u8,
    pub can_control: bool,
    /// A remote device may support transport controls but reject volume changes.
    pub can_set_volume: bool,
    pub is_episode: bool,
    pub source_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Local,
    Remote(Option<String>),
}

/// How the application is being started.
#[derive(Clone, Copy, Debug)]
pub struct AppOptions {
    /// Register the MPRIS media-control service (Linux).
    pub media_controls: bool,
    /// Register the system-tray item (Linux).
    pub tray: bool,
}

impl Default for AppOptions {
    fn default() -> Self {
        Self {
            media_controls: true,
            tray: true,
        }
    }
}

#[derive(Clone, Debug)]
struct PendingAlbumQueue {
    id: String,
    label: String,
    tracks: Vec<Track>,
    device_id: Option<String>,
}

struct PlayedRow {
    context: String,
    view: bool,
    index: u32,
    uri: String,
}

struct PlaylistDetailChanges {
    name: Option<String>,
    description: Option<String>,
    public: Option<bool>,
    kept_description: bool,
}

struct PlaylistCoverPicker {
    playlist: u64,
    receiver: oneshot::Receiver<Result<Option<u64>, String>>,
}

struct SpotifyExportPicker(oneshot::Receiver<Result<Option<String>, String>>);

struct PlaylistLinkImport {
    request: u64,
    links: VecDeque<(usize, PlaylistLink)>,
    spotify: Option<(String, bool)>,
    current: Option<(u64, usize)>,
    saved: usize,
    first_saved: Option<u64>,
    skipped: usize,
    duplicates: usize,
    failed: usize,
    first_error: Option<String>,
}

struct SpotifyPlaylistImport {
    request: u64,
    name: String,
    cover: Option<String>,
    source: SpotifyPlaylistSource,
    replace: Option<u64>,
    through_web: bool,
    artwork_only: bool,
}

pub struct App {
    pub dirs: AppDirs,
    pub settings: Settings,
    settings_dirty: bool,
    last_settings_save: Instant,
    pub backend: Backend,
    media_controls: Option<MediaService>,
    tray: Option<TrayService>,
    discord: Option<DiscordPresence>,
    pub window_hidden: bool,
    /// The window should close but the process should stay in the tray.
    pub hide_intent: bool,
    /// A hidden app was asked to show itself; the outer loop recreates the
    /// window.
    pub wants_show: bool,
    /// The window should close and reopen at once as the other kind: the
    /// big window or the Winamp mini player.
    pub switch_intent: bool,
    /// Commands from control clients (a second `oxidify <verb>` launch,
    /// a Raycast script), on the platforms where they do not arrive through
    /// MPRIS. Drained every frame.
    control_commands: Option<std::sync::Arc<std::sync::Mutex<Vec<ControlCommand>>>>,
    /// Where the now-playing snapshot goes for the control channel's
    /// `nowplaying` verb to answer from.
    control_now_playing: Option<std::sync::Arc<std::sync::Mutex<String>>>,
    /// The same, for its `devices` verb.
    control_devices: Option<std::sync::Arc<std::sync::Mutex<String>>>,
    /// Whether that device slot still matches [`Self::devices`]. The
    /// now-playing snapshot is rebuilt every frame because its position
    /// moves every frame; a device list changes when Spotify answers, which
    /// is seconds apart, so it is written when it changes instead.
    control_devices_stale: bool,
    /// Sample data is loaded and nothing is asked of Spotify.
    pub offline: bool,
    #[cfg(feature = "demo")]
    pub demo_fixture: Option<crate::model::DemoFixture>,
    pub palette: Palette,
    applied_dark: Option<bool>,
    applied_accent: Option<crate::settings::Accent>,

    pub auth: AuthStatus,
    pub spotify_web: WebSession,
    pub(crate) spotify_web_playlists: Vec<Playlist>,
    pub(crate) spotify_web_loading: bool,
    pub(crate) spotify_web_error: Option<String>,
    pub(crate) spotify_web_picker: bool,
    pub user: Option<User>,
    pub local_device_id: Option<String>,
    /// Local playback is authorized and the engine is connected.
    pub local_ready: bool,
    pub local_playback: LocalPlayback,
    pub local: LocalState,
    pub remote: Option<RemoteSnapshot>,
    remote_polled_at: Instant,
    remote_poll_pending: bool,
    remote_end_polled_at: Option<Instant>,
    remote_command_at: Option<Instant>,
    /// Serial of the newest playback poll sent; older answers are stale.
    remote_poll_seq: u64,
    /// The restorable session (sorts, recents, resume point) changed and
    /// should be written shortly, not only at exit.
    session_dirty: bool,
    last_session_save: Instant,
    /// The saved zoom has been applied to the context once.
    zoom_applied: bool,
    pub devices: Vec<Device>,
    /// Receivers seen on the local network. Spotify lists a receiver only
    /// once it has an account, so these are the ones it cannot see yet.
    pub receivers: Vec<crate::zeroconf::Receiver>,
    /// The receiver currently being handed the account, by name.
    pub activating_receiver: Option<String>,
    pub devices_loading: bool,
    devices_fetched_at: Option<Instant>,
    pub selected_device: Option<String>,
    pub queue: Loadable<Queue>,
    queue_revision: u64,
    queue_fetched_at: Option<Instant>,

    pub library: Library,
    pub home: HomeData,
    pub search: SearchState,
    pub playlist_pages: HashMap<String, PlaylistPage>,
    /// Liked Songs' table rows, rebuilt only when the list changes.
    pub liked_rows: Option<TableRows>,
    load_generation: u64,
    pub album_pages: HashMap<String, AlbumPage>,
    pub artist_pages: HashMap<String, ArtistPage>,
    pub show_pages: HashMap<String, ShowPage>,
    pub track_cache: HashMap<String, Track>,
    track_requests: HashSet<String>,

    pub history: Vec<Page>,
    pub history_index: usize,

    pub saved: HashMap<String, bool>,
    saved_pending: HashMap<String, u64>,
    saved_revision: u64,
    saved_revisions: HashMap<String, u64>,
    saved_previous: HashMap<String, Option<bool>>,
    pub accents: HashMap<String, Color32>,
    accent_pending: HashSet<String>,
    accent_retry_after: HashMap<String, Instant>,

    pub dialog: Option<Dialog>,
    pub jump: JumpState,
    /// The plays counted on this computer, oldest first.
    pub plays: Vec<crate::history::PlayRecord>,
    history_loaded: bool,
    history_request_id: u64,
    history_revision: u64,
    history_clear: Option<(u64, usize)>,
    pub stats_period: crate::history::Period,
    /// The summary shown, for the period, the number of plays and the
    /// local day it was built from.
    stats_cache: Option<(
        crate::history::Period,
        usize,
        jiff::civil::Date,
        std::sync::Arc<crate::history::Summary>,
    )>,
    /// The song being timed towards a counted play.
    play_clock: Option<PlayClock>,
    pub show_queue_panel: bool,
    pub show_lyrics_panel: bool,
    /// The Now Playing view is open beside the page.
    pub show_now_playing_panel: bool,
    pub motion: crate::motion::Motion,
    pub fullscreen_lyrics: bool,
    fullscreen_reached: bool,
    /// The track the lyrics below are for.
    pub lyrics_uri: Option<String>,
    /// `Loaded(None)` when nobody has transcribed the track.
    pub lyrics: Loadable<Option<crate::lyrics::Lyrics>>,
    lyrics_deferred: bool,
    lyrics_request_id: u64,
    /// Whether the panel scrolls to the line being sung. Off once the
    /// reader scrolls by hand, on again with the Follow button or a new
    /// track.
    pub lyrics_following: bool,
    /// The line the panel last positioned itself for (`Some(None)` before
    /// the first line), so it moves once per change; `None` until it has
    /// positioned itself at all for this track.
    pub lyrics_line_shown: Option<Option<usize>>,
    pub lyrics_offset_ms: i32,
    pub show_devices: bool,
    pub toasts: Vec<Toast>,
    pub actions: Vec<Action>,
    volume_before_mute: Option<u8>,
    /// What was just asked to play, until Spotify visibly reacts: the keys
    /// (context and track URIs) whose play buttons show a spinner.
    pending_play_keys: Vec<String>,
    pending_play_at: Option<Instant>,
    /// A play request made while the local engine was still connecting; it
    /// starts the moment the engine reports ready.
    queued_play: Option<PlayRequest>,
    pending_album: Option<PendingAlbumQueue>,
    pub settings_search: String,
    pub proxy_password: String,
    saved_proxy_password: String,
    pub youtube_cookies: bool,
    pub youtube_cookies_path: String,
    /// A receiver just activated, waiting for Spotify to list it so playback
    /// can move there.
    pending_transfer_to: Option<(String, Instant)>,
    /// When to take a confirming look at remote playback after a command.
    remote_recheck_at: Option<Instant>,
    pub seek_preview: Option<f32>,
    pub volume_preview: Option<f32>,
    /// Window geometry to restore on next attach, from the session file.
    session_window_size: Option<[f32; 2]>,
    session_window_pos: Option<[f32; 2]>,
    /// Last observed window geometry, updated each frame for saving.
    last_window_size: Option<[f32; 2]>,
    last_window_pos: Option<[f32; 2]>,
    last_eviction: Instant,
    pub sign_in_url: Option<String>,
    pub(crate) spotify_playlist_import_pending: bool,
    spotify_playlist_import: Option<SpotifyPlaylistImport>,
    playlist_link_import: Option<PlaylistLinkImport>,
    pub(crate) last_playlist_link_import: Option<(u64, Result<(), String>)>,
    playlist_cover_picker: Option<PlaylistCoverPicker>,
    spotify_export_picker: Option<SpotifyExportPicker>,
    pending_thumbnail_discards: HashSet<String>,
    pub(crate) local_playlist_selected: Option<u64>,
    pub(crate) local_playlist_revision: u64,
    pub(crate) local_playlist_tracks_revision: u64,
    local_playlist_playback_revision: Option<(u64, u64)>,
    pub(crate) local_playlist_error: Option<String>,
    pub(crate) local_playlist_matching: HashSet<u64>,
    pub(crate) local_playlist_progress: Option<(usize, usize, bool)>,
    pub(crate) local_playlist_failed: HashMap<u64, Vec<usize>>,
    pub(crate) local_playlist_metadata_failed:
        HashMap<u64, HashMap<usize, LocalTrackLookupFailure>>,
    pub(crate) local_playlist_candidates: HashMap<u64, RecordingOptions>,
    pub(crate) direct_recording_check: Option<DirectRecordingCheck>,
    local_playlist_auto_match: VecDeque<(u64, HashSet<String>, bool)>,
    local_playlist_details_dirty: bool,
    pending_remote_position: Option<(u32, Instant)>,
    pending_remote_volume: Option<(u8, Instant)>,
    /// A local volume set here that the engine has not echoed back yet. It
    /// reports `VolumeChanged` asynchronously while position snapshots land
    /// every second, so a snapshot must not undo the change on its way past.
    pending_local_volume: Option<(u16, Instant)>,
    optimistic_playing: Option<(bool, Instant)>,
    /// The track a play just asked for, marked current at once; the
    /// engine's report (or time) hands back to the reported state.
    intent_track: Option<(String, Instant)>,
    played_row: Option<PlayedRow>,
    /// Shuffle as the listener set it: a mode, not a property of one
    /// context. Every play of a context applies it until turned off.
    shuffle_wanted: bool,
    repeat_wanted: RepeatMode,
    keeping_awake: bool,
    /// When the listener last set shuffle here, so an echo of that same
    /// change from the engine is not mistaken for another client's toggle.
    shuffle_set_at: Option<Instant>,
    /// When tracks recently came up unavailable, to spot a key-service
    /// cascade and reconnect once instead of skipping through an album.
    unavailable_at: Vec<Instant>,
    last_unavailable_reconnect: Option<Instant>,
    /// The context the interface just started, shown as playing until
    /// Spotify's own state says the same thing.
    assumed_context: Option<AssumedContext>,
    last_now_playing_uri: Option<String>,
    pub playlist_busy: bool,
    pub quit_requested: bool,
    /// The axis a scroll gesture settled on, and when it last moved.
    scroll_lock: Option<(ScrollAxis, Instant)>,
    /// Whether the current scroll gesture comes from a trackpad.
    scroll_from_trackpad: bool,
    /// Recent scroll positions, to read the gesture's speed when it ends.
    scroll_history: egui::util::History<egui::Vec2>,
    /// Where the gesture has scrolled to so far, for the history.
    scroll_accum: egui::Vec2,
    /// The speed still carrying the page after the fingers lifted.
    glide: Option<egui::Vec2>,
    /// When the last scroll event arrived, for lifts nobody announces.
    scroll_last_event: Option<Instant>,
    /// How each table is sorted, per page, for as long as the app runs.
    pub table_sorts: HashMap<Page, TableSort>,
    /// User ids resolved to display names; `None` while unknown, so an id
    /// is asked about only once per run.
    pub user_names: HashMap<String, Option<String>>,
    pub user_names_revision: u64,
    /// Context URIs most recently played, newest first: the sidebar's order.
    pub recent_contexts: Vec<String>,
    /// What was playing when the app last closed, to resume from cold.
    resume_context: Option<String>,
    resume_track: Option<String>,
    resume_position_ms: u32,
    /// A newer release than this build, once GitHub has said so.
    update: Option<Release>,
    update_install: Option<UpdateInstall>,
    last_update_check: Option<Instant>,
    pub(crate) update_checking: bool,
    /// Free-account (or Premium-required) switch to Alternate already applied.
    free_alternate_applied: bool,
    pub(crate) show_sign_in: bool,
    pub(crate) show_onboarding: bool,
    initial_web_import: InitialWebImport,
    spotify_web_initialized: bool,
    local_engine_started: bool,
    pending_local_playlist: Option<(u64, Option<usize>, u32)>,
    pub(crate) demo_local_mode: bool,
    /// Local engine started once after `/me` selected the effective mode.
    profile_playback_applied: bool,
    /// One quiet toast while `/me` has not arrived yet.
    loading_account_toasted: bool,
    /// The Winamp window and the skin it wears.
    pub winamp: crate::winamp::WinampState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScrollAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InitialWebImport {
    Unavailable,
    Available,
    Open,
}

/// A trackpad gesture that pauses this long has ended; the next movement
/// picks its axis afresh.
const SCROLL_GESTURE_GAP: Duration = Duration::from_millis(150);

/// How far short Linux trackpad deltas land of what other players scroll.
const TRACKPAD_SCALE: f32 = 1.8;

/// The glide's exponential decay time, in seconds; the speed below which a
/// lift starts no glide; and the speed at which a glide stops, points per
/// second.
const GLIDE_DECAY: f32 = 0.35;
const GLIDE_START: f32 = 120.0;
const GLIDE_STOP: f32 = 40.0;

impl App {
    pub fn new(waker: &Waker, dirs: AppDirs, settings: Settings, options: AppOptions) -> Self {
        let tap = crate::vis::AudioTap::new();
        let eq = crate::eq::shared();
        if let Ok(mut shared) = eq.lock() {
            *shared = eq_settings(&settings);
        }
        let proxy_password = read_proxy_password(&dirs);
        let youtube_cookies = dirs.youtube_cookies_file().is_file();
        let engine_config = engine_config(
            &dirs,
            &settings,
            std::sync::Arc::clone(&tap),
            std::sync::Arc::clone(&eq),
        );
        let backend = Backend::spawn(
            dirs.clone(),
            engine_config,
            settings.web_client_id.clone(),
            waker.clone(),
            settings.playback_backend,
            AlternateConfig::from_settings(&settings),
            match settings::resolve_proxy(&settings, &proxy_password) {
                Ok(proxy) => proxy,
                Err(error) => {
                    log::error!(
                        "the proxy settings are unusable ({error}); connecting without a proxy"
                    );
                    settings::ProxySetting::System
                }
            },
        );
        let wake = waker.clone();
        let media_controls = options
            .media_controls
            .then(|| MediaService::spawn(move || wake.wake()));
        let wake = waker.clone();
        let tray = options
            .tray
            .then(|| TrayService::spawn(move || wake.wake()))
            .flatten();

        let accent = settings.accent;
        let session = SessionState::load(&dirs.session_file());
        let first_page = session
            .last_page
            .as_deref()
            .and_then(Page::decode)
            .filter(|page| match page {
                Page::Settings | Page::Queue => false,
                Page::ImportedPlaylist(id) => {
                    settings.local_playlists.iter().any(|list| list.id == *id)
                }
                _ => true,
            })
            .unwrap_or(Page::Home);

        let mut app = Self {
            dirs,
            settings,
            settings_dirty: false,
            last_settings_save: Instant::now(),
            backend,
            media_controls,
            tray,
            discord: None,
            window_hidden: false,
            hide_intent: false,
            wants_show: false,
            switch_intent: false,
            control_commands: None,
            control_now_playing: None,
            control_devices: None,
            control_devices_stale: true,
            offline: false,
            #[cfg(feature = "demo")]
            demo_fixture: None,
            palette: Palette::dark().with_accent(accent),
            applied_dark: None,
            applied_accent: None,
            auth: AuthStatus::Starting,
            spotify_web: WebSession::SignedOut,
            user: None,
            local_device_id: None,
            local_ready: false,
            local_playback: LocalPlayback::Unavailable,
            local: LocalState::default(),
            remote: None,
            remote_polled_at: Instant::now()
                .checked_sub(REMOTE_POLL_HIDDEN)
                .unwrap_or_else(Instant::now),
            remote_poll_pending: false,
            remote_end_polled_at: None,
            remote_command_at: None,
            remote_poll_seq: 0,
            session_dirty: false,
            last_session_save: Instant::now(),
            zoom_applied: false,
            devices: Vec::new(),
            receivers: Vec::new(),
            activating_receiver: None,
            devices_loading: false,
            devices_fetched_at: None,
            selected_device: None,
            queue: Loadable::NotLoaded,
            queue_revision: 0,
            queue_fetched_at: None,
            library: Library::default(),
            home: HomeData::default(),
            search: SearchState::default(),
            playlist_pages: HashMap::new(),
            liked_rows: None,
            load_generation: 0,
            album_pages: HashMap::new(),
            artist_pages: HashMap::new(),
            show_pages: HashMap::new(),
            track_cache: HashMap::new(),
            track_requests: HashSet::new(),
            history: vec![first_page],
            history_index: 0,
            saved: HashMap::new(),
            saved_pending: HashMap::new(),
            saved_revision: 0,
            saved_revisions: HashMap::new(),
            saved_previous: HashMap::new(),
            accents: HashMap::new(),
            accent_pending: HashSet::new(),
            accent_retry_after: HashMap::new(),
            dialog: None,
            jump: JumpState::default(),
            plays: Vec::new(),
            history_loaded: false,
            history_request_id: 0,
            history_revision: 0,
            history_clear: None,
            stats_period: crate::history::Period::default(),
            stats_cache: None,
            play_clock: None,
            show_queue_panel: session.queue_open.unwrap_or(false),
            show_lyrics_panel: false,
            show_now_playing_panel: session.now_playing_open.unwrap_or(false),
            motion: crate::motion::Motion::default(),
            fullscreen_lyrics: false,
            fullscreen_reached: false,
            lyrics_uri: None,
            lyrics: Loadable::NotLoaded,
            lyrics_deferred: false,
            lyrics_request_id: 0,
            lyrics_following: true,
            lyrics_line_shown: None,
            lyrics_offset_ms: 0,
            show_devices: false,
            toasts: Vec::new(),
            actions: Vec::new(),
            volume_before_mute: None,
            pending_play_keys: Vec::new(),
            pending_play_at: None,
            queued_play: None,
            pending_album: None,
            settings_search: String::new(),
            saved_proxy_password: proxy_password.clone(),
            proxy_password,
            youtube_cookies,
            youtube_cookies_path: String::new(),
            pending_transfer_to: None,
            remote_recheck_at: None,
            seek_preview: None,
            volume_preview: None,
            session_window_size: session.window_size,
            session_window_pos: session.window_pos,
            last_window_size: None,
            last_window_pos: None,
            last_eviction: Instant::now(),
            sign_in_url: None,
            spotify_playlist_import_pending: false,
            spotify_playlist_import: None,
            playlist_link_import: None,
            last_playlist_link_import: None,
            playlist_cover_picker: None,
            spotify_export_picker: None,
            pending_thumbnail_discards: HashSet::new(),
            local_playlist_selected: None,
            local_playlist_revision: 0,
            local_playlist_tracks_revision: 0,
            local_playlist_playback_revision: None,
            local_playlist_error: None,
            spotify_web_playlists: Vec::new(),
            spotify_web_loading: false,
            spotify_web_error: None,
            spotify_web_picker: false,
            local_playlist_matching: HashSet::new(),
            local_playlist_progress: None,
            local_playlist_failed: HashMap::new(),
            local_playlist_metadata_failed: HashMap::new(),
            local_playlist_candidates: HashMap::new(),
            direct_recording_check: None,
            local_playlist_auto_match: VecDeque::new(),
            local_playlist_details_dirty: false,
            pending_remote_position: None,
            pending_remote_volume: None,
            pending_local_volume: None,
            optimistic_playing: None,
            intent_track: None,
            played_row: None,
            shuffle_wanted: session.shuffle_on,
            repeat_wanted: RepeatMode::from_api(&session.repeat),
            keeping_awake: false,
            shuffle_set_at: None,
            unavailable_at: Vec::new(),
            last_unavailable_reconnect: None,
            assumed_context: None,
            last_now_playing_uri: None,
            playlist_busy: false,
            quit_requested: false,
            scroll_lock: None,
            scroll_from_trackpad: false,
            scroll_history: egui::util::History::new(2..16, 0.1),
            scroll_accum: egui::Vec2::ZERO,
            glide: None,
            scroll_last_event: None,
            table_sorts: session
                .sorts
                .iter()
                .filter_map(|(page, sort)| Some((Page::decode(page)?, *sort)))
                .collect(),
            user_names: HashMap::new(),
            user_names_revision: crate::model::next_view_revision(),
            recent_contexts: session.recent_contexts.clone(),
            resume_context: session.last_context.clone(),
            resume_track: session.last_track.clone(),
            resume_position_ms: session.last_position_ms,
            update: None,
            update_install: None,
            last_update_check: None,
            update_checking: false,
            free_alternate_applied: false,
            show_sign_in: false,
            show_onboarding: false,
            initial_web_import: InitialWebImport::Unavailable,
            spotify_web_initialized: false,
            local_engine_started: false,
            pending_local_playlist: None,
            demo_local_mode: false,
            profile_playback_applied: false,
            loading_account_toasted: false,
            winamp: crate::winamp::WinampState::new(session.winamp_pos, tap, eq),
        };
        app.local.volume = app.settings.volume;
        app
    }

    /// Watches the queue control clients fill and keeps the snapshots they
    /// read -- now playing, and the device list -- fresh.
    pub fn set_remote_control(&mut self, guard: &crate::single_instance::Guard) {
        self.control_commands = Some(guard.commands());
        self.control_now_playing = Some(guard.now_playing_slot());
        self.control_devices = Some(guard.devices_slot());
    }

    /// Per-window setup: fonts, icons, loaders, theme. Called every time a
    /// window is (re)created around this long-lived application state.
    pub fn attach(&mut self, ctx: &egui::Context) {
        theme::install(ctx);
        ctx.add_bytes_loader(std::sync::Arc::new(self.backend.art().clone()));
        ctx.set_theme(match self.settings.theme {
            ThemeChoice::Dark => egui::ThemePreference::Dark,
            ThemeChoice::Light => egui::ThemePreference::Light,
            ThemeChoice::System => egui::ThemePreference::System,
        });
        self.applied_dark = None;
        self.zoom_applied = false;
        self.winamp.forget_textures();
        self.window_hidden = false;
        self.hide_intent = false;
        self.wants_show = false;
        self.switch_intent = false;
        if let Some(tray) = &mut self.tray {
            tray.attach();
        }
        if self.settings.winamp_window {
            // The mini player sizes itself; the big window's geometry
            // waits here for its return.
            return;
        }
        if let Some(size) = self.session_window_size.take() {
            // Clamp to a sane range so a stale session never creates an
            // unusable window; the OS will further clamp to the monitor.
            if (400.0..=3000.0).contains(&size[0]) && (300.0..=2000.0).contains(&size[1]) {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                    size[0], size[1],
                )));
            }
        }
        if let Some(pos) = self.session_window_pos.take() {
            // On Wayland this is a no-op. Validate against a large virtual
            // desktop so a window that was on a now-disconnected monitor
            // doesn't open off-screen.
            if (-1000.0..=5000.0).contains(&pos[0]) && (-1000.0..=5000.0).contains(&pos[1]) {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                    pos[0], pos[1],
                )));
            }
        }
        // egui's consensus wheel speed is 40 points per line, about a third
        // of what every other player scrolls per notch; trackpads report
        // pixels and are unaffected (#32).
        ctx.options_mut(|options| options.input_options.line_scroll_speed = 120.0);
    }

    /// The window is gone but the process stays: audio, the tray, and the
    /// media controls keep running until Show or Quit.
    pub fn window_gone(&mut self) {
        // The Winamp window went with it; it comes back where it was.
        self.winamp.remember_position();
        self.winamp.forget_textures();
        self.window_hidden = true;
        self.hide_intent = false;
        self.wants_show = false;
        if let Some(tray) = &mut self.tray {
            tray.hidden();
        }
    }

    /// Whether closing the window keeps the app in the tray rather than
    /// quitting.
    pub fn hides_to_tray(&self) -> bool {
        self.tray.is_some() && self.settings.keep_playing_in_background
    }

    // ---- derived state -----------------------------------------------------

    pub fn page(&self) -> &Page {
        &self.history[self.history_index]
    }

    pub fn local_mode(&self) -> bool {
        self.demo_local_mode || !self.is_connected() || self.user.is_none()
    }

    pub fn enable_initial_web_import(&mut self) {
        self.initial_web_import = InitialWebImport::Available;
    }

    pub(crate) fn initial_web_import_visible(&self) -> bool {
        self.initial_web_import == InitialWebImport::Open
    }

    pub(crate) fn can_start_spotify_web_sign_in(&self) -> bool {
        !self.initial_web_import_visible() || self.spotify_web_initialized
    }

    pub fn sign_in_visible(&self) -> bool {
        self.show_onboarding
            || (self.local_mode() && (self.show_sign_in || self.spotify_playlist_import_pending))
    }

    fn settle_local_mode(&mut self) {
        if self.local_engine_started
            || self.offline
            || self.settings.local_playlists.is_empty()
            || !matches!(self.auth, AuthStatus::SignedOut | AuthStatus::Failed(_))
        {
            return;
        }
        self.start_signed_out_audio();
    }

    fn start_signed_out_audio(&mut self) {
        self.local_engine_started = true;
        self.local_playback = LocalPlayback::Connecting;
        self.clear_remote_control_state();
        self.backend.send(Command::RestartEngine {
            config: engine_config(
                &self.dirs,
                &self.settings,
                std::sync::Arc::clone(&self.winamp.tap),
                std::sync::Arc::clone(&self.winamp.eq),
            ),
            mode: PlaybackBackend::Alternate,
            alternate: AlternateConfig::from_settings(&self.settings),
        });
    }

    pub fn is_connected(&self) -> bool {
        matches!(self.auth, AuthStatus::Connected { .. })
    }

    pub fn user_id(&self) -> Option<&str> {
        self.user.as_ref().map(|user| user.id.as_str())
    }

    pub fn is_saved(&self, uri: &str) -> Option<bool> {
        self.saved.get(uri).copied()
    }

    pub fn in_library(&self, uri: &str) -> bool {
        self.is_saved(uri) == Some(true) || self.in_owned_playlist(uri)
    }

    fn in_owned_playlist(&self, uri: &str) -> bool {
        let Some(user_id) = self.user_id() else {
            return false;
        };
        let owned: std::collections::HashSet<&str> = self
            .library
            .playlists
            .get()
            .map(|playlists| {
                playlists
                    .iter()
                    .filter(|playlist| playlist.owned_by(user_id))
                    .map(|playlist| playlist.id.as_str())
                    .collect()
            })
            .unwrap_or_default();
        self.playlist_pages.iter().any(|(id, page)| {
            let owned = owned.contains(id.as_str())
                || page
                    .playlist
                    .get()
                    .is_some_and(|playlist| playlist.owned_by(user_id));
            owned
                && page.items.items.iter().any(|item| {
                    item.playable()
                        .is_some_and(|playable| playable.uri() == uri)
                })
        })
    }

    fn remote_fresh(&self) -> Option<&RemoteSnapshot> {
        self.remote
            .as_ref()
            .filter(|remote| remote.received_at.elapsed() < REMOTE_FRESH)
    }

    fn remote_reports_this_device(&self, remote: &RemoteSnapshot) -> bool {
        self.local_device_id.is_some()
            && remote
                .state
                .device
                .as_ref()
                .and_then(|device| device.id.as_deref())
                == self.local_device_id.as_deref()
    }

    fn playback_item_uri(&self) -> Option<&str> {
        if self.local.is_active() {
            return self.local.track.as_ref().map(|track| track.uri.as_str());
        }
        let remote = self.remote_fresh()?;
        if self.remote_reports_this_device(remote) {
            return None;
        }
        remote.state.item.as_ref().map(|item| item.uri())
    }

    fn playback_is_playing(&self) -> bool {
        if self.local.is_active() {
            return self.local.playback == Playback::Playing;
        }
        let Some(remote) = self.remote_fresh() else {
            return false;
        };
        if self.remote_reports_this_device(remote) {
            return false;
        }
        remote.state.item.is_some() && remote.state.is_playing
    }

    pub fn is_free_account(&self) -> bool {
        is_free_spotify_product(self.user.as_ref().and_then(|user| user.product.as_deref()))
    }

    pub fn is_confirmed_premium(&self) -> bool {
        is_confirmed_premium_product(self.user.as_ref().and_then(|user| user.product.as_deref()))
    }

    pub fn alternate_local(&self) -> bool {
        (self.local_mode() && self.local_engine_started)
            || uses_local_transport(
                self.settings.playback_backend,
                self.user.as_ref().and_then(|user| user.product.as_deref()),
                &self.local_playback,
                self.user.is_some(),
            )
    }

    pub(crate) fn demo_local_interaction(&self) -> bool {
        #[cfg(any(test, feature = "demo"))]
        {
            crate::demo::local_interaction(self)
        }
        #[cfg(not(any(test, feature = "demo")))]
        {
            false
        }
    }

    pub fn alternate_queue_revision(&self) -> Option<u64> {
        self.alternate_local().then_some(self.queue_revision)
    }

    fn edit_queue_row(&mut self, revision: u64, index: u32, uri: String, move_next: bool) {
        let position = index as usize;
        if revision == 0
            || self.alternate_queue_revision() != Some(revision)
            || self.local.queue_revision != revision
            || !matches!(self.local_playback, LocalPlayback::AlternateReady { .. })
            || !self
                .local
                .queue
                .get(position)
                .is_some_and(|track| track.uri == uri)
            || !self
                .queue
                .get()
                .and_then(|queue| queue.queue.get(position))
                .is_some_and(|item| item.uri() == uri)
        {
            return;
        }
        #[cfg(any(test, feature = "demo"))]
        if crate::demo::local_interaction(self) {
            if !move_next || position > 0 {
                let mut state = self.local.clone();
                let track = state.queue.remove(position);
                if move_next {
                    state.queue.insert(0, track);
                }
                state.queue_revision = crate::model::next_view_revision();
                self.handle_local(state);
            }
            return;
        }
        let command = if move_next {
            PlayerCommand::MoveQueueRowNext {
                revision,
                index,
                uri,
            }
        } else {
            PlayerCommand::RemoveQueueRow {
                revision,
                index,
                uri,
            }
        };
        self.backend.player(command);
    }

    fn allows_spotify_player_api(&self) -> bool {
        self.is_connected() && self.is_confirmed_premium() && !self.alternate_local()
    }

    /// Local Alternate, or a loaded profile that can legally use player APIs.
    pub fn transport_ready(&self) -> bool {
        self.alternate_local() || self.user.is_some()
    }

    /// Where playback commands go: this computer's player or a remote device.
    pub fn target(&self) -> Target {
        if self.alternate_local() || self.user.is_none() {
            return Target::Local;
        }
        if self.local_ready && self.local.is_active() {
            return Target::Local;
        }
        if let Some(selected) = &self.selected_device
            && Some(selected.as_str()) != self.local_device_id.as_deref()
        {
            return Target::Remote(Some(selected.clone()));
        }
        if let Some(remote) = self.remote_fresh() {
            let device = remote.state.device.as_ref();
            let is_local = device
                .and_then(|device| device.id.as_deref())
                .is_some_and(|id| Some(id) == self.local_device_id.as_deref());
            if !is_local && (remote.state.is_playing || remote.state.item.is_some()) {
                return Target::Remote(device.and_then(|device| device.id.clone()));
            }
        }
        if self.local_ready {
            Target::Local
        } else {
            Target::Remote(None)
        }
    }

    /// The context playing as the interface should show it: the one just
    /// asked for until Spotify's state confirms it, then Spotify's own.
    pub fn playing_context_uri_str(&self) -> Option<&str> {
        let remote = self
            .remote
            .as_ref()
            .and_then(|remote| remote.state.context.as_ref())
            .map(|context| context.uri.as_str());
        if let Some(assumed) = &self.assumed_context {
            let held = assumed.at.elapsed() < ASSUMED_CONTEXT_HOLD;
            // A view of a context plays as plain tracks, so no state will
            // ever name the context: the assumption stands while nothing
            // names another one and something is believed to be playing.
            let contradicted = remote.is_some_and(|uri| uri != assumed.uri);
            let local_playlist =
                assumed.uri.starts_with("local:playlist:") && self.local.is_active();
            if held || local_playlist || (!contradicted && self.believed_playing()) {
                return Some(assumed.uri.as_str());
            }
        }
        remote
    }

    pub fn playing_context_uri(&self) -> Option<String> {
        self.playing_context_uri_str().map(str::to_string)
    }

    /// The track the interface should mark as current: the one a click
    /// just asked for, until a report names it or the moment passes.
    pub fn current_track_uri_str(&self) -> Option<&str> {
        if let Some((uri, at)) = &self.intent_track
            && at.elapsed() < PLAYBACK_HOLD
        {
            return Some(uri.as_str());
        }
        self.playback_item_uri()
    }

    pub fn current_track_uri(&self) -> Option<String> {
        self.current_track_uri_str().map(str::to_string)
    }

    pub fn row_is_played_copy(&self, context: &RowContext, index: usize, uri: &str) -> bool {
        if matches!(context, RowContext::AlternateQueue { current: false, .. }) {
            return false;
        }
        let Some(played) = self.played_row.as_ref().filter(|played| played.uri == uri) else {
            return true;
        };
        let applies = match context {
            RowContext::Context {
                uri: context_uri, ..
            } => {
                !played.view
                    && played.context == *context_uri
                    && self.playlist_row_holds(context_uri, played.index, uri) != Some(false)
            }
            RowContext::View {
                uris, context_uri, ..
            } => {
                played.view
                    && played.context == *context_uri
                    && uris
                        .get(played.index as usize)
                        .is_some_and(|held| held == uri)
            }
            RowContext::Uris(_) | RowContext::AlternateQueue { .. } => false,
        };
        !applies || played.index as usize == index
    }

    fn playlist_row(&self, context_uri: &str, position: u32) -> Option<&PlaylistItem> {
        let id = context_uri.strip_prefix("spotify:playlist:")?;
        self.playlist_pages
            .get(id)?
            .items
            .items
            .get(position as usize)
    }

    fn playlist_row_holds(&self, context_uri: &str, position: u32, uri: &str) -> Option<bool> {
        let row = self.playlist_row(context_uri, position)?;
        Some(row.playable().is_some_and(|item| item.uri() == uri))
    }

    fn repeated_row_position(&self, context_uri: &str, uri: &str, index: u32) -> Option<u32> {
        if self.alternate_local() {
            return None;
        }
        let id = context_uri.strip_prefix("spotify:playlist:")?;
        let list = &self.playlist_pages.get(id)?.items;
        if list.dropped_any() {
            return None;
        }
        let rows = &list.items;
        let row = rows.get(index as usize)?;
        let holds = |row: &PlaylistItem| row.playable().is_some_and(|item| item.uri() == uri);
        let counted = |row: &PlaylistItem| {
            !row.is_local
                && row.playable().is_some_and(|item| {
                    !item.uri().is_empty()
                        && !matches!(item, PlayableItem::Track(track) if track.is_local)
                })
        };
        let repeated = rows.iter().filter(|row| holds(row)).count() > 1;
        (holds(row) && repeated && rows[..index as usize].iter().all(counted)).then_some(index)
    }

    fn playlist_track_at(&self, context_uri: &str, position: u32) -> Option<String> {
        let row = self.playlist_row(context_uri, position)?;
        let item = row.playable()?;
        (!row.is_local
            && !item.uri().is_empty()
            && !matches!(item, PlayableItem::Track(track)
                if track.is_local || track.is_playable == Some(false)))
        .then(|| item.uri().to_string())
    }

    /// Whether `uri` is the context being played, or paused in, now.
    pub fn is_current_context(&self, uri: &str) -> bool {
        self.playing_context_uri()
            .is_some_and(|playing| util::same_context(&playing, uri))
    }

    /// Whether something plays, as the interface should show it: what it
    /// just asked for, before any state reports back.
    pub fn believed_playing(&self) -> bool {
        if let Some((playing, at)) = self.optimistic_playing
            && at.elapsed() < PLAYBACK_HOLD
        {
            return playing;
        }
        self.playback_is_playing()
    }

    pub fn playing_context_shuffle(&self) -> bool {
        self.shuffle_wanted
    }

    pub fn wanted_repeat(&self) -> RepeatMode {
        self.repeat_wanted
    }

    /// The playing thing as a playable item, for menus that act on it:
    /// the cached full track when known, a minimal one otherwise.
    pub fn now_playing_item(&self) -> Option<PlayableItem> {
        let now = self.now_playing()?;
        if now.is_episode {
            return None;
        }
        if let Some(track) = now.id.as_deref().and_then(|id| self.track_cache.get(id)) {
            return Some(PlayableItem::Track(track.clone()));
        }
        Some(PlayableItem::Track(Track {
            id: now.id.clone(),
            uri: now.uri.clone(),
            name: now.title.clone(),
            artists: now.artists.clone(),
            duration_ms: now.duration_ms,
            ..Track::default()
        }))
    }

    pub(crate) fn playback_recording_url(
        &self,
        uri: &str,
        queued: Option<(u64, usize)>,
    ) -> Option<String> {
        uri.strip_prefix("oxidify:local:")?;
        let track = match queued {
            Some((revision, index)) => {
                if self.alternate_queue_revision() != Some(revision)
                    || self.local.queue_revision != revision
                {
                    return None;
                }
                self.local.queue.get(index)?
            }
            None if self.local.is_active() => self.local.track.as_ref()?,
            None => return None,
        };
        if track.uri != uri {
            return None;
        }
        let resolved = queued
            .is_none()
            .then_some(self.local.resolved_video_id.as_deref())
            .flatten();
        resolved
            .into_iter()
            .chain(track.video_id.as_deref())
            .chain(crate::local_playlists::embedded_local_video_id(uri))
            .find_map(crate::local_playlists::youtube_music_url)
    }

    pub fn now_playing(&self) -> Option<NowPlaying> {
        if self.local.is_active() {
            let track = self.local.track.as_ref()?;
            let id = track
                .uri
                .strip_prefix("spotify:track:")
                .filter(|id| crate::local_playlists::valid_spotify_id(id));
            let cached = id.and_then(|id| self.track_cache.get(id));
            let artists = cached
                .map(|cached| cached.artists.clone())
                .unwrap_or_else(|| {
                    track
                        .artists
                        .iter()
                        .map(|name| ArtistRef {
                            id: None,
                            name: name.clone(),
                            uri: None,
                        })
                        .collect()
                });
            let playing = match self.optimistic_playing {
                Some((playing, at)) if at.elapsed() < PLAYBACK_HOLD => playing,
                _ => self.local.playback == Playback::Playing,
            };
            let art_url = track
                .art_url
                .as_deref()
                .filter(|url| !url.is_empty())
                .or_else(|| {
                    cached
                        .and_then(|track| track.image(640))
                        .filter(|url| !url.is_empty())
                })
                .or_else(|| track.art_small_url.as_deref().filter(|url| !url.is_empty()))
                .map(str::to_owned)
                .or_else(|| {
                    self.local
                        .resolved_video_id
                        .as_deref()
                        .and_then(crate::images::youtube_thumbnail_url)
                });
            return Some(NowPlaying {
                local: true,
                device_name: None,
                device_kind: None,
                uri: track.uri.clone(),
                id: id.map(str::to_owned),
                title: track.title.clone(),
                subtitle: track.artist_names(),
                artists,
                album_name: track.album.clone(),
                album_id: cached
                    .and_then(|cached| cached.album.as_ref())
                    .map(|album| album.id.clone()),
                show_id: None,
                art_small: track
                    .art_small_url
                    .as_deref()
                    .filter(|url| !url.is_empty())
                    .map(str::to_owned)
                    .or_else(|| art_url.clone()),
                art_url,
                duration_ms: track.duration_ms,
                position_ms: self.local.position_now(),
                playing,
                loading: self.local.playback == Playback::Loading || self.local.loading,
                shuffle: self.shuffle_wanted,
                repeat: self.local.repeat,
                volume_percent: volume_to_percent(self.local.volume),
                can_control: true,
                can_set_volume: true,
                is_episode: track.is_episode,
                source_label: self.local.source_label.clone(),
            });
        }
        let remote = self.remote_fresh()?;
        // When the snapshot names this very computer as its device, the
        // local engine is the truth, and it just said it has nothing: a
        // poll from before a stop must not say otherwise.
        if self.remote_reports_this_device(remote) {
            return None;
        }
        let item = remote.state.item.as_ref()?;
        let device = remote.state.device.as_ref();
        let playing = match self.optimistic_playing {
            Some((playing, at)) if at.elapsed() < PLAYBACK_HOLD => playing,
            _ => remote.state.is_playing,
        };
        let position = match self.pending_remote_position {
            Some((position, at)) if at.elapsed() < OPTIMISTIC_HOLD => position,
            _ => {
                let base = remote.state.progress_ms.unwrap_or(0);
                if remote.state.is_playing {
                    (base as u64 + remote.received_at.elapsed().as_millis() as u64)
                        .min(item.duration_ms() as u64) as u32
                } else {
                    base
                }
            }
        };
        let volume = match self.pending_remote_volume {
            Some((volume, at)) if at.elapsed() < OPTIMISTIC_HOLD => volume,
            _ => device
                .and_then(|device| device.volume_percent)
                .unwrap_or(50),
        };
        let (artists, album_name, album_id, show_id, is_episode) = match item {
            PlayableItem::Track(track) => (
                track.artists.clone(),
                track
                    .album
                    .as_ref()
                    .map(|album| album.name.clone())
                    .unwrap_or_default(),
                track.album.as_ref().map(|album| album.id.clone()),
                None,
                false,
            ),
            PlayableItem::Episode(episode) => (
                Vec::new(),
                episode
                    .show
                    .as_ref()
                    .map(|show| show.name.clone())
                    .unwrap_or_default(),
                None,
                episode.show.as_ref().map(|show| show.id.clone()),
                true,
            ),
        };
        Some(NowPlaying {
            local: false,
            device_name: device.map(|device| device.name.clone()),
            device_kind: device.map(|device| device.kind.clone()),
            uri: item.uri().to_string(),
            id: item.id().map(str::to_string),
            title: item.name().to_string(),
            subtitle: item.subtitle(),
            artists,
            album_name,
            album_id,
            show_id,
            art_url: item.image(640).map(str::to_string),
            art_small: item.image(64).map(str::to_string),
            duration_ms: item.duration_ms(),
            position_ms: position,
            playing,
            loading: false,
            shuffle: self.shuffle_wanted,
            repeat: RepeatMode::from_api(&remote.state.repeat_state),
            volume_percent: volume,
            can_control: device.is_none_or(|device| !device.is_restricted),
            can_set_volume: device.is_none_or(|device| {
                !device.is_restricted && device.supports_volume != Some(false)
            }),
            is_episode,
            source_label: None,
        })
    }

    /// A saved episode position must not rewind the same episode on the
    /// chosen device, but choosing another device still needs a play request.
    fn episode_is_at_target(&self, uri: &str) -> bool {
        self.now_playing().is_some_and(|now| {
            now.uri == uri
                && match (self.target(), now.local) {
                    (Target::Local, true) => true,
                    (Target::Remote(id), false) => self
                        .remote_fresh()
                        .and_then(|remote| remote.state.device.as_ref())
                        .is_some_and(|device| id.is_none() || device.id == id),
                    _ => false,
                }
        })
    }

    /// The play request for `key` (a context or track URI) is still waiting
    /// for Spotify to react.
    pub fn play_pending(&self, key: &str) -> bool {
        self.pending_fresh() && self.pending_play_keys.iter().any(|k| k == key)
    }

    pub fn set_user_name(&mut self, id: String, name: Option<String>) {
        if name.is_none() && self.user_names.get(&id).is_some_and(Option::is_some) {
            return;
        }
        if self.user_names.get(&id) != Some(&name) {
            self.user_names.insert(id, name);
            self.user_names_revision = crate::model::next_view_revision();
        }
    }

    pub fn any_play_pending(&self) -> bool {
        self.pending_fresh() && !self.pending_play_keys.is_empty()
    }

    fn pending_fresh(&self) -> bool {
        // A request queued behind a connecting engine stays pending for as
        // long as the engine may take; an ordinary request times out fast.
        self.queued_play.is_some()
            || self
                .pending_play_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(8))
    }

    fn set_play_pending(&mut self, keys: Vec<String>) {
        self.pending_play_keys = keys;
        self.pending_play_at = Some(Instant::now());
    }

    fn clear_play_pending(&mut self) {
        self.pending_play_keys.clear();
        self.pending_play_at = None;
    }

    /// The colour to tint the interface with, from the playing art.
    pub fn now_playing_tint(&self) -> Option<Color32> {
        if !self.settings.accent_from_art {
            return None;
        }
        let now = self.now_playing()?;
        let url = now.art_small.or(now.art_url)?;
        self.accents.get(&url).copied()
    }

    pub fn tint_for(&mut self, url: Option<&str>) -> Option<Color32> {
        let url = url?;
        if let Some(color) = self.accents.get(url) {
            return Some(*color);
        }
        self.accent_retry_after
            .retain(|_, until| *until > Instant::now());
        if self.accent_retry_after.contains_key(url) {
            return None;
        }
        if self.accent_pending.insert(url.to_string()) {
            self.backend.send(Command::Accent {
                url: url.to_string(),
            });
        }
        None
    }

    fn check_for_updates(&mut self, manual: bool) {
        if !self.can_check_for_updates() {
            return;
        }
        self.update_checking = true;
        self.last_update_check = Some(Instant::now());
        self.backend.send(Command::CheckForUpdates { manual });
    }

    pub(crate) fn can_check_for_updates(&self) -> bool {
        !self.update_checking && !self.offline && self.update_install.is_none()
    }

    fn finish_update_check(&mut self, manual: bool, result: Result<Option<Release>, String>) {
        self.update_checking = false;
        if self.update_install.is_some() {
            return;
        }
        match result {
            Ok(Some(notice)) => {
                if manual || self.update.as_ref() != Some(&notice) {
                    self.toast(format!("Oxidify {} is available", notice.version));
                }
                self.update = Some(notice);
            }
            Ok(None) => {
                self.update = None;
                if manual {
                    self.toast("Oxidify is up to date");
                }
            }
            Err(error) if manual => {
                self.toast_error(format!("Couldn't check for updates: {error}"))
            }
            Err(error) => log::debug!("could not check for updates: {error}"),
        }
    }

    pub(crate) fn update_status(&self) -> Option<UpdateStatus> {
        let release = self.update.as_ref()?;
        Some(match &self.update_install {
            Some(UpdateInstall::Downloading(_)) => UpdateStatus::Downloading,
            Some(UpdateInstall::Ready(_)) => UpdateStatus::Ready,
            #[cfg(feature = "demo")]
            Some(UpdateInstall::Demo(status)) => *status,
            None if release.asset.is_some() => UpdateStatus::Available,
            None => UpdateStatus::Manual,
        })
    }

    #[cfg(feature = "demo")]
    pub(crate) fn show_demo_update(&mut self, status: UpdateStatus) {
        self.update = Some(Release {
            version: "1.0.0".into(),
            url: "https://github.com/Master0fFate/oxidify/releases/latest".into(),
            asset: Some(crate::updates::Asset::demo()),
        });
        self.update_install = Some(UpdateInstall::Demo(status));
    }

    fn download_update(&mut self, ctx: &egui::Context) {
        let Some(release) = self.update.as_ref() else {
            return;
        };
        if release.asset.is_none() {
            ctx.open_url(egui::OpenUrl::new_tab(release.url.clone()));
        } else if !self.offline && self.update_install.is_none() {
            let (finished, download) = oneshot::channel();
            self.backend.send(Command::DownloadUpdate {
                release: Box::new(release.clone()),
                finished,
            });
            self.update_install = Some(UpdateInstall::Downloading(download));
        }
    }

    fn finish_update_download(&mut self) {
        let Some(UpdateInstall::Downloading(download)) = self.update_install.as_mut() else {
            return;
        };
        match download.try_recv() {
            Ok(Ok(prepared)) => {
                self.update_install = Some(UpdateInstall::Ready(prepared));
                self.toast("Update ready. Quit Oxidify to install it.");
            }
            Ok(Err(error)) => {
                self.update_install = None;
                self.toast_error(format!("Couldn't download the update: {error}"));
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                self.update_install = None;
                self.toast_error("Couldn't download the update. Try again.");
            }
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
    }

    // ---- frame ---------------------------------------------------------------

    fn handle_events(&mut self, ctx: &egui::Context) {
        let epoch = self.backend.session_epoch();
        for event in self.backend.poll() {
            if self.backend.session_epoch() != epoch {
                break;
            }
            if self.offline && !matches!(&event, Event::Accent { .. }) {
                continue;
            }
            match event {
                Event::Auth(status) => self.handle_auth(status),
                Event::SpotifyWebSession(session) => {
                    self.spotify_web_initialized = true;
                    let same_account = matches!(
                        (&self.spotify_web, &session),
                        (WebSession::SignedIn { id: current, .. }, WebSession::SignedIn { id, .. }) if current == id
                    );
                    if !same_account {
                        self.cancel_spotify_web_import();
                        self.spotify_web_playlists.clear();
                        self.spotify_web_loading = false;
                        self.spotify_web_error = None;
                    }
                    self.spotify_web = session;
                }
                Event::SpotifyWebLibrary { account_id, result } => {
                    if !matches!(&self.spotify_web, WebSession::SignedIn { id, .. } if *id == account_id)
                    {
                        continue;
                    }
                    self.spotify_web_loading = false;
                    match result {
                        Ok(playlists) => {
                            self.spotify_web_error = None;
                            self.spotify_web_playlists = playlists;
                        }
                        Err(error) => {
                            self.spotify_web_playlists.clear();
                            self.spotify_web_error = Some(error);
                        }
                    }
                }
                Event::SpotifyWebPlaylistImport {
                    id,
                    request,
                    result,
                } => self.finish_spotify_web_playlist_import(&id, request, result),
                Event::YouTubePlaylistImport {
                    request,
                    id,
                    result,
                } => {
                    self.finish_youtube_playlist_import(request, id, result);
                }
                Event::Playback(status) => self.handle_playback(status),
                Event::Receivers(receivers) => self.receivers = receivers,
                Event::ReceiverActivated { name, result } => {
                    self.activating_receiver = None;
                    match result {
                        Ok(()) => {
                            self.toast(format!("{name} is ready"));
                            // It takes a moment to appear in the device list.
                            self.pending_transfer_to = Some((name, Instant::now()));
                            self.devices_fetched_at = None;
                            self.refresh_devices();
                        }
                        Err(error) => self.toast_error(format!("{name}: {error}")),
                    }
                }
                Event::Local(state) => self.handle_local(*state),
                Event::Api(response) => self.handle_api(*response),
                Event::TopSongsCache {
                    account_id,
                    generation,
                    tracks,
                } => self.adopt_top_songs_cache(&account_id, generation, tracks),
                Event::Accent { url, color } => {
                    self.accent_pending.remove(&url);
                    if let Some(color) = color {
                        self.accent_retry_after.remove(&url);
                        let tint = self.palette.tint_from_art(color);
                        self.accents.insert(url, tint);
                    } else {
                        if self.accent_retry_after.len() >= 256
                            && let Some(oldest) = self
                                .accent_retry_after
                                .iter()
                                .min_by_key(|(_, until)| *until)
                                .map(|(url, _)| url.clone())
                        {
                            self.accent_retry_after.remove(&oldest);
                        }
                        let delay = Duration::from_secs(120);
                        self.accent_retry_after.insert(url, Instant::now() + delay);
                        ctx.request_repaint_after(delay);
                    }
                }
                Event::Error(message) => self.toast_error(message),
                Event::Lyrics { id, uri, result } => {
                    if id == self.lyrics_request_id
                        && !self.lyrics_deferred
                        && self.lyrics_uri.as_deref() == Some(uri.as_str())
                    {
                        self.lyrics = match result {
                            Ok(found) => Loadable::Loaded(found),
                            Err(error) => Loadable::Failed(error),
                        };
                    }
                }
                Event::PlaylistCache {
                    account_id,
                    id,
                    generation,
                    snapshot,
                    items,
                } => {
                    self.adopt_playlist_cache(&account_id, &id, generation, snapshot, items);
                }
                Event::YoutubeCookies(result) => match result {
                    Ok(Some(count)) => {
                        self.youtube_cookies = true;
                        self.youtube_cookies_path.clear();
                        self.toast(if count == 1 {
                            "Added 1 YouTube cookie".to_string()
                        } else {
                            format!("Added {count} YouTube cookies")
                        });
                    }
                    Ok(None) => {
                        self.youtube_cookies = false;
                        self.toast("Removed the YouTube cookies");
                    }
                    Err(error) => self.toast_error(error),
                },
                Event::ArtCacheCleared(result) => match result {
                    Ok(bytes) => {
                        ctx.forget_all_images();
                        self.toast(format!(
                            "Cleared {:.1} MB of artwork",
                            bytes as f64 / 1_048_576.0
                        ));
                    }
                    Err(error) => self.toast_error(format!("Couldn't clear artwork: {error}")),
                },
                Event::LibraryCacheCleared(result) => match result {
                    Ok(bytes) => self.toast(format!(
                        "Cleared {:.1} MB of library cache",
                        bytes as f64 / 1_048_576.0
                    )),
                    Err(error) => {
                        self.toast_error(format!("Couldn't clear library cache: {error}"))
                    }
                },
                Event::LibraryCache {
                    account_id,
                    playlists,
                } => self.adopt_library_cache(&account_id, playlists),
                Event::LikedCache { account_id, items } => {
                    self.adopt_liked_cache(&account_id, items)
                }
                Event::History {
                    account_id,
                    request_id,
                    revision,
                    records,
                } => {
                    if self.user_id() == Some(account_id.as_str())
                        && request_id == self.history_request_id
                        && revision == self.history_revision
                        && self.history_clear.is_none()
                    {
                        self.plays = records;
                        self.history_loaded = true;
                        self.stats_cache = None;
                    }
                }
                Event::HistoryCleared {
                    account_id,
                    revision,
                    result,
                } => {
                    if self.user_id() == Some(account_id.as_str())
                        && self
                            .history_clear
                            .is_some_and(|(pending, _)| pending == revision)
                    {
                        let (_, count) = self.history_clear.take().unwrap();
                        match result {
                            Ok(()) => {
                                self.plays.drain(..count.min(self.plays.len()));
                                self.stats_cache = None;
                                self.toast("Listening history cleared");
                            }
                            Err(error) => self
                                .toast_error(format!("Couldn't clear listening history: {error}")),
                        }
                        if !self.history_loaded {
                            self.load_history();
                        }
                    }
                }
                Event::UserName { id, name } => {
                    self.set_user_name(id, name);
                }
                Event::LocalPlaylistTrackDetails {
                    playlist,
                    rows,
                    details,
                } => {
                    if self.local_playlist_matching.contains(&playlist)
                        && let Some(index) = self.local_playlist_index(playlist)
                    {
                        let tracks = &mut self.settings.local_playlists[index].tracks;
                        for row in rows {
                            if let Some(track) = tracks.get_mut(row) {
                                track.apply_metadata(&details);
                            }
                        }
                        self.local_playlist_details_dirty = true;
                        self.mark_settings_dirty();
                    }
                }
                Event::LocalPlaylistRecordingChecked { request, result } => {
                    if let Some(check) = self
                        .direct_recording_check
                        .as_mut()
                        .filter(|check| check.request == request)
                    {
                        check.result = Some(result);
                    }
                }
                Event::LocalPlaylistMatchesProgress {
                    playlist,
                    retrying,
                    done,
                    total,
                } => {
                    if self.local_playlist_matching.contains(&playlist) {
                        self.local_playlist_progress = Some((done, total, retrying));
                    }
                }
                Event::LocalPlaylistMatches { playlist, tracks } => {
                    if self.local_playlist_matching.contains(&playlist) {
                        self.finish_local_playlist_matching(playlist, tracks);
                        self.start_next_local_playlist_auto_match();
                    }
                }
                Event::UpdateChecked { manual, result } => {
                    self.finish_update_check(manual, result);
                }
            }
        }
    }

    fn adopt_top_songs_cache(&mut self, account_id: &str, generation: u64, tracks: Vec<Track>) {
        if self.user_id() != Some(account_id)
            || generation != self.home.top_songs_generation
            || !self.home.top_songs_loading
            || self.home.top_songs.get().is_some()
        {
            return;
        }
        self.home.top_songs = Loadable::Loaded(tracks);
        self.home.top_songs_revision = crate::model::next_view_revision();
    }

    fn handle_auth(&mut self, status: AuthStatus) {
        // The status is taken on first, so that loading the current page
        // below sees the connection it needs.
        let was_connected = matches!(self.auth, AuthStatus::Connected { .. });
        self.auth = status;
        match &self.auth {
            AuthStatus::Connected { .. } => {
                self.sign_in_url = None;
                self.show_sign_in = false;
                self.show_onboarding = false;
                self.initial_web_import = InitialWebImport::Unavailable;
                self.reset_data();
                self.ensure_loaded(self.page().clone());
                self.load_playlists();
            }
            AuthStatus::WaitingForBrowser { url } => self.sign_in_url = Some(url.clone()),
            AuthStatus::SignedOut => {
                self.sign_in_url = None;
                self.user = None;
                self.free_alternate_applied = false;
                self.profile_playback_applied = false;
                self.local_engine_started = false;
                self.pending_local_playlist = None;
                self.loading_account_toasted = false;
                self.local = LocalState::default();
                self.sync_keep_awake();
                self.local_ready = false;
                self.local_device_id = None;
                self.local_playback = LocalPlayback::Unavailable;
                self.remote = None;
                self.plays.clear();
                self.history_loaded = false;
                self.history_request_id = 0;
                self.history_revision = 0;
                self.history_clear = None;
                self.saved_revisions.clear();
                self.stats_cache = None;
                self.play_clock = None;
                self.selected_device = None;
                self.queued_play = None;
                self.clear_play_pending();
                self.pending_transfer_to = None;
                self.remote_recheck_at = None;
                self.pending_remote_position = None;
                self.pending_remote_volume = None;
                self.pending_local_volume = None;
                self.optimistic_playing = None;
                self.intent_track = None;
                self.assumed_context = None;
                self.played_row = None;
                self.last_now_playing_uri = None;
                if was_connected {
                    self.recent_contexts.clear();
                    self.resume_context = None;
                    self.resume_track = None;
                    self.resume_position_ms = 0;
                    self.session_dirty = true;
                }
                self.reset_data();
            }
            AuthStatus::Failed(message) => {
                self.sign_in_url = None;
                let message = message.clone();
                self.toast_error(message);
            }
            _ => {}
        }
    }

    fn handle_playback(&mut self, status: LocalPlayback) {
        match &status {
            LocalPlayback::Ready { device_id } => {
                self.local_device_id = Some(device_id.clone());
                self.local_ready = true;
                if let Some(request) = self.queued_play.take() {
                    self.play_request(request, false);
                }
            }
            LocalPlayback::AlternateReady { .. } => {
                self.local_device_id = None;
                self.local_ready = true;
                if let Some(request) = self.queued_play.take() {
                    self.play_request(request, false);
                }
            }
            LocalPlayback::Unavailable => {
                self.local_ready = false;
                self.local_device_id = None;
            }
            LocalPlayback::Failed(message) => {
                self.local_ready = false;
                if self.queued_play.take().is_some() {
                    self.clear_play_pending();
                }
                if crate::backend::connect_error_is_entitlement(message) {
                    self.apply_free_alternate_mode();
                } else if message.to_lowercase().contains("playback") {
                    self.toast_error(message.clone());
                } else {
                    self.toast_error(format!("Local playback: {message}"));
                }
            }
            LocalPlayback::Authorizing => {
                if !matches!(self.local_playback, LocalPlayback::Authorizing) {
                    self.toast("Opening Spotify to enable playback here");
                }
            }
            LocalPlayback::Connecting => {}
        }
        self.local_playback = status;
        if matches!(self.local_playback, LocalPlayback::AlternateReady { .. }) {
            if let Some((id, track, position)) = self.pending_local_playlist.take() {
                self.play_local_playlist_at(id, track, position);
            }
        } else if matches!(self.local_playback, LocalPlayback::Failed(_)) {
            self.pending_local_playlist = None;
        }
        self.resume_deferred_lyrics();
    }

    fn reset_data(&mut self) {
        if self
            .spotify_playlist_import
            .as_ref()
            .is_some_and(|import| !import.through_web)
        {
            self.spotify_playlist_import = None;
        }
        self.cancel_playlist_link_import(false);
        self.library = Library {
            playlists_generation: self.library.playlists_generation,
            ..Library::default()
        };
        self.home = HomeData::default();
        self.user_names_revision = crate::model::next_view_revision();
        self.playlist_pages.clear();
        self.album_pages.clear();
        self.artist_pages.clear();
        self.show_pages.clear();
        self.liked_rows = None;
        self.track_cache.clear();
        self.track_requests.clear();
        self.user_names.clear();
        self.saved.clear();
        self.saved_pending.clear();
        self.saved_previous.clear();
        self.queue = Loadable::NotLoaded;
        self.queue_revision = 0;
        self.queue_fetched_at = None;
        self.remote_poll_pending = false;
        self.devices_loading = false;
        self.devices.clear();
        self.control_devices_stale = true;
        self.devices_fetched_at = None;
        self.search.results = Loadable::NotLoaded;
        self.search.committed.clear();
        self.search.committed_run = None;
        self.search.typed_entry = None;
        self.pending_album = None;
    }

    fn sync_keep_awake(&mut self) {
        let awake = matches!(self.local.playback, Playback::Playing | Playback::Loading);
        if awake != self.keeping_awake {
            self.keeping_awake = awake;
            crate::awake::keep_awake(awake);
        }
    }

    fn handle_local(&mut self, state: LocalState) {
        let track_changed = state.track != self.local.track;
        let alternate = matches!(self.local_playback, LocalPlayback::AlternateReady { .. });
        let lyrics_track_changed = alternate
            && (state.is_active() != self.local.is_active()
                || (track_changed
                    && state.track.as_ref().map(|track| &track.uri)
                        != self.local.track.as_ref().map(|track| &track.uri)));
        let new_recording = state.playback == Playback::Playing
            && (state.resolved_video_id != self.local.resolved_video_id
                || track_changed
                || self.local.playback == Playback::Loading);
        let reconnected = state.connected && !self.local.connected;
        if state.shuffle != self.local.shuffle
            && self
                .shuffle_set_at
                .is_none_or(|at| at.elapsed() > Duration::from_secs(5))
        {
            // Another client toggled it; that is the listener too.
            self.shuffle_wanted = state.shuffle;
        }
        if reconnected {
            if self.repeat_wanted != RepeatMode::Off && self.alternate_local() {
                self.backend
                    .player(PlayerCommand::Repeat(self.repeat_wanted));
            }
        } else if state.track.is_some()
            && state.repeat != self.local.repeat
            && state.repeat != self.repeat_wanted
        {
            self.repeat_wanted = state.repeat;
            self.session_dirty = true;
        }
        if state.playback != self.local.playback {
            self.optimistic_playing = None;
            if matches!(state.playback, Playback::Playing | Playback::Loading) {
                self.clear_play_pending();
            }
        }
        if state.track != self.local.track {
            self.clear_play_pending();
            if let (Some(track), Some((intent, _))) = (&state.track, &self.intent_track)
                && track.uri == *intent
            {
                // The engine reports the very track that was asked for.
                self.intent_track = None;
            }
        }
        let held_volume = self.held_local_volume(state.volume);
        if held_volume.is_none() && state.volume != self.settings.volume {
            self.settings.volume = state.volume;
            self.settings_dirty = true;
        }
        if state.seek_sequence != self.local.seek_sequence
            && let Some(controls) = &self.media_controls
        {
            controls.seeked(state.position_ms);
        }
        if let Some(error) = &state.error
            && self.local.error.as_deref() != Some(error.as_str())
        {
            self.toast_error(error.clone());
            // One unavailable track is Spotify's catalogue; several in a
            // row is the session's audio-key service gone bad, which
            // leaves librespot feeding the decoder encrypted bytes and
            // skipping through the whole album. A fresh session cures it.
            if error.starts_with("This item isn't available") {
                let now = Instant::now();
                self.unavailable_at
                    .retain(|at| now.duration_since(*at) < Duration::from_secs(20));
                self.unavailable_at.push(now);
                if self.unavailable_at.len() >= 3
                    && self
                        .last_unavailable_reconnect
                        .is_none_or(|at| at.elapsed() > Duration::from_secs(60))
                {
                    self.unavailable_at.clear();
                    self.last_unavailable_reconnect = Some(now);
                    self.backend.send(Command::Reconnect);
                    self.toast("Spotify's audio service faltered; reconnecting local playback");
                }
            }
        }
        let rebuild_alternate_queue = alternate
            && (!matches!(self.queue, Loadable::Loaded(_))
                || self.queue_revision != state.queue_revision
                || track_changed
                || state.queue != self.local.queue
                || state.source_label != self.local.source_label);
        if self.local.is_active() && !state.is_active() {
            self.poll_remote_soon();
        }
        self.local = state;
        if new_recording {
            self.remember_playlist_track_cover();
        }
        if let Some(volume) = held_volume {
            self.local.volume = volume;
        }
        self.sync_keep_awake();
        if alternate {
            if rebuild_alternate_queue {
                self.set_local_queue();
            }
            self.queue_fetched_at = Some(Instant::now());
        }
        let lyrics_track_changed = lyrics_track_changed
            && self
                .playback_item_uri()
                .is_some_and(|uri| self.lyrics_uri.as_deref() != Some(uri));
        if lyrics_track_changed {
            self.lyrics_uri = None;
            self.lyrics_deferred = false;
            self.lyrics = Loadable::NotLoaded;
        }
        if track_changed || lyrics_track_changed {
            self.on_now_playing_changed();
        }
        if lyrics_track_changed
            && self.local.is_active()
            && (self.show_lyrics_panel || self.fullscreen_lyrics)
        {
            self.request_lyrics();
        } else {
            self.resume_deferred_lyrics();
        }
        if reconnected {
            if let Some(request) = self.queued_play.take() {
                self.play_request(request, false);
            }
            // Names asked about before the session existed never got an
            // answer and showed as bare ids; ask again now that someone
            // can answer.
            let unresolved: Vec<String> = self
                .user_names
                .iter()
                .filter(|(_, name)| name.is_none())
                .map(|(id, _)| id.clone())
                .collect();
            for id in &unresolved {
                self.user_names.remove(id);
            }
            self.request_user_names(unresolved);
        }
    }

    fn remember_playlist_track_cover(&mut self) {
        let Some(video) = self
            .local
            .resolved_video_id
            .as_deref()
            .filter(|id| util::valid_youtube_id(id))
        else {
            return;
        };
        let Some(track) = &self.local.track else {
            return;
        };
        let Some(id) = self
            .playing_context_uri_str()
            .and_then(|uri| uri.strip_prefix("local:playlist:"))
            .and_then(|value| value.parse::<u64>().ok())
        else {
            return;
        };
        let Some(index) = self.local_playlist_index(id) else {
            return;
        };
        let playlist = &mut self.settings.local_playlists[index];
        let mut changed = false;
        if let Some(spotify_id) = track.uri.strip_prefix("spotify:track:") {
            for row in &mut playlist.tracks {
                if row.spotify_id.as_deref() == Some(spotify_id)
                    && row.selected.is_none()
                    && row.played_cover.as_deref() != Some(video)
                {
                    self.pending_thumbnail_discards
                        .extend(row.played_cover.replace(video.to_owned()));
                    changed = true;
                }
            }
        } else if let Some(position) = playlist.pasted_track_index(track)
            && let Some(row) = playlist.tracks.get_mut(position)
            && row.selected.is_none()
            && row.played_cover.as_deref() != Some(video)
        {
            self.pending_thumbnail_discards
                .extend(row.played_cover.replace(video.to_owned()));
            changed = true;
        }
        if changed {
            self.mark_settings_dirty();
        }
    }

    fn discard_unused_thumbnails(&mut self, ctx: &egui::Context, keep_playing: bool) {
        if self.pending_thumbnail_discards.is_empty() {
            return;
        }
        let current = (keep_playing && self.local.is_active())
            .then_some(self.local.resolved_video_id.as_deref())
            .flatten();
        if self.pending_thumbnail_discards.len() == 1
            && current.is_some_and(|id| self.pending_thumbnail_discards.contains(id))
        {
            return;
        }
        for id in self
            .settings
            .local_playlists
            .iter()
            .flat_map(|list| &list.tracks)
            .flat_map(|track| track.artwork_ids())
        {
            self.pending_thumbnail_discards.remove(id);
            if self.pending_thumbnail_discards.is_empty() {
                return;
            }
        }
        let mut discarded = std::mem::take(&mut self.pending_thumbnail_discards);
        if let Some(current) = current
            && let Some(id) = discarded.take(current)
        {
            self.pending_thumbnail_discards.insert(id);
        }
        if !discarded.is_empty() {
            self.backend
                .art()
                .discard_youtube_thumbnails(ctx, discarded.into_iter().collect());
        }
    }

    fn on_now_playing_changed(&mut self) {
        let Some(now) = self.now_playing() else {
            return;
        };
        if self.last_now_playing_uri.as_deref() == Some(now.uri.as_str()) {
            return;
        }
        self.last_now_playing_uri = Some(now.uri.clone());
        self.lyrics_offset_ms = 0;
        self.resume_context = self.playing_context_uri();
        self.resume_track = Some(now.uri.clone());
        self.resume_position_ms = 0;
        // A new song is a new resume point; it goes to disk shortly rather
        // than waiting for something else to mark the session.
        self.session_dirty = true;
        if now.local
            && !now.is_episode
            && let Some(id) = &now.id
            && !self.track_cache.contains_key(id)
            && self.track_requests.insert(id.clone())
        {
            self.backend.api(ApiRequest::Track { id: id.clone() });
        }
        self.request_contains(vec![now.uri.clone()]);
        if let Some(url) = now.art_small.or(now.art_url) {
            self.tint_for(Some(&url));
        }
        if matches!(self.page(), Page::Queue)
            || self.show_queue_panel
            || self.show_now_playing_panel
        {
            self.refresh_queue(true);
        }
        if !(now.local && matches!(self.local_playback, LocalPlayback::AlternateReady { .. }))
            && (self.show_lyrics_panel || self.fullscreen_lyrics)
        {
            self.request_lyrics();
        }
        if self.show_now_playing_panel {
            self.prefetch_now_playing_artist();
        }
    }

    /// Asks for the playing track's first artist, so the Now Playing view
    /// can show their picture and following. One request, only while the
    /// view is open, and never twice for the same artist.
    pub fn prefetch_now_playing_artist(&mut self) {
        if self.offline || !self.is_connected() {
            return;
        }
        let Some(id) = self
            .now_playing()
            .filter(|now| !now.is_episode)
            .and_then(|now| now.artists.first().and_then(|artist| artist.id.clone()))
        else {
            return;
        };
        let page = self.artist_pages.entry(id.clone()).or_default();
        if page.artist.needs_load() {
            page.artist = Loadable::Loading;
            self.backend.api(ApiRequest::Artist { id });
        }
    }

    fn alternate_lyrics_blocked(&self) -> bool {
        self.local.is_active()
            && matches!(self.local_playback, LocalPlayback::AlternateReady { .. })
            && match self.local.playback {
                Playback::Loading => true,
                Playback::Playing => {
                    !self.local.alternate_pcm_started && !self.demo_local_interaction()
                }
                Playback::Paused => self.local.error.is_some(),
                Playback::Stopped => false,
            }
    }

    pub(crate) fn lyrics_playback_error(&self) -> Option<&str> {
        if self.lyrics_deferred
            && self.local.playback == Playback::Paused
            && !self.local.loading
            && self.alternate_lyrics_blocked()
        {
            return self.local.error.as_deref();
        }
        None
    }

    fn resume_deferred_lyrics(&mut self) {
        if self.lyrics_deferred
            && (self.show_lyrics_panel || self.fullscreen_lyrics)
            && !self.alternate_lyrics_blocked()
        {
            self.request_lyrics();
        }
    }

    /// Asks for the playing track's lyrics unless they are here or on the
    /// way. Podcasts have no lyrics to ask for.
    pub fn request_lyrics(&mut self) {
        let Some(now) = self.now_playing() else {
            return;
        };
        let defer = self.alternate_lyrics_blocked();
        if self.lyrics_uri.as_deref() == Some(now.uri.as_str())
            && !matches!(self.lyrics, Loadable::NotLoaded | Loadable::Failed(_))
            && (!self.lyrics_deferred || defer)
        {
            return;
        }
        self.lyrics_uri = Some(now.uri.clone());
        self.lyrics_following = true;
        self.lyrics_line_shown = None;
        self.lyrics_deferred = false;
        if now.is_episode || self.offline {
            self.lyrics = Loadable::Loaded(None);
            return;
        }
        self.lyrics = Loadable::Loading;
        if defer {
            self.lyrics_deferred = true;
            return;
        }
        self.lyrics_request_id = self.lyrics_request_id.wrapping_add(1);
        self.backend.send(Command::Lyrics(Box::new(LyricsRequest {
            id: self.lyrics_request_id,
            uri: now.uri,
            query: crate::lyrics::Query {
                artist: now
                    .artists
                    .first()
                    .map(|artist| artist.name.clone())
                    .unwrap_or_default(),
                title: now.title,
                album: now.album_name,
                duration_ms: now.duration_ms,
            },
        })));
    }

    pub fn remember_track(&mut self, track: &Track) {
        if let Some(id) = track.id.as_deref().filter(|id| !id.is_empty()) {
            self.track_cache.insert(id.to_string(), track.clone());
        }
    }

    fn tick(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if !self.zoom_applied {
            self.zoom_applied = true;
            let zoom = self.settings.zoom.clamp(0.5, 2.5);
            if (zoom - 1.0).abs() > 0.001 {
                ctx.set_zoom_factor(zoom);
            }
        } else if !self.window_hidden {
            let zoom = ctx.zoom_factor();
            if (zoom - self.settings.zoom).abs() > 0.001 {
                // Ctrl+plus/minus zoomed; remembered for the next start.
                self.settings.zoom = zoom;
                self.settings_dirty = true;
            }
        }
        self.toasts
            .retain(|toast| toast.created.elapsed() < TOAST_LIFETIME);
        if self
            .played_row
            .as_ref()
            .is_some_and(|played| self.current_track_uri_str() != Some(played.uri.as_str()))
        {
            self.played_row = None;
        }

        if self.settings.check_for_updates
            && !self.offline
            && self
                .last_update_check
                .is_none_or(|at| at.elapsed() >= crate::updates::CHECK_INTERVAL)
        {
            self.check_for_updates(false);
        }

        if self.believed_playing() && self.last_session_save.elapsed() >= RESUME_NOTE_INTERVAL {
            self.session_dirty = true;
        }
        self.note_play();

        if self.is_connected() && !self.offline {
            let unseen = self.window_hidden
                || ctx.input(|input| input.viewport().minimized.unwrap_or(false));
            self.poll_remote_if_due(unseen);
            if let Some(due) = self.remote_recheck_at
                && Instant::now() >= due
            {
                self.remote_recheck_at = None;
                self.poll_remote(true);
            }
            if self.show_devices
                && !self.devices_loading
                && self
                    .devices_fetched_at
                    .is_none_or(|at| at.elapsed() > DEVICES_FRESH)
            {
                self.refresh_devices();
            }
            let playlist_open = self.settings.winamp_window && self.settings.playlist_open;
            if (self.show_queue_panel
                || self.show_now_playing_panel
                || matches!(self.page(), Page::Queue)
                || playlist_open)
                && !self.queue.is_loading()
                && self
                    .queue_fetched_at
                    .is_none_or(|at| at.elapsed() > Duration::from_secs(20))
            {
                self.refresh_queue(false);
            }
        }

        if let Some(typed) = self.search.typed_at {
            if typed.elapsed() >= SEARCH_DEBOUNCE {
                self.search.typed_at = None;
                let query = self.search.query.trim().to_string();
                if !self.local_mode() {
                    self.run_typed_search(query);
                }
            } else {
                ctx.request_repaint_after(SEARCH_DEBOUNCE - typed.elapsed());
            }
        }

        if self.last_eviction.elapsed() > Duration::from_secs(20) {
            self.last_eviction = now;
            self.backend.art().evict_stale(ctx);
        }
        self.sync_skin(ctx);
        self.sync_motion(ctx, now);
        if self.settings_dirty && self.last_settings_save.elapsed() > Duration::from_secs(2) {
            self.save_settings();
        }
        if self.session_dirty && self.last_session_save.elapsed() > Duration::from_secs(2) {
            self.save_session();
        }
    }

    /// Keeps the Winamp window wearing the skin the settings name: starts
    /// reading a newly chosen one, and puts it on once it is read. A skin
    /// that cannot be read is announced and the setting goes back to the
    /// one still on, so nothing is retried forever.
    fn sync_skin(&mut self, ctx: &egui::Context) {
        if self.settings.winamp_window
            && !self.winamp.is_loading()
            && self.winamp.worn != self.settings.skin
        {
            match self.settings.skin.clone() {
                None => self.winamp.wear(None, crate::skin::Skin::builtin()),
                Some(name) => self.winamp.load(name, &self.dirs.skins_dir(), ctx),
            }
        }
        if let Some(loaded) = self.winamp.poll() {
            self.skin_loaded(loaded);
        }
    }

    /// A skin has been read. A dropped file becomes the choice; a chosen
    /// name is already the choice, and if the choice moved on while this
    /// one was read, the next tick reads that one.
    fn skin_loaded(&mut self, loaded: crate::winamp::Loaded) {
        match loaded.result {
            Ok(skin) => {
                self.winamp
                    .wear(Some(loaded.name.clone()), std::sync::Arc::new(skin));
                if loaded.installed {
                    self.toast(format!(
                        "Added the {} skin",
                        crate::winamp::label(&loaded.name)
                    ));
                    self.winamp.list_choices(&self.dirs.skins_dir());
                    self.settings.skin = Some(loaded.name);
                    self.settings_dirty = true;
                }
            }
            Err(error) => {
                self.toast_error(format!("{}: {error}", crate::winamp::label(&loaded.name)));
                if !loaded.installed && self.settings.skin.as_deref() == Some(loaded.name.as_str())
                {
                    self.settings.skin = self.winamp.worn.clone();
                    self.settings_dirty = true;
                }
            }
        }
    }

    /// Hands the equalizer settings to the player's thread and marks them
    /// for saving.
    fn push_eq(&mut self) {
        if let Ok(mut shared) = self.winamp.eq.lock() {
            *shared = eq_settings(&self.settings);
        }
        self.settings_dirty = true;
    }

    /// Note that a setting changed, so the file is saved shortly.
    pub fn mark_settings_dirty(&mut self) {
        self.settings_dirty = true;
    }

    /// Note that the restorable session changed, so it is saved shortly.
    pub fn note_session_change(&mut self) {
        self.session_dirty = true;
    }

    fn save_settings(&mut self) {
        self.settings_dirty = false;
        self.last_settings_save = Instant::now();
        if self.offline {
            // Demo data must never overwrite the person's real preferences.
            return;
        }
        self.settings.save(&self.dirs.settings_file());
    }

    fn import_local_playlist(
        &mut self,
        name: String,
        text: String,
        replace: Option<u64>,
        library_matching: bool,
    ) {
        let result =
            LocalPlaylist::from_clipboard(rand::random(), &name, &text).and_then(|playlist| {
                let id = replace.unwrap_or(playlist.id);
                let spotify_ids = playlist
                    .tracks
                    .iter()
                    .filter_map(|track| track.spotify_id.clone())
                    .collect();
                self.store_local_playlist(playlist, replace, true)?;
                self.auto_match_local_playlist(id, spotify_ids, library_matching);
                Ok(())
            });
        self.local_playlist_error = result.err();
    }

    fn change_local_playlist<T>(
        &mut self,
        id: u64,
        change: impl FnOnce(&mut LocalPlaylist) -> T,
    ) -> Result<T, String> {
        let Some(index) = self.local_playlist_index(id) else {
            return Err("That playlist was removed.".into());
        };
        let previous = self.settings.local_playlists[index].clone();
        let outcome = change(&mut self.settings.local_playlists[index]);
        if !self.write_local_playlists() {
            self.settings.local_playlists[index] = previous;
            return Err("Couldn’t save the playlist on this device.".into());
        }
        Ok(outcome)
    }

    fn rename_local_playlist(&mut self, id: u64, name: String) {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            self.local_playlist_error =
                Some("Enter a playlist name of up to 100 characters.".into());
            return;
        }
        if let Err(error) =
            self.change_local_playlist(id, |playlist| playlist.name = name.to_owned())
        {
            self.local_playlist_error = Some(error);
        }
    }

    fn remove_local_playlist_track(&mut self, playlist: u64, track: usize) {
        if self.local_playlist_matching.contains(&playlist) {
            return;
        }
        let removed = self.change_local_playlist(playlist, |playlist| {
            (track < playlist.tracks.len()).then(|| playlist.tracks.remove(track))
        });
        match removed {
            Ok(Some(removed)) => {
                self.pending_thumbnail_discards
                    .extend(removed.artwork_ids().map(str::to_owned));
                if let Some(rows) = self.local_playlist_candidates.get_mut(&playlist)
                    && track < rows.len()
                {
                    rows.remove(track);
                }
                self.remap_local_playlist_failures(playlist, |index| match index.cmp(&track) {
                    std::cmp::Ordering::Less => Some(index),
                    std::cmp::Ordering::Equal => None,
                    std::cmp::Ordering::Greater => Some(index - 1),
                });
            }
            Ok(None) => {}
            Err(error) => self.local_playlist_error = Some(error),
        }
    }

    fn move_local_playlist_track(&mut self, playlist: u64, track: usize, up: bool) {
        if self.local_playlist_matching.contains(&playlist) {
            return;
        }
        let moved = self.change_local_playlist(playlist, |playlist| {
            let target = if up {
                track.checked_sub(1)
            } else {
                Some(track + 1)
            };
            target
                .filter(|target| *target < playlist.tracks.len())
                .inspect(|target| playlist.tracks.swap(track, *target))
        });
        match moved {
            Ok(Some(target)) => {
                if let Some(rows) = self.local_playlist_candidates.get_mut(&playlist)
                    && target < rows.len()
                {
                    rows.swap(track, target);
                }
                self.remap_local_playlist_failures(playlist, |index| {
                    Some(if index == track {
                        target
                    } else if index == target {
                        track
                    } else {
                        index
                    })
                });
            }
            Ok(None) => {}
            Err(error) => self.local_playlist_error = Some(error),
        }
    }

    fn remap_local_playlist_failures(
        &mut self,
        playlist: u64,
        remap: impl Fn(usize) -> Option<usize>,
    ) {
        if let Some(rows) = self.local_playlist_failed.get_mut(&playlist) {
            *rows = rows.iter().copied().filter_map(&remap).collect();
            rows.sort_unstable();
        }
        if let Some(rows) = self.local_playlist_metadata_failed.get_mut(&playlist) {
            *rows = rows
                .drain()
                .filter_map(|(index, failure)| remap(index).map(|index| (index, failure)))
                .collect();
        }
    }

    fn append_local_playlist_tracks(&mut self, playlist: u64, text: String) {
        if self.local_playlist_matching.contains(&playlist) {
            return;
        }
        let Some(index) = self.local_playlist_index(playlist) else {
            return;
        };
        let name = self.settings.local_playlists[index].name.clone();
        let result = LocalPlaylist::from_clipboard(playlist, &name, &text).and_then(|mut added| {
            let tracks = &mut self.settings.local_playlists[index].tracks;
            added.reuse_spotify_metadata(tracks);
            if tracks.len() + added.tracks.len() > crate::local_playlists::MAX_TRACKS {
                return Err(format!(
                    "A playlist holds up to {} songs.",
                    crate::local_playlists::MAX_TRACKS
                ));
            }
            let previous = tracks.len();
            let spotify_ids = added
                .tracks
                .iter()
                .filter_map(|track| track.spotify_id.clone())
                .collect();
            tracks.extend(added.tracks);
            if !self.write_local_playlists() {
                self.settings.local_playlists[index]
                    .tracks
                    .truncate(previous);
                return Err("Couldn’t save the playlist on this device.".into());
            }
            if let Some(candidates) = self.local_playlist_candidates.get_mut(&playlist) {
                candidates.resize_with(self.settings.local_playlists[index].tracks.len(), || None);
            }
            self.auto_match_local_playlist(playlist, spotify_ids, false);
            Ok(())
        });
        self.local_playlist_error = result.err();
    }

    fn choose_spotify_export_file(&mut self, ctx: &egui::Context) {
        if self.offline || self.spotify_export_picker.is_some() {
            return;
        }
        match self.backend.choose_spotify_export_file(ctx.clone()) {
            Ok(receiver) => self.spotify_export_picker = Some(SpotifyExportPicker(receiver)),
            Err(error) => self.toast_error(error),
        }
    }

    fn finish_spotify_export_file(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.spotify_export_picker else {
            return;
        };
        let text = match picker.0.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err("Couldn’t read the Spotify export file.".into())
            }
        };
        self.spotify_export_picker = None;
        let revision = self.local_playlist_revision;
        self.import_spotify_export_file(text);
        if self.local_playlist_revision != revision {
            crate::ui::local_playlists::close_spotify_export(ctx);
        }
    }

    fn import_spotify_export(&mut self, text: &str) {
        let previous_count = self.settings.local_playlists.len();
        let result = crate::local_playlists::spotify_export_playlists(
            text,
            MAX_PLAYLISTS.saturating_sub(previous_count),
        )
        .and_then(|playlists| {
            self.settings.local_playlists.extend(playlists);
            if !self.write_local_playlists() {
                self.settings.local_playlists.truncate(previous_count);
                return Err("Couldn’t save the playlists on this device.".into());
            }
            self.local_playlist_revision = self.local_playlist_revision.wrapping_add(1);
            self.local_playlist_selected = self
                .settings
                .local_playlists
                .get(previous_count)
                .map(|playlist| playlist.id);
            if let Some(id) = self.local_playlist_selected {
                self.open_imported_playlist(id);
            }
            Ok(())
        });
        self.local_playlist_error = result.err();
    }

    fn import_spotify_export_file(&mut self, result: Result<Option<String>, String>) {
        let text = match result {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(error) => return self.toast_error(error),
        };
        self.import_spotify_export(&text);
        if let Some(error) = self.local_playlist_error.take() {
            self.toast_error(error);
        }
    }

    fn store_local_playlist(
        &mut self,
        mut playlist: LocalPlaylist,
        replace: Option<u64>,
        open: bool,
    ) -> Result<(), String> {
        if replace.is_some_and(|id| self.local_playlist_matching.contains(&id)) {
            return Err("Wait for the recording search to finish before replacing tracks.".into());
        }
        let current = replace.and_then(|id| self.local_playlist_index(id));
        if replace.is_some() && current.is_none() {
            return Err("That playlist was removed.".into());
        }
        if current.is_none() && self.settings.local_playlists.len() >= MAX_PLAYLISTS {
            return Err(format!(
                "You can save up to {MAX_PLAYLISTS} local playlists."
            ));
        }
        if let Some(index) = current {
            let old = &mut self.settings.local_playlists[index];
            playlist.id = old.id;
        }
        let id = playlist.id;
        let mut ambiguous_recordings = false;
        if let Some(index) = current {
            let old = &mut self.settings.local_playlists[index];
            ambiguous_recordings = playlist.reuse_matches(old);
            playlist.custom_cover = old.custom_cover;
            if playlist.spotify_cover.is_none() {
                playlist.spotify_cover.clone_from(&old.spotify_cover);
            }
            let old = std::mem::replace(old, playlist);
            if !self.write_local_playlists() {
                self.settings.local_playlists[index] = old;
                return Err("Couldn’t save the playlist on this device.".into());
            }
            self.local_playlist_candidates.remove(&old.id);
            self.local_playlist_failed.remove(&old.id);
            self.local_playlist_metadata_failed.remove(&old.id);
            self.local_playlist_auto_match
                .retain(|(id, _, _)| *id != old.id);
            self.pending_thumbnail_discards.extend(
                old.tracks
                    .iter()
                    .flat_map(|track| track.artwork_ids())
                    .map(str::to_owned),
            );
        } else {
            self.settings.local_playlists.push(playlist);
            if !self.write_local_playlists() {
                self.settings.local_playlists.pop();
                return Err("Couldn’t save the playlist on this device.".into());
            }
        }
        self.local_playlist_revision = self.local_playlist_revision.wrapping_add(1);
        if open {
            self.open_imported_playlist(id);
        }
        if ambiguous_recordings {
            self.toast("Some chosen recordings could not be matched to duplicate songs after refresh. Review those songs again.");
        }
        Ok(())
    }

    fn open_imported_playlist(&mut self, id: u64) {
        self.local_playlist_selected = Some(id);
        self.show_sign_in = false;
        self.show_onboarding = false;
        self.spotify_playlist_import_pending = false;
        self.library.filter.clear();
        self.settings.sidebar_visible = true;
        self.settings.sidebar_collapsed = false;
        self.open(Page::ImportedPlaylist(id));
    }

    pub(crate) fn failed_alternate_row(&self) -> Option<(u64, usize)> {
        let current = self.local.track.as_ref()?;
        let (id, index) = current.imported_row?;
        if self.local_playlist_playback_revision != Some((id, self.local_playlist_tracks_revision))
        {
            return None;
        }
        let playlist = self
            .settings
            .local_playlists
            .iter()
            .find(|list| list.id == id)?;
        if self.local_playlist_matching.contains(&id) {
            return None;
        }
        let rows = crate::local_playlists::local_tracks(playlist);
        let row = rows.get(index)?;
        if row.uri != current.uri
            || row.title != current.title
            || row.artists != current.artists
            || row.video_id != current.video_id
            || row.selected_direct != current.selected_direct
            || rows.iter().filter(|row| row.uri == current.uri).count() != 1
        {
            return None;
        }
        Some((id, index))
    }

    fn play_local_playlist(&mut self, id: u64, track: Option<usize>) {
        self.play_local_playlist_at(id, track, 0);
    }

    fn play_local_playlist_at(&mut self, id: u64, track: Option<usize>, position_ms: u32) {
        let Some(playlist) = self
            .settings
            .local_playlists
            .iter()
            .find(|playlist| playlist.id == id)
            .cloned()
        else {
            self.toast_error("That playlist is no longer on this device.");
            return;
        };
        let rows = crate::local_playlists::local_tracks(&playlist);
        if rows.is_empty() {
            self.toast_error("This playlist has no songs to play.");
            return;
        }
        if self.local_mode() || self.alternate_local() {
            if !matches!(self.local_playback, LocalPlayback::AlternateReady { .. }) {
                if self.local_mode() && !self.local_engine_started {
                    self.settle_local_mode();
                }
                if matches!(self.local_playback, LocalPlayback::Connecting) {
                    self.pending_local_playlist = Some((id, track, position_ms));
                    self.toast("Getting audio ready…");
                } else {
                    self.toast_error("Audio is unavailable. Check Playback in Settings.");
                }
                return;
            }
            let context = format!("local:playlist:{id}");
            if track.is_none()
                && self.local.is_active()
                && position_ms == 0
                && self.playing_context_uri_str() == Some(context.as_str())
            {
                self.toggle_play();
                return;
            }
            let track = track.filter(|&index| index < rows.len());
            let mut ready = Vec::new();
            let mut ready_index = None;
            for (index, row) in rows.into_iter().enumerate() {
                if !row.has_search_metadata() {
                    continue;
                }
                if track == Some(index) {
                    ready_index = Some(ready.len());
                }
                ready.push(row);
            }
            if ready.is_empty() || (track.is_some() && ready_index.is_none()) {
                self.toast_error(
                    "Choose Find matches and review any suggestions before playing these songs.",
                );
                return;
            }
            let rows = ready;
            let track = ready_index;
            let offset_uri = track.map(|index| rows[index].uri.clone());
            let start = track
                .filter(|&index| index >= MAX_QUEUE_TRACKS)
                .unwrap_or(0);
            let truncated = rows.len() > MAX_QUEUE_TRACKS;
            let window = rows
                .into_iter()
                .skip(start)
                .take(MAX_QUEUE_TRACKS)
                .collect::<Vec<_>>();
            let spec = LoadSpec {
                uris: window.iter().map(|row| row.uri.clone()).collect(),
                offset_uri: None,
                offset_index: track.map(|index| (index - start) as u32),
                position_ms,
                known_tracks: window,
                truncated,
                play: true,
                shuffle: self.shuffle_wanted.then_some(true),
                repeat: self.repeat_wanted,
                ..LoadSpec::default()
            };
            let assumption = AssumedContext {
                uri: context,
                shuffle: self.shuffle_wanted.then_some(true),
                at: Instant::now(),
            };
            self.local_playlist_playback_revision = Some((id, self.local_playlist_tracks_revision));
            #[cfg(any(test, feature = "demo"))]
            if crate::demo::local_interaction(self) {
                if let Some(state) = crate::demo::play_local(&self.local, spec) {
                    self.assumed_context = Some(assumption);
                    self.handle_local(state);
                } else {
                    self.toast("This song has no demo match.");
                }
                return;
            }
            let mut keys = vec![assumption.uri.clone()];
            self.assumed_context = Some(assumption);
            if let Some(uri) = &offset_uri {
                keys.push(uri.clone());
            }
            keys.extend(spec.uris.iter().take(8).cloned());
            self.intent_track = keys
                .iter()
                .find(|uri| uri.contains(":track:"))
                .cloned()
                .map(|uri| (uri, Instant::now()));
            self.set_play_pending(keys);
            self.backend.player(PlayerCommand::Load(spec));
            self.optimistic_playing = Some((true, Instant::now()));
            return;
        }
        let uris: Vec<String> = rows
            .iter()
            .filter(|row| row.uri.starts_with("spotify:track:"))
            .map(|row| row.uri.clone())
            .collect();
        if uris.is_empty() {
            self.toast_error(
                "These songs have no Spotify links. Use alternate local audio to play them.",
            );
            return;
        }
        let index = track
            .filter(|&index| {
                rows.get(index)
                    .is_some_and(|row| row.uri.starts_with("spotify:track:"))
            })
            .map_or(0, |index| {
                rows[..index]
                    .iter()
                    .filter(|row| row.uri.starts_with("spotify:track:"))
                    .count()
            }) as u32;
        self.play_request(PlayRequest::tracks(uris).starting_at_index(index), false);
    }

    fn open_spotify_playlist_picker(&mut self, ctx: &egui::Context) {
        if self.spotify_web_picker {
            if !matches!(self.spotify_web, WebSession::SignedIn { .. }) {
                self.spotify_playlist_import_pending = true;
                self.show_onboarding = true;
                return;
            }
            self.spotify_playlist_import_pending = false;
            self.show_onboarding = false;
            self.show_sign_in = false;
            self.initial_web_import = InitialWebImport::Unavailable;
            self.local_playlist_error = None;
            self.spotify_web_playlists.clear();
            self.spotify_web_error = None;
            self.spotify_web_loading = true;
            self.backend.send(Command::SpotifyWebLibrary);
            crate::ui::local_playlists::open_spotify(ctx);
            return;
        }
        let connected = self.is_connected() && self.user_id().is_some();
        if !connected {
            self.spotify_playlist_import_pending = true;
            return;
        }
        self.spotify_playlist_import_pending = false;
        self.local_playlist_error = None;
        if !self.offline
            && (self.library.playlists.needs_load() || self.library.playlist_fetch.error.is_some())
        {
            self.load_playlists();
        }
        crate::ui::local_playlists::open_spotify(ctx);
    }

    pub(crate) fn spotify_playlist_importing(&self) -> Option<&str> {
        self.spotify_playlist_import
            .as_ref()
            .map(|import| import.source.playlist_id.as_str())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn pending_play_keys(&self) -> &[String] {
        &self.pending_play_keys
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn optimistic_playing(&self) -> bool {
        self.optimistic_playing.is_some_and(|(playing, _)| playing)
    }

    pub(crate) fn playlist_links_importing(&self, request: u64) -> bool {
        self.playlist_link_import
            .as_ref()
            .is_some_and(|batch| batch.request == request)
    }

    fn start_playlist_link_import(&mut self, request: u64, text: &str, youtube_only: bool) {
        let result = self.prepare_playlist_link_import(request, text, youtube_only);
        match result {
            Ok(batch) => {
                self.last_playlist_link_import = None;
                self.playlist_link_import = Some(batch);
                self.import_next_playlist_link();
            }
            Err(error) => self.last_playlist_link_import = Some((request, Err(error))),
        }
    }

    fn prepare_playlist_link_import(
        &self,
        request: u64,
        text: &str,
        youtube_only: bool,
    ) -> Result<PlaylistLinkImport, String> {
        if self.offline {
            return Err("Playlist links can’t be imported offline.".into());
        }
        if self.spotify_playlist_import.is_some() || self.playlist_link_import.is_some() {
            return Err("Wait for the current playlist import to finish.".into());
        }
        let PlaylistPaste::Links(mut links) = playlist_links::validate(text, youtube_only)? else {
            return Err("Paste a playlist link first.".into());
        };
        let Some((_, first)) = links.first() else {
            return Err("Paste a playlist link first.".into());
        };
        let spotify = if matches!(first, PlaylistLink::Spotify(_)) {
            match &self.spotify_web {
                WebSession::SignedIn { id, .. } => Some((id.clone(), true)),
                _ => {
                    let account = self.user_id().filter(|_| self.is_connected()).ok_or(
                        "Reading a Spotify playlist link requires a Spotify session, even for public playlists. Use Import with Spotify web sign-in, then paste the link again.",
                    )?;
                    Some((account.to_owned(), false))
                }
            }
        } else {
            None
        };
        let count = links.len();
        links.retain(|(_, link)| {
            !self
                .settings
                .local_playlists
                .iter()
                .any(|saved| match link {
                    PlaylistLink::Spotify(id) => {
                        saved.spotify_source.as_ref().is_some_and(|source| {
                            source.playlist_id == *id
                                && spotify
                                    .as_ref()
                                    .is_some_and(|(account, _)| source.account_id == *account)
                        })
                    }
                    PlaylistLink::YouTube { id, .. } => saved
                        .youtube_source
                        .as_ref()
                        .is_some_and(|source| source.playlist_id == *id),
                })
        });
        let duplicates = count - links.len();
        if links.is_empty() {
            return Err(
                "These playlists are already in Your Library. No copies were added.".into(),
            );
        }
        if links.len() > MAX_PLAYLISTS.saturating_sub(self.settings.local_playlists.len()) {
            return Err(format!(
                "There isn’t room for all these playlists. You can save up to {MAX_PLAYLISTS} local playlists."
            ));
        }
        Ok(PlaylistLinkImport {
            request,
            links: links.into(),
            spotify,
            current: None,
            saved: 0,
            first_saved: None,
            skipped: 0,
            duplicates,
            failed: 0,
            first_error: None,
        })
    }

    fn import_next_playlist_link(&mut self) {
        let Some(batch) = self.playlist_link_import.as_mut() else {
            return;
        };
        let Some((line, link)) = batch.links.pop_front() else {
            self.finish_playlist_link_import(None);
            return;
        };
        let request = next_view_revision();
        batch.current = Some((request, line));
        match link {
            PlaylistLink::Spotify(id) => {
                let Some((account_id, through_web)) = batch.spotify.clone() else {
                    return;
                };
                self.dispatch_spotify_playlist_import(SpotifyPlaylistImport {
                    request,
                    source: SpotifyPlaylistSource {
                        playlist_id: id,
                        account_id,
                        by_link: true,
                    },
                    name: "Spotify playlist".into(),
                    replace: None,
                    cover: None,
                    through_web,
                    artwork_only: false,
                });
            }
            PlaylistLink::YouTube { id, music } => {
                self.backend
                    .send(Command::ImportYouTubePlaylist { request, id, music });
            }
        }
    }

    fn finish_youtube_playlist_import(
        &mut self,
        request: u64,
        id: String,
        result: Result<crate::alternate::YoutubePlaylistImport, String>,
    ) {
        if !self.playlist_link_import.as_ref().is_some_and(|batch| {
            batch.spotify.is_none() && batch.current.is_some_and(|(current, _)| current == request)
        }) {
            return;
        }
        let result = result.and_then(|import| {
            let playlist = LocalPlaylist {
                id: rand::random(),
                name: import.name,
                tracks: import.tracks,
                spotify_source: None,
                spotify_cover: None,
                youtube_source: Some(YouTubePlaylistSource {
                    playlist_id: id,
                    cover: import.artwork,
                }),
                custom_cover: None,
            };
            let id = playlist.id;
            self.store_local_playlist(playlist, None, false)?;
            Ok((id, import.skipped))
        });
        self.finish_playlist_link_item(request, result);
    }

    fn finish_playlist_link_item(&mut self, request: u64, result: Result<(u64, usize), String>) {
        let Some(batch) = self.playlist_link_import.as_mut() else {
            return;
        };
        let Some((current, line)) = batch.current else {
            return;
        };
        if request != current {
            return;
        }
        match result {
            Ok((id, skipped)) => {
                batch.saved += 1;
                batch.first_saved.get_or_insert(id);
                batch.skipped += skipped;
            }
            Err(error) => {
                batch.failed += 1;
                batch
                    .first_error
                    .get_or_insert_with(|| format!("Line {line}: {error}"));
            }
        }
        self.import_next_playlist_link();
    }

    fn cancel_playlist_link_import(&mut self, through_web: bool) {
        if self.playlist_link_import.as_ref().is_some_and(|batch| {
            batch
                .spotify
                .as_ref()
                .is_some_and(|(_, web)| *web == through_web)
        }) {
            self.finish_playlist_link_import(Some(
                "Spotify sign-in changed. Import was interrupted.",
            ));
        }
    }

    fn finish_playlist_link_import(&mut self, interrupted: Option<&str>) {
        let Some(batch) = self.playlist_link_import.take() else {
            return;
        };
        let summary = if batch.skipped > 0 || batch.duplicates > 0 {
            format!(
                "Saved {} · {} unavailable or unsupported items skipped · {} already in Your Library.",
                batch.saved, batch.skipped, batch.duplicates
            )
        } else {
            format!(
                "Saved {} playlist{}.",
                batch.saved,
                if batch.saved == 1 { "" } else { "s" }
            )
        };
        let result = if let Some(reason) = interrupted {
            Err(format!("{summary} {reason}"))
        } else if let Some(error) = batch.first_error {
            Err(format!(
                "{summary} {} couldn’t be imported. {error}",
                batch.failed
            ))
        } else {
            Ok(())
        };
        if interrupted.is_none()
            && let Some(id) = batch.first_saved
        {
            self.open_imported_playlist(id);
        }
        if let Err(error) = &result {
            self.toast_error(error.clone());
        } else {
            self.toast(summary);
        }
        self.last_playlist_link_import = Some((batch.request, result));
    }

    fn start_spotify_playlist_import(
        &mut self,
        id: String,
        refresh: Option<u64>,
        confirmed: Option<SpotifyPlaylistSource>,
    ) {
        if self.offline
            || self.spotify_playlist_import.is_some()
            || self.playlist_link_import.is_some()
        {
            return;
        }
        let through_web = if let Some(playlist_id) = refresh {
            self.settings.local_playlists.iter().find(|playlist| playlist.id == playlist_id)
                .and_then(|playlist| playlist.spotify_source.as_ref())
                .is_some_and(|source| matches!(&self.spotify_web, WebSession::SignedIn { id, .. } if *id == source.account_id)
                    && (source.by_link || source.playlist_id == crate::web_player::LIKED_SONGS_ID || self.spotify_web_picker || self.user_id() != Some(source.account_id.as_str())))
        } else {
            self.spotify_web_picker
        };
        let account_id = if through_web {
            match &self.spotify_web {
                WebSession::SignedIn { id, .. } => Some(id.clone()),
                _ => None,
            }
        } else {
            self.user_id().map(str::to_owned)
        };
        let Some(account_id) = account_id else {
            return;
        };
        let mut source = SpotifyPlaylistSource {
            playlist_id: id,
            account_id,
            by_link: false,
        };
        let saved = self.settings.local_playlists.iter().find(|playlist| {
            playlist.spotify_source.as_ref().is_some_and(|saved| {
                saved.playlist_id == source.playlist_id && saved.account_id == source.account_id
            })
        });
        let replace = saved.map(|playlist| playlist.id);
        source.by_link = saved
            .and_then(|playlist| playlist.spotify_source.as_ref())
            .is_some_and(|saved| saved.by_link);
        if replace.is_some_and(|id| self.local_playlist_matching.contains(&id)) {
            self.local_playlist_error = Some(
                "Wait for the recording search to finish before refreshing from Spotify.".into(),
            );
            return;
        }
        if refresh.is_some() && refresh != replace {
            self.local_playlist_error = Some(
                "Sign in to the Spotify account this playlist came from to refresh it.".into(),
            );
            return;
        }
        if replace.is_none() && self.settings.local_playlists.len() >= MAX_PLAYLISTS {
            self.local_playlist_error = Some(format!(
                "You can save up to {MAX_PLAYLISTS} local playlists."
            ));
            return;
        }

        if let Some(saved) = saved {
            match confirmed {
                None => {
                    self.dialog = Some(Dialog::ConfirmRefreshLocalPlaylist {
                        id: saved.id,
                        name: saved.name.clone(),
                        source,
                    });
                    return;
                }
                Some(confirmed) if confirmed == source && refresh == replace => {}
                Some(_) => return,
            }
        } else if confirmed.is_some() {
            return;
        }

        let metadata = if through_web {
            self.spotify_web_playlists
                .iter()
                .find(|playlist| playlist.id == source.playlist_id)
        } else {
            self.library.playlists.get().and_then(|playlists| {
                playlists
                    .iter()
                    .find(|playlist| playlist.id == source.playlist_id)
            })
        };
        let cover = metadata
            .and_then(|playlist| pick_image(&playlist.images, 512))
            .filter(|url| crate::local_playlists::spotify_cover_url(url))
            .map(str::to_owned);
        let name = metadata
            .map(|playlist| playlist.name.as_str())
            .or_else(|| saved.map(|playlist| playlist.name.as_str()));
        let name = name.unwrap_or("Spotify playlist");
        let request = next_view_revision();
        self.local_playlist_error = None;
        let import = SpotifyPlaylistImport {
            request,
            name: if name.trim().is_empty() {
                "Spotify playlist".into()
            } else {
                name.to_owned()
            },
            source,
            replace,
            cover,
            through_web,
            artwork_only: false,
        };
        self.dispatch_spotify_playlist_import(import);
    }

    fn dispatch_spotify_playlist_import(&mut self, import: SpotifyPlaylistImport) {
        let id = import.source.playlist_id.clone();
        let request = import.request;
        let by_link = import.source.by_link;
        if import.through_web {
            self.backend.send(Command::SpotifyWebPlaylist {
                id,
                request,
                by_link,
            });
        } else {
            self.backend.api(ApiRequest::ImportSpotifyPlaylist {
                id,
                request,
                by_link,
                artwork_only: import.artwork_only,
            });
        }
        self.spotify_playlist_import = Some(import);
    }

    fn finish_spotify_playlist_import(
        &mut self,
        id: &str,
        request: u64,
        result: crate::backend::ApiResult<crate::web_player::ImportedPlaylist>,
    ) {
        if !self
            .spotify_playlist_import
            .as_ref()
            .is_some_and(|import| import.request == request && import.source.playlist_id == id)
        {
            return;
        }
        let Some(import) = self.spotify_playlist_import.take() else {
            return;
        };
        if !self.is_connected() || self.user_id() != Some(import.source.account_id.as_str()) {
            self.cancel_playlist_link_import(false);
            return;
        }
        let by_link = import.source.by_link;
        let result = result
            .map_err(|error| {
                if by_link && matches!(error.status(), Some(403 | 404)) {
                    "Spotify didn’t share this playlist with the connected app. Check the link or try Import with Spotify web sign-in.".into()
                } else if error.status() == Some(403) {
                    "Spotify didn’t share the songs in this playlist. Choose one you own or can edit.".into()
                } else {
                    error.to_string()
                }
            })
            ;
        self.complete_spotify_playlist_import(import, result);
    }

    fn cancel_spotify_web_import(&mut self) {
        if self
            .spotify_playlist_import
            .as_ref()
            .is_some_and(|import| import.through_web)
        {
            self.spotify_playlist_import = None;
            self.local_playlist_error = Some("Spotify import was interrupted. Try again.".into());
        }
        self.cancel_playlist_link_import(true);
    }

    fn finish_spotify_web_playlist_import(
        &mut self,
        id: &str,
        request: u64,
        result: Result<crate::web_player::ImportedPlaylist, String>,
    ) {
        if !self
            .spotify_playlist_import
            .as_ref()
            .is_some_and(|import| import.request == request && import.source.playlist_id == id)
        {
            return;
        }
        let Some(import) = self.spotify_playlist_import.take() else {
            return;
        };
        if !matches!(
            &self.spotify_web,
            WebSession::SignedIn { id, .. } if *id == import.source.account_id
        ) {
            self.cancel_playlist_link_import(true);
            return;
        }
        self.complete_spotify_playlist_import(import, result);
    }

    fn complete_spotify_playlist_import(
        &mut self,
        mut import: SpotifyPlaylistImport,
        result: Result<crate::web_player::ImportedPlaylist, String>,
    ) {
        if import.artwork_only {
            match result {
                Ok(imported) => {
                    let Some(index) = import.replace.and_then(|id| self.local_playlist_index(id))
                    else {
                        return;
                    };
                    let playlist = &mut self.settings.local_playlists[index];
                    if playlist.spotify_source.as_ref() != Some(&import.source) {
                        return;
                    }
                    let previous_art: Vec<_> = playlist
                        .tracks
                        .iter()
                        .map(|track| track.spotify_art.clone())
                        .collect();
                    let updated = playlist.merge_spotify_art(&imported.tracks);
                    if updated > 0 {
                        if !self.save_local_playlists() {
                            for (track, art) in self.settings.local_playlists[index]
                                .tracks
                                .iter_mut()
                                .zip(previous_art)
                            {
                                track.spotify_art = art;
                            }
                            return;
                        }
                        self.toast(format!("Updated artwork for {updated} songs. For missing artwork, try Recordings → Find matches."));
                    } else {
                        self.toast("No new Spotify artwork. Try Recordings → Find matches.");
                    }
                }
                Err(error) => self.toast_error(format!(
                    "Couldn't refresh Spotify artwork: {error}. Try Recordings → Find matches."
                )),
            }
            return;
        }
        let request = import.request;
        let batch = self
            .playlist_link_import
            .as_ref()
            .and_then(|batch| batch.current)
            .is_some_and(|(current, _)| current == request);
        let result = result.map_err(|error| (error, 0)).and_then(|imported| {
            if import.through_web || !imported.name.trim().is_empty() {
                import.name = imported.name;
            }
            import.cover = imported.cover_url.or(import.cover);
            self.store_spotify_import(import, imported.tracks, imported.skipped, !batch)
        });
        if batch {
            if let Ok((id, _)) = result
                && let Some(index) = self.local_playlist_index(id)
            {
                let spotify_ids = self.settings.local_playlists[index]
                    .tracks
                    .iter()
                    .filter_map(|track| track.spotify_id.clone())
                    .collect();
                self.auto_match_local_playlist(id, spotify_ids, false);
            }
            self.finish_playlist_link_item(request, result.map_err(|(error, _)| error));
        } else {
            self.settle_spotify_import(result);
        }
    }

    fn store_spotify_import(
        &mut self,
        import: SpotifyPlaylistImport,
        tracks: Vec<Track>,
        skipped: usize,
        open: bool,
    ) -> Result<(u64, usize), (String, usize)> {
        if tracks.is_empty() && import.replace.is_none() {
            return Err((
                "This Spotify playlist has no songs to import.".into(),
                skipped,
            ));
        }
        let name = if import.name.trim().is_empty() {
            "Spotify playlist"
        } else {
            &import.name
        };
        let playlist = LocalPlaylist {
            id: rand::random(),
            name: name.to_owned(),
            tracks: tracks.into_iter().map(Into::into).collect(),
            spotify_source: Some(import.source),
            spotify_cover: import.cover,
            youtube_source: None,
            custom_cover: None,
        };
        let id = import.replace.unwrap_or(playlist.id);
        self.store_local_playlist(playlist, import.replace, open)
            .map(|()| (id, skipped))
            .map_err(|error| (error, skipped))
    }

    fn settle_spotify_import(&mut self, result: Result<(u64, usize), (String, usize)>) {
        match result {
            Ok((id, skipped)) => {
                if skipped > 0 {
                    self.toast(format!(
                        "{skipped} item{} skipped: podcasts, audiobooks, and local files aren’t supported.",
                        if skipped == 1 { "" } else { "s" }
                    ));
                }
                self.find_local_playlist_matches(id)
            }
            Err((error, _)) => self.local_playlist_error = Some(error),
        }
    }

    fn write_local_playlists(&mut self) -> bool {
        self.local_playlist_tracks_revision = self.local_playlist_tracks_revision.wrapping_add(1);
        self.save_local_playlists()
    }

    fn save_local_playlists(&mut self) -> bool {
        if self.offline {
            return true;
        }
        if let Err(error) = self.settings.try_save(&self.dirs.settings_file()) {
            log::warn!("unable to save local playlists: {error}");
            self.toast_error("Couldn’t save local playlists on this device.");
            return false;
        }
        self.settings_dirty = false;
        self.last_settings_save = Instant::now();
        true
    }

    fn local_playlist_index(&self, id: u64) -> Option<usize> {
        self.settings
            .local_playlists
            .iter()
            .position(|playlist| playlist.id == id)
    }

    fn choose_local_playlist_cover(&mut self, id: u64, ctx: &egui::Context) {
        if self.playlist_cover_picker.is_some() || self.local_playlist_index(id).is_none() {
            return;
        }
        match self.backend.choose_playlist_cover(ctx.clone()) {
            Ok(receiver) => {
                self.playlist_cover_picker = Some(PlaylistCoverPicker {
                    playlist: id,
                    receiver,
                })
            }
            Err(error) => self.toast_error(error),
        }
    }

    fn finish_local_playlist_cover(&mut self, ctx: &egui::Context) {
        let Some(picker) = &mut self.playlist_cover_picker else {
            return;
        };
        let id = picker.playlist;
        let result = match picker.receiver.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Empty) => return,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err("Couldn’t open the image picker.".into())
            }
        };
        self.playlist_cover_picker = None;
        match result {
            Ok(Some(cover)) => self.set_local_playlist_cover(id, Some(cover), ctx),
            Ok(None) => {}
            Err(error) => self.toast_error(error),
        }
    }

    fn set_local_playlist_cover(&mut self, id: u64, cover: Option<u64>, ctx: &egui::Context) {
        if let Some(index) = self.local_playlist_index(id) {
            let previous = std::mem::replace(
                &mut self.settings.local_playlists[index].custom_cover,
                cover,
            );
            if previous == cover {
                return;
            }
            if self.write_local_playlists() {
                if let Some(previous) = previous {
                    ctx.forget_image(&crate::images::playlist_cover_url(previous));
                    self.backend.delete_playlist_cover(previous);
                }
                self.toast(if cover.is_some() {
                    "Playlist cover saved"
                } else {
                    "Custom cover removed"
                });
                return;
            }
            self.settings.local_playlists[index].custom_cover = previous;
        }
        if let Some(cover) = cover {
            self.backend.delete_playlist_cover(cover);
        }
    }

    fn refresh_local_playlist_artwork(&mut self, id: u64, ctx: &egui::Context) {
        let Some(index) = self.local_playlist_index(id) else {
            return;
        };
        let playlist = &self.settings.local_playlists[index];
        let thumbnails = playlist
            .tracks
            .iter()
            .flat_map(|track| track.artwork_ids())
            .filter_map(crate::images::youtube_thumbnail_url);
        let spotify_art = playlist.tracks.iter().filter_map(|track| {
            track
                .spotify_art
                .as_deref()
                .filter(|url| crate::local_playlists::spotify_cover_url(url))
                .map(str::to_owned)
        });
        let playing = self.playing_context_uri_str().is_some_and(|uri| {
            uri.strip_prefix("local:playlist:")
                .and_then(|value| value.parse().ok())
                == Some(id)
        });
        let current = playing
            .then(|| {
                self.local
                    .resolved_video_id
                    .as_deref()
                    .and_then(crate::images::youtube_thumbnail_url)
            })
            .flatten();
        let spotify_retrying = self.backend.art().retry_failed(ctx, spotify_art);
        let retrying = self
            .backend
            .art()
            .retry_failed(ctx, thumbnails.chain(current))
            || spotify_retrying;
        let needs_spotify_art = playlist.tracks.iter().any(|track| {
            track.spotify_id.is_some()
                && track
                    .spotify_art
                    .as_deref()
                    .is_none_or(|url| !crate::local_playlists::spotify_cover_url(url))
        }) || spotify_retrying;
        let source = playlist.spotify_source.clone();
        let name = playlist.name.clone();
        if needs_spotify_art
            && !self.offline
            && self.spotify_playlist_import.is_none()
            && self.playlist_link_import.is_none()
            && let Some(source) = source
        {
            let web = matches!(&self.spotify_web, WebSession::SignedIn { id, .. } if *id == source.account_id);
            let api = self.is_connected() && self.user_id() == Some(source.account_id.as_str());
            if web || (api && source.playlist_id != crate::local_playlists::LIKED_SONGS_ID) {
                self.local_playlist_error = None;
                self.dispatch_spotify_playlist_import(SpotifyPlaylistImport {
                    request: next_view_revision(),
                    name,
                    cover: None,
                    source,
                    replace: Some(id),
                    through_web: web,
                    artwork_only: true,
                });
                self.toast("Refreshing Spotify artwork");
                return;
            }
        }
        if retrying {
            self.toast("Retrying artwork downloads");
        } else if needs_spotify_art && playlist.spotify_source.is_some() && !self.offline {
            self.toast("Couldn't read the source playlist. Use the original Spotify account or try Recordings → Find matches.");
        } else if !self.offline
            && playlist
                .tracks
                .iter()
                .any(|track| track.spotify_art.is_none() && track.artwork_ids().next().is_none())
        {
            self.toast("For missing artwork, try Recordings → Find matches.");
        } else {
            self.toast("No artwork downloads to retry");
        }
    }

    fn find_local_playlist_matches(&mut self, id: u64) {
        if self.offline || self.local_playlist_matching.contains(&id) {
            return;
        }
        if !self.local_playlist_matching.is_empty() {
            self.toast("Another playlist is being matched.");
            return;
        }
        if self
            .spotify_playlist_import
            .as_ref()
            .is_some_and(|import| import.replace == Some(id))
        {
            self.toast("Wait for the Spotify refresh to finish.");
            return;
        }
        self.local_playlist_auto_match
            .retain(|(queued, _, _)| *queued != id);
        self.start_local_playlist_matching(id, None, true);
    }

    fn auto_match_local_playlist(
        &mut self,
        id: u64,
        spotify_ids: HashSet<String>,
        library_matching: bool,
    ) {
        if self.offline || spotify_ids.is_empty() {
            return;
        }
        if let Some((_, queued, library)) = self
            .local_playlist_auto_match
            .iter_mut()
            .find(|(queued, _, _)| *queued == id)
        {
            queued.extend(spotify_ids);
            *library |= library_matching;
        } else {
            self.local_playlist_auto_match
                .push_back((id, spotify_ids, library_matching));
        }
        self.start_next_local_playlist_auto_match();
    }

    fn start_next_local_playlist_auto_match(&mut self) {
        while self.local_playlist_matching.is_empty()
            && let Some((id, spotify_ids, library_matching)) =
                self.local_playlist_auto_match.pop_front()
        {
            self.start_local_playlist_matching(id, Some(&spotify_ids), library_matching);
        }
    }

    fn start_local_playlist_matching(
        &mut self,
        id: u64,
        spotify_ids: Option<&HashSet<String>>,
        library_matching: bool,
    ) {
        let Some(index) = self.local_playlist_index(id) else {
            return;
        };
        let tracks: Vec<_> = self.settings.local_playlists[index]
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| {
                track.selected.is_none()
                    && spotify_ids.is_none_or(|ids| {
                        track.spotify_id.as_ref().is_some_and(|id| ids.contains(id))
                    })
            })
            .map(|(index, track)| (index, track.clone()))
            .collect();
        if tracks.is_empty() {
            return;
        }
        self.local_playlist_matching.insert(id);
        self.local_playlist_progress = Some((0, tracks.len(), false));
        self.backend.send(Command::FindLocalPlaylistMatches {
            playlist: id,
            tracks,
            library_matching: library_matching
                && self.settings.local_playlists[index]
                    .spotify_source
                    .is_none(),
        });
    }

    fn finish_local_playlist_matching(&mut self, id: u64, tracks: Vec<LocalTrackMatches>) {
        self.local_playlist_matching.remove(&id);
        self.local_playlist_progress = None;
        let details_dirty = std::mem::take(&mut self.local_playlist_details_dirty);
        let Some(index) = self.local_playlist_index(id) else {
            return;
        };
        let playlist = &mut self.settings.local_playlists[index];
        let previous = playlist.tracks.clone();
        let mut failed = self.local_playlist_failed.remove(&id).unwrap_or_default();
        let mut metadata_failed = self
            .local_playlist_metadata_failed
            .remove(&id)
            .unwrap_or_default();
        let candidates = self.local_playlist_candidates.entry(id).or_default();
        candidates.resize_with(playlist.tracks.len(), || None);
        let mut searched = HashSet::new();
        let mut newly_failed = Vec::new();
        for reply in &tracks {
            if let Some(metadata) = &reply.metadata
                && let Some(track) = playlist.tracks.get_mut(reply.index)
            {
                track.apply_metadata(metadata);
            }
        }
        let ambiguous = crate::local_playlists::ambiguous_title_matches(&playlist.tracks);
        for reply in tracks {
            let row = reply.index;
            let Some(track) = playlist.tracks.get_mut(row) else {
                continue;
            };
            searched.insert(row);
            metadata_failed.remove(&row);
            match reply.search {
                LocalTrackSearch::Found {
                    candidates: options,
                    selected,
                } => {
                    if track.selected.is_none() && !ambiguous.contains(&row) {
                        track.selected = selected;
                    }
                    candidates[row] = Some(options);
                }
                LocalTrackSearch::YoutubeFailed => {
                    newly_failed.push(row);
                    candidates[row] = None;
                }
                LocalTrackSearch::SpotifyFailed(error) => {
                    metadata_failed.insert(row, error);
                    candidates[row] = None;
                }
            }
        }
        failed.retain(|row| !searched.contains(row));
        failed.extend(newly_failed);
        if !failed.is_empty() {
            failed.sort_unstable();
            self.local_playlist_failed.insert(id, failed);
        }
        if !metadata_failed.is_empty() {
            self.local_playlist_metadata_failed
                .insert(id, metadata_failed);
        }
        if (details_dirty || playlist.tracks != previous) && !self.write_local_playlists() {
            self.settings.local_playlists[index].tracks = previous;
            if details_dirty {
                self.mark_settings_dirty();
            }
        }
    }

    fn select_local_playlist_match(&mut self, id: u64, index: usize, candidate: usize) {
        let Some(candidate) = self
            .local_playlist_candidates
            .get(&id)
            .and_then(|tracks| tracks.get(index))
            .and_then(Option::as_ref)
            .and_then(|options| options.get(candidate))
        else {
            return;
        };
        if self.set_local_playlist_match(id, index, Some(candidate.clone()), false) {
            self.toast("Recording saved");
        }
    }

    fn use_local_playlist_suggestions(&mut self, id: u64) {
        if self.local_playlist_matching.contains(&id) || self.local_playlist_refreshing(id) {
            self.toast_error("Wait for the playlist to finish updating.");
            return;
        }
        let Some(index) = self.local_playlist_index(id) else {
            return;
        };
        let Some(options) = self.local_playlist_candidates.get(&id) else {
            return;
        };
        let tracks = &self.settings.local_playlists[index].tracks;
        let unsaved = tracks
            .iter()
            .filter(|track| track.selected.is_none())
            .count();
        let ambiguous = crate::local_playlists::ambiguous_title_matches(tracks);
        let chosen: Vec<_> = tracks
            .iter()
            .zip(options)
            .enumerate()
            .filter_map(|(index, (track, candidates))| {
                if track.selected.is_some() || ambiguous.contains(&index) {
                    return None;
                }
                let top = crate::alternate::bulk_suggestion(
                    &track.recording_query(),
                    candidates.as_deref()?,
                )?;
                Some((index, top.clone()))
            })
            .collect();
        if chosen.is_empty() {
            self.toast("No suggestions qualify. Choose recordings individually to use them.");
            return;
        }
        let saved = chosen.len();
        let result = self.change_local_playlist(id, |playlist| {
            for (index, recording) in chosen {
                playlist.tracks[index].selected = Some(recording);
            }
        });
        if result.is_ok() {
            let remaining = unsaved - saved;
            if remaining == 0 {
                self.toast(format!("Saved {saved} suggested recordings"));
            } else {
                self.toast(format!(
                    "Saved {saved} suggested recordings · {remaining} still unmatched"
                ));
            }
        }
    }

    fn set_local_playlist_match(
        &mut self,
        id: u64,
        index: usize,
        candidate: Option<crate::alternate::Candidate>,
        direct: bool,
    ) -> bool {
        let Some(playlist) = self.local_playlist_index(id) else {
            return false;
        };
        let Some(track) = self.settings.local_playlists[playlist]
            .tracks
            .get_mut(index)
        else {
            return false;
        };
        let previous = std::mem::replace(&mut track.selected, candidate);
        let previous_direct = std::mem::replace(&mut track.selected_direct, direct);
        if !self.write_local_playlists() {
            let track = &mut self.settings.local_playlists[playlist].tracks[index];
            track.selected = previous;
            track.selected_direct = previous_direct;
            return false;
        }
        self.pending_thumbnail_discards
            .extend(previous.map(|recording| recording.id));
        true
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        let dark = ctx.theme() == egui::Theme::Dark;
        let accent = self.settings.accent;
        if self.applied_dark != Some(dark) || self.applied_accent != Some(accent) {
            self.palette = if dark {
                Palette::dark()
            } else {
                Palette::light()
            }
            .with_accent(accent);
            theme::apply(ctx, &self.palette);
            crate::motion::apply(ctx, self.motion.reduced());
            self.applied_dark = Some(dark);
            self.applied_accent = Some(accent);
            self.accents.clear();
            self.accent_pending.clear();
            self.accent_retry_after.clear();
        }
    }

    fn sync_motion(&mut self, ctx: &egui::Context, now: Instant) {
        if self.motion.refresh(now) {
            crate::motion::apply(ctx, self.motion.reduced());
        }
    }

    fn handle_tray(&mut self) {
        let Some(commands) = self.tray.as_ref().map(TrayService::drain_commands) else {
            return;
        };
        for command in commands {
            match command {
                TrayCommand::Show => self.actions.push(Action::ShowWindow),
                TrayCommand::ShowHide => self.actions.push(if self.window_hidden {
                    Action::ShowWindow
                } else {
                    Action::HideWindow
                }),
                TrayCommand::PlayPause => self.actions.push(Action::TogglePlay),
                TrayCommand::Next => self.actions.push(Action::Next),
                TrayCommand::Previous => self.actions.push(Action::Previous),
                TrayCommand::Quit => self.actions.push(Action::Quit),
            }
        }
    }

    fn playing_after_queued_actions(&self) -> bool {
        let playing = self.believed_playing();
        let toggles = self
            .actions
            .iter()
            .filter(|action| matches!(action, Action::TogglePlay))
            .count();
        playing != (toggles % 2 == 1)
    }

    fn handle_control_commands(&mut self) {
        let Some(queue) = &self.control_commands else {
            return;
        };
        let commands: Vec<ControlCommand> =
            std::mem::take(&mut *queue.lock().unwrap_or_else(|p| p.into_inner()));
        for command in commands {
            let playing = self.playing_after_queued_actions();
            let action = match command {
                ControlCommand::Show => Some(Action::ShowWindow),
                ControlCommand::Quit => Some(Action::Quit),
                ControlCommand::PlayPause => Some(Action::TogglePlay),
                ControlCommand::Play => (!playing).then_some(Action::TogglePlay),
                ControlCommand::Pause => playing.then_some(Action::TogglePlay),
                ControlCommand::Next => Some(Action::Next),
                ControlCommand::Previous => Some(Action::Previous),
                ControlCommand::SeekBy(offset) => Some(Action::SeekBy(offset)),
                ControlCommand::VolumeBy(delta) => Some(Action::VolumeBy(delta)),
                ControlCommand::SetVolume(volume) => Some(Action::SetVolume(volume.min(100))),
                ControlCommand::ToggleMute => Some(Action::ToggleMute),
                ControlCommand::ToggleShuffle => Some(Action::ToggleShuffle),
                ControlCommand::CycleRepeat => Some(Action::CycleRepeat),
                ControlCommand::SetShuffle(shuffle) => Some(Action::SetShuffle(shuffle)),
                ControlCommand::SetRepeat(mode) => Some(Action::SetRepeat(mode)),
                ControlCommand::SeekTo(position) => Some(Action::Seek(position)),
                // Nothing playing is nothing to save, so the verb is a
                // no-op rather than an error the client has to handle.
                ControlCommand::ToggleSaved => {
                    self.now_playing().map(|now| Action::ToggleSaved(now.uri))
                }
                ControlCommand::PlayUri(uri) => Some(Action::PlayContext {
                    uri,
                    offset_uri: None,
                    offset_index: None,
                }),
                ControlCommand::Transfer(device_id) => Some(Action::Transfer(device_id)),
                ControlCommand::RefreshDevices => Some(Action::RefreshDevices),
            };
            if let Some(action) = action {
                self.actions.push(action);
            }
        }
    }

    fn handle_media_commands(&mut self) {
        let Some(commands) = self
            .media_controls
            .as_ref()
            .map(MediaService::drain_commands)
        else {
            return;
        };
        for command in commands {
            let playing = self.playing_after_queued_actions();
            let action = match command {
                MediaCommand::Play => (!playing).then_some(Action::TogglePlay),
                MediaCommand::Pause | MediaCommand::Stop => playing.then_some(Action::TogglePlay),
                MediaCommand::PlayPause => Some(Action::TogglePlay),
                MediaCommand::Next => Some(Action::Next),
                MediaCommand::Previous => Some(Action::Previous),
                MediaCommand::SeekBy(offset) => Some(Action::SeekBy(offset)),
                MediaCommand::SetPosition {
                    track_uri,
                    position_ms,
                } => self
                    .now_playing()
                    .filter(|now| now.uri == track_uri)
                    .map(|_| Action::Seek(position_ms)),
                MediaCommand::SetVolume(volume) => Some(Action::SetVolume(
                    (volume.clamp(0.0, 1.0) * 100.0).round() as u8,
                )),
                MediaCommand::SetShuffle(shuffle) => Some(Action::SetShuffle(shuffle)),
                MediaCommand::SetRepeat(mode) => Some(Action::SetRepeat(mode)),
                MediaCommand::OpenUri(uri) => Some(Action::PlayContext {
                    uri,
                    offset_uri: None,
                    offset_index: None,
                }),
                MediaCommand::Raise => Some(Action::ShowWindow),
                MediaCommand::Quit => Some(Action::Quit),
            };
            if let Some(action) = action {
                self.actions.push(action);
            }
        }
    }

    fn sync_discord(&mut self, now: Option<&NowPlaying>) {
        if !self.settings.discord_presence {
            if let Some(discord) = &mut self.discord {
                discord.show(None);
            }
            return;
        }
        let presence = now
            .filter(|now| now.local && now.playing)
            .map(|now| Presence::from_now_playing(now, self.local.resolved_video_id.as_deref()));
        self.discord
            .get_or_insert_with(DiscordPresence::spawn)
            .show(presence);
    }

    fn sync_media_controls(&mut self) {
        let now = self.now_playing();
        let playing = now.as_ref().is_some_and(|now| now.playing);
        let state = match &now {
            Some(now) => MediaState {
                playback: if now.playing {
                    Playback::Playing
                } else if now.loading {
                    Playback::Loading
                } else {
                    Playback::Paused
                },
                track: Some(MediaTrack {
                    uri: now.uri.clone(),
                    title: now.title.clone(),
                    artists: now
                        .artists
                        .iter()
                        .map(|artist| artist.name.clone())
                        .collect(),
                    album: now.album_name.clone(),
                    art_url: now.art_url.clone(),
                    duration_ms: now.duration_ms,
                }),
                position_ms: now.position_ms,
                volume: f64::from(now.volume_percent) / 100.0,
                shuffle: now.shuffle,
                repeat: now.repeat,
                can_control: now.can_control,
            },
            None => MediaState::default(),
        };
        if let Some(controls) = &mut self.media_controls {
            controls.update(state);
        }
        if let Some(tray) = &mut self.tray {
            tray.set_playing(playing);
        }
        self.sync_discord(now.as_ref());
        if let Some(slot) = &self.control_now_playing {
            let snapshot = self.control_snapshot(now.as_ref());
            let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
            if *slot != snapshot {
                *slot = snapshot;
            }
        }
        if self.control_devices_stale
            && let Some(slot) = self.control_devices.clone()
        {
            let snapshot = self.control_devices_snapshot();
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = snapshot;
            self.control_devices_stale = false;
        }
    }

    /// One line for the control channel's `nowplaying` verb: tab-separated
    /// `state, title, artists, album, position_ms, duration_ms, volume,
    /// shuffle, repeat, art_url, saved, device`, or
    /// [`crate::single_instance::NOTHING_PLAYING`].
    ///
    /// The last three are what a Stream Deck key needs and a media key does
    /// not: something to draw, whether the heart is filled, and where the
    /// sound is coming out. They are appended rather than woven in, so a
    /// script written against the older nine fields still reads correctly.
    fn control_snapshot(&self, now: Option<&NowPlaying>) -> String {
        let Some(now) = now else {
            return crate::single_instance::NOTHING_PLAYING.to_owned();
        };
        let state = if now.playing { "playing" } else { "paused" };
        // Not every track has been looked up yet; say so rather than
        // claiming an unsaved track the client would draw as a hollow heart
        // and then watch fill in a moment later.
        let saved = match self.is_saved(&now.uri) {
            Some(true) => "yes",
            Some(false) => "no",
            None => "unknown",
        };
        // Local playback is this computer, which Spotify has not named in
        // the snapshot because it is not a remote device.
        let device = match (&now.device_name, now.local) {
            (Some(name), _) => name.as_str(),
            (None, true) => self.settings.device_name.as_str(),
            (None, false) => "",
        };
        // Tabs separate the fields, so a tab inside one would shift the rest.
        // This runs every frame, and titles almost never contain one, so the
        // usual answer borrows rather than allocating a copy per field.
        fn clean(text: &str) -> std::borrow::Cow<'_, str> {
            match text.contains('\t') {
                true => std::borrow::Cow::Owned(text.replace('\t', " ")),
                false => std::borrow::Cow::Borrowed(text),
            }
        }
        format!(
            "{state}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{saved}\t{}",
            clean(&now.title),
            clean(&now.subtitle),
            clean(&now.album_name),
            now.position_ms,
            now.duration_ms,
            now.volume_percent,
            if now.shuffle { "on" } else { "off" },
            now.repeat.api_name(),
            clean(now.art_url.as_deref().unwrap_or_default()),
            clean(device),
        )
    }

    /// One line for the control channel's `devices` verb: the Spotify
    /// Connect devices the app last saw, as JSON.
    ///
    /// JSON rather than the tab-separated shape `nowplaying` uses because
    /// there are several of them and a device carries a name its owner
    /// chose, which is exactly the kind of free text a hand-rolled
    /// separator gets wrong.
    fn control_devices_snapshot(&self) -> String {
        let devices: Vec<_> = self
            .devices
            .iter()
            .filter_map(|device| {
                Some(serde_json::json!({
                    "id": device.id.as_deref()?,
                    "name": device.name,
                    "kind": device.kind,
                    "active": device.is_active,
                }))
            })
            .collect();
        serde_json::to_string(&devices)
            .unwrap_or_else(|_| crate::single_instance::NO_DEVICES.to_owned())
    }

    // ---- loading ---------------------------------------------------------------

    fn load_playlists(&mut self) {
        if self.library.playlist_fetch.loading {
            return;
        }
        if self.library.playlists.get().is_none() {
            self.library.playlists = Loadable::Loading;
        } else {
            self.library.playlists_cached = true;
        }
        self.library.playlist_fetch.reset();
        self.library.playlists_generation += 1;
        self.fill_ahead(Page::Home, false);
    }

    /// Asks for the next pages of a list, several at a time: eagerly once
    /// a page lands, up to a bound, and without the bound when the
    /// listener scrolls or sorts, which means the whole list.
    fn fill_ahead(&mut self, page: Page, eager: bool) {
        let limit = if eager { EAGER_ITEMS } else { u32::MAX };
        match page {
            Page::LikedSongs => {
                for offset in self.library.liked.fill_ahead(PAGE_WINDOW, limit) {
                    self.backend.api(ApiRequest::SavedTracks {
                        offset,
                        revision: self.saved_revision,
                    });
                }
            }
            Page::Albums => {
                for offset in self.library.albums.fill_ahead(PAGE_WINDOW, limit) {
                    self.backend.api(ApiRequest::SavedAlbums {
                        offset,
                        revision: self.saved_revision,
                    });
                }
            }
            Page::Podcasts => {
                for offset in self.library.shows.fill_ahead(PAGE_WINDOW, limit) {
                    self.backend.api(ApiRequest::SavedShows {
                        offset,
                        revision: self.saved_revision,
                    });
                }
            }
            Page::Episodes => {
                for offset in self.library.episodes.fill_ahead(PAGE_WINDOW, limit) {
                    self.backend.api(ApiRequest::SavedEpisodes {
                        offset,
                        revision: self.saved_revision,
                    });
                }
            }
            Page::Playlist(id) => {
                if let Some(page) = self.playlist_pages.get_mut(&id) {
                    if page.cache_complete || page.cache_provisional {
                        return;
                    }
                    let generation = page.generation;
                    for offset in page.items.fill_ahead(PAGE_WINDOW, limit) {
                        self.backend.api(ApiRequest::PlaylistItems {
                            id: id.clone(),
                            offset,
                            generation,
                        });
                    }
                }
            }
            Page::Album(id) => {
                if let Some(page) = self.album_pages.get_mut(&id) {
                    for offset in page.tracks.fill_ahead(PAGE_WINDOW, limit) {
                        self.backend.api(ApiRequest::AlbumTracks {
                            id: id.clone(),
                            offset,
                        });
                    }
                }
            }
            Page::Show(id) => {
                if let Some(page) = self.show_pages.get_mut(&id) {
                    for offset in page.episodes.fill_ahead(PAGE_WINDOW, limit) {
                        self.backend.api(ApiRequest::ShowEpisodes {
                            id: id.clone(),
                            offset,
                        });
                    }
                }
            }
            Page::Home => {
                for offset in self
                    .library
                    .playlist_fetch
                    .fill_ahead(PAGE_WINDOW, u32::MAX)
                {
                    self.backend.api(ApiRequest::MyPlaylists {
                        offset,
                        generation: self.library.playlists_generation,
                        revision: self.saved_revision,
                    });
                }
            }
            _ => {}
        }
    }

    /// The playlist list as last written to disk, shown until the live
    /// list is in.
    fn adopt_library_cache(&mut self, account_id: &str, playlists: Vec<Playlist>) {
        if self.user_id() != Some(account_id)
            || self.library.playlists.get().is_some()
            || self.library.playlist_fetch.is_complete()
        {
            return;
        }
        for playlist in &playlists {
            self.adopt_saved(&playlist.uri, 0);
        }
        self.library.playlists = Loadable::Loaded(playlists);
        self.library.playlists_cached = true;
    }

    /// Liked Songs as last written to disk, shown until the live first
    /// page says whether they still hold.
    fn adopt_liked_cache(&mut self, account_id: &str, items: Vec<SavedTrack>) {
        if self.user_id() != Some(account_id) || self.library.liked.loaded_once {
            return;
        }
        for item in &items {
            self.adopt_saved(&item.track.uri, 0);
        }
        self.library.liked.set_cached(items);
        self.library.liked_cached = true;
    }

    pub fn ensure_loaded(&mut self, page: Page) {
        if !self.is_connected() {
            return;
        }
        match page {
            Page::Home => self.load_home(false),
            Page::TopSongs => self.load_top_songs(false),
            Page::Search | Page::ImportedPlaylist(_) => {}
            Page::LikedSongs => {
                if !self.library.liked.loaded_once {
                    self.load_more(Page::LikedSongs);
                    self.backend.send(Command::LoadLikedCache);
                }
            }
            Page::Albums => {
                if !self.library.albums.loaded_once {
                    self.load_more(Page::Albums);
                }
            }
            Page::Artists => {
                if !self.library.artists.loaded_once {
                    self.load_more(Page::Artists);
                }
            }
            Page::Podcasts => {
                if !self.library.shows.loaded_once {
                    self.load_more(Page::Podcasts);
                }
            }
            Page::Episodes => {
                if !self.library.episodes.loaded_once {
                    self.load_more(Page::Episodes);
                }
            }
            Page::Playlist(id) => {
                let needs_generation = self
                    .playlist_pages
                    .get(&id)
                    .is_none_or(|page| page.generation == 0);
                if needs_generation {
                    self.load_generation += 1;
                    self.playlist_pages
                        .entry(id.clone())
                        .or_default()
                        .generation = self.load_generation;
                }
                let page = self.playlist_pages.entry(id.clone()).or_default();
                let generation = page.generation;
                if page.playlist.needs_load() {
                    page.playlist = Loadable::Loading;
                    self.backend.api(ApiRequest::Playlist {
                        id: id.clone(),
                        generation,
                    });
                }
                if !page.items.loaded_once && page.items.can_load_more() {
                    page.items.begin(0);
                    self.backend.api(ApiRequest::PlaylistItems {
                        id: id.clone(),
                        offset: 0,
                        generation,
                    });
                    // The disk may hold the whole list already; it is
                    // adopted only if Spotify's snapshot still matches.
                    self.backend.send(Command::LoadPlaylistCache {
                        id: id.clone(),
                        generation,
                    });
                }
                self.request_contains(vec![format!("spotify:playlist:{id}")]);
            }
            Page::Album(id) => {
                let page = self.album_pages.entry(id.clone()).or_default();
                if page.album.needs_load() {
                    page.album = Loadable::Loading;
                    self.backend.api(ApiRequest::Album { id: id.clone() });
                }
                self.request_contains(vec![format!("spotify:album:{id}")]);
            }
            Page::Artist(id) => {
                let page = self.artist_pages.entry(id.clone()).or_default();
                if page.artist.needs_load() {
                    page.artist = Loadable::Loading;
                    self.backend.api(ApiRequest::Artist { id: id.clone() });
                }
                let filter = page.filter;
                self.load_artist_albums(&id, filter);
                if page_related_needs_load(&self.artist_pages, &id) {
                    if let Some(page) = self.artist_pages.get_mut(&id) {
                        page.related = Loadable::Loading;
                    }
                    self.backend
                        .api(ApiRequest::RelatedArtists { id: id.clone() });
                }
                self.request_contains(vec![format!("spotify:artist:{id}")]);
            }
            Page::Show(id) => {
                let page = self.show_pages.entry(id.clone()).or_default();
                if page.show.needs_load() {
                    page.show = Loadable::Loading;
                    self.backend.api(ApiRequest::Show { id: id.clone() });
                }
                self.request_contains(vec![format!("spotify:show:{id}")]);
            }
            Page::Queue => self.refresh_queue(true),
            Page::Settings => {}
            Page::Stats => {
                if !self.history_loaded && self.history_clear.is_none() && self.user_id().is_some()
                {
                    self.load_history();
                }
            }
        }
    }

    fn load_history(&mut self) {
        self.history_request_id += 1;
        self.backend.send(Command::LoadHistory {
            request_id: self.history_request_id,
            revision: self.history_revision,
        });
    }

    /// The listening summary for the chosen period, rebuilt only when the
    /// period, the plays or the day change.
    pub fn stats_summary(&mut self) -> std::sync::Arc<crate::history::Summary> {
        let period = self.stats_period;
        let today = jiff::ZonedDateTime::now().date();
        if let Some((held, count, day, summary)) = &self.stats_cache
            && *held == period
            && *count == self.plays.len()
            && *day == today
        {
            return std::sync::Arc::clone(summary);
        }
        let summary =
            std::sync::Arc::new(crate::history::summarize(&self.plays, period, unix_now()));
        self.stats_cache = Some((
            period,
            self.plays.len(),
            today,
            std::sync::Arc::clone(&summary),
        ));
        summary
    }

    /// Times the playing song towards a counted play: thirty seconds of
    /// playing, or half of a shorter song, once per run through it. A song
    /// started over counts again.
    fn note_play(&mut self) {
        let Some(now) = self.now_playing() else {
            self.play_clock = None;
            return;
        };
        if now.is_episode {
            return;
        }
        let counts_at = if now.duration_ms > 0 {
            crate::history::COUNTS_AFTER_MS.min(now.duration_ms / 2)
        } else {
            crate::history::COUNTS_AFTER_MS
        };
        let clock = match &mut self.play_clock {
            Some(clock) if clock.uri == now.uri => clock,
            _ => self.play_clock.insert(PlayClock {
                uri: now.uri.clone(),
                recorded: false,
                last_position_ms: now.position_ms,
                played: Duration::ZERO,
                last_seen: None,
            }),
        };
        if clock.recorded && now.position_ms < 5_000 && clock.last_position_ms > counts_at {
            clock.recorded = false;
            clock.played = Duration::ZERO;
        }
        let advanced = Duration::from_millis(u64::from(
            now.position_ms.saturating_sub(clock.last_position_ms),
        ));
        clock.last_position_ms = now.position_ms;
        let seen = Instant::now();
        if now.playing {
            if let Some(last) = clock.last_seen {
                clock.played += seen.duration_since(last).min(advanced + PLAY_CLOCK_SLACK);
            }
            clock.last_seen = Some(seen);
        } else {
            clock.last_seen = None;
        }
        if clock.recorded || clock.played < Duration::from_millis(u64::from(counts_at)) {
            return;
        }
        clock.recorded = true;
        let record = crate::history::PlayRecord {
            at: unix_now(),
            uri: now.uri.clone(),
            name: now.title.clone(),
            artists: now
                .artists
                .iter()
                .map(|artist| artist.name.clone())
                .collect(),
            artist_ids: now.artists.iter().map(|artist| artist.id.clone()).collect(),
            album: now.album_name.clone(),
            album_id: now.album_id.clone(),
            image: now.art_small.clone().or_else(|| now.art_url.clone()),
            duration_ms: now.duration_ms,
        };
        self.history_revision += 1;
        if !self.offline {
            self.backend.send(Command::RecordPlay {
                record: Box::new(record.clone()),
                revision: self.history_revision,
            });
        }
        self.plays.push(record);
        self.stats_cache = None;
        if !self.history_loaded && self.history_clear.is_none() && self.user_id().is_some() {
            self.load_history();
        }
    }

    fn load_artist_albums(&mut self, id: &str, filter: DiscographyFilter) {
        let Some(page) = self.artist_pages.get_mut(id) else {
            return;
        };
        let list = page.albums.entry(filter.groups().to_string()).or_default();
        if !list.loaded_once && list.can_load_more() {
            list.begin(0);
            self.backend.api(ApiRequest::ArtistAlbums {
                id: id.to_string(),
                groups: filter.groups().to_string(),
                offset: 0,
            });
        }
    }

    fn load_home(&mut self, force: bool) {
        if self.home.requested
            && !force
            && self
                .home
                .loaded_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(600))
        {
            return;
        }
        self.home.requested = true;
        self.home.loaded_at = Some(Instant::now());
        self.home.generation += 1;
        let generation = self.home.generation;
        if self.home.recently_played.get().is_none() {
            self.home.recently_played = Loadable::Loading;
        }
        if self.home.top_artists.get().is_none() {
            self.home.top_artists = Loadable::Loading;
        }
        if self.home.top_tracks.get().is_none() {
            self.home.top_tracks = Loadable::Loading;
        }
        self.backend.api(ApiRequest::RecentlyPlayed { generation });
        self.backend.api(ApiRequest::TopArtists { generation });
        self.backend.api(ApiRequest::TopTracks {
            offset: 0,
            full: false,
            generation,
            read_cache: false,
        });
        self.home.discover_pending.clear();
        for term in DISCOVER_TERMS {
            self.home
                .discover_pending
                .insert((*term).to_string(), Loadable::Loading);
            if !self.home.discover.contains_key(*term) {
                self.home
                    .discover
                    .insert((*term).to_string(), Loadable::Loading);
            }
            self.backend.api(ApiRequest::Discover {
                term: (*term).to_string(),
                generation,
            });
        }
    }

    fn load_top_songs(&mut self, force: bool) {
        if !force && (self.home.top_songs_loading || self.home.top_songs_complete) {
            return;
        }
        self.home.top_songs = Loadable::Loading;
        self.home.top_songs_loading = true;
        self.home.top_songs_complete = false;
        self.home.top_songs_generation += 1;
        self.backend.api(ApiRequest::TopTracks {
            offset: 0,
            full: true,
            generation: self.home.top_songs_generation,
            read_cache: !force,
        });
    }

    pub fn load_more(&mut self, page: Page) {
        match page {
            Page::LikedSongs
            | Page::Albums
            | Page::Podcasts
            | Page::Episodes
            | Page::Playlist(_)
            | Page::Album(_)
            | Page::Show(_)
            | Page::Home => self.fill_ahead(page, false),
            Page::Artists => {
                let list = &mut self.library.artists;
                if list.can_load_more() {
                    list.loading = true;
                    self.backend.api(ApiRequest::FollowedArtists {
                        after: list.after.clone(),
                        revision: self.saved_revision,
                    });
                }
            }
            _ => {}
        }
    }

    fn reload(&mut self, page: Page) {
        match &page {
            Page::Home => self.load_home(true),
            Page::TopSongs => self.load_top_songs(true),
            Page::Search => {
                self.search.typed_at = None;
                self.search.committed.clear();
                self.run_search(self.search.query.trim().to_string());
            }
            Page::LikedSongs => self.library.liked.reset(),
            Page::Albums => self.library.albums.reset(),
            Page::Artists => self.library.artists.reset(),
            Page::Podcasts => self.library.shows.reset(),
            Page::Episodes => self.library.episodes.reset(),
            Page::Playlist(id) => {
                if let Some(playlist) = self.playlist_pages.get_mut(id) {
                    self.load_generation += 1;
                    playlist.generation = self.load_generation;
                    playlist.items.reset();
                    playlist.items.begin(0);
                    playlist.cache_complete = false;
                    playlist.cache_provisional = false;
                    playlist.cache_snapshot = None;
                    playlist.held_live.clear();
                    playlist.pending_cache = None;
                    self.backend.api(ApiRequest::Playlist {
                        id: id.clone(),
                        generation: playlist.generation,
                    });
                    self.backend.api(ApiRequest::PlaylistItems {
                        id: id.clone(),
                        offset: 0,
                        generation: playlist.generation,
                    });
                    return;
                }
            }
            Page::Album(id) => {
                self.album_pages.remove(id);
            }
            Page::Artist(id) => {
                self.artist_pages.remove(id);
            }
            Page::Show(id) => {
                self.show_pages.remove(id);
            }
            Page::Queue => self.queue = Loadable::NotLoaded,
            _ => {}
        }
        self.ensure_loaded(page);
    }

    fn poll_remote(&mut self, _immediate: bool) {
        if !self.allows_spotify_player_api() {
            return;
        }
        self.remote_poll_pending = true;
        self.remote_polled_at = Instant::now();
        self.remote_poll_seq += 1;
        self.backend.api(ApiRequest::PlaybackState {
            seq: self.remote_poll_seq,
        });
    }

    fn refresh_devices(&mut self) {
        if !self.allows_spotify_player_api() || self.devices_loading {
            return;
        }
        self.devices_loading = true;
        self.backend.api(ApiRequest::Devices);
    }

    fn set_local_queue(&mut self) {
        self.queue = Loadable::Loaded(queue_from_local(&self.local, &self.track_cache));
        self.queue_revision = self.local.queue_revision;
    }

    fn refresh_queue(&mut self, force: bool) {
        if self.alternate_local() {
            self.set_local_queue();
            self.queue_fetched_at = Some(Instant::now());
            return;
        }
        if !self.allows_spotify_player_api() {
            return;
        }
        if self.queue.is_loading() && !force {
            return;
        }
        if !matches!(self.queue, Loadable::Loaded(_)) {
            self.queue = Loadable::Loading;
        }
        self.queue_fetched_at = Some(Instant::now());
        self.backend.api(ApiRequest::Queue);
    }

    fn run_search(&mut self, query: String) {
        if query.is_empty() {
            self.search.results = Loadable::NotLoaded;
            self.search.committed.clear();
            self.search.catalogue_pending = false;
            self.search.playlists_pending = false;
            self.backend.send(Command::CancelSearch);
            return;
        }
        if query == self.search.committed && !self.search.results.needs_load() {
            return;
        }
        self.search.serial += 1;
        self.search.committed = query.clone();
        self.search.committed_run = None;
        self.search.catalogue_pending = true;
        self.search.playlists_pending = true;
        if self.search.results.get().is_none() {
            self.search.results = Loadable::Loading;
        }
        self.backend.api(ApiRequest::Search {
            query,
            serial: self.search.serial,
        });
    }

    fn run_typed_search(&mut self, query: String) {
        let serial = self.search.serial;
        self.run_search(query);
        if self.search.serial != serial {
            self.search.committed_run = Some((self.search.edit_run, true));
        }
    }

    fn submit_typed_search(&mut self, query: String) {
        let run = self.search.edit_run;
        self.search.edit_run += 1;
        let committing = !query.is_empty();
        self.run_search(query);
        if committing {
            self.search.committed_run = Some((run, false));
        }
    }

    fn remember_search(&mut self, query: &str) {
        let query = query.trim();
        if let Some((run, typing)) = self.search.committed_run
            && self.search.typed_entry != Some((run, query.to_string()))
        {
            if let Some((entry_run, entry)) = self.search.typed_entry.take()
                && entry_run == run
                && (query.starts_with(entry.as_str()) || entry.starts_with(query))
                && self.settings.search_history.first() == Some(&entry)
            {
                self.settings.search_history.remove(0);
            }
            let added = !self
                .settings
                .search_history
                .iter()
                .any(|entry| entry == query);
            self.search.typed_entry = (typing && added).then(|| (run, query.to_string()));
        }
        self.settings.remember_search(query);
        self.settings_dirty = true;
    }

    /// One half of a search has landed. The first half of a search
    /// replaces whatever an older search left on the page; the second
    /// fills in beside it. A failed half leaves the other's answers up and
    /// only turns the page red when nothing at all arrived.
    fn absorb_search_half(
        &mut self,
        query: &str,
        serial: u64,
        result: Result<crate::api::models::SearchResults, crate::api::ApiError>,
        playlists: bool,
    ) {
        if serial != self.search.serial || query != self.search.committed {
            return;
        }
        if playlists {
            self.search.playlists_pending = false;
        } else {
            self.search.catalogue_pending = false;
        }
        match result {
            Ok(half) => {
                if !playlists {
                    let uris: Vec<String> = half
                        .tracks
                        .iter()
                        .flat_map(|page| page.items.iter())
                        .map(|track| track.uri.clone())
                        .collect();
                    self.request_contains(uris);
                    self.remember_search(query);
                }
                let same_search = self.search.results_serial == serial;
                match self.search.results.get_mut().filter(|_| same_search) {
                    Some(existing) => {
                        if playlists {
                            existing.playlists = half.playlists;
                        } else {
                            existing.tracks = half.tracks;
                            existing.artists = half.artists;
                            existing.albums = half.albums;
                            existing.shows = half.shows;
                            existing.episodes = half.episodes;
                        }
                    }
                    None => {
                        self.search.results = Loadable::Loaded(half);
                        self.search.results_serial = serial;
                    }
                }
            }
            Err(error) => {
                if self.search.results.get().is_none() && !self.search.pending() {
                    self.search.results = Loadable::Failed(error.to_string());
                }
            }
        }
    }

    /// Asks Spotify whether these items are in the library, in batches.
    /// Resolve adder ids that have no known name yet.
    pub fn request_user_names(&mut self, ids: Vec<String>) {
        let unknown = unique_unknown_user_ids(&self.user_names, ids);
        if unknown.is_empty() {
            return;
        }
        for id in &unknown {
            self.set_user_name(id.clone(), None);
        }
        self.backend.send(Command::UserNames(unknown));
    }

    pub fn request_contains(&mut self, uris: Vec<String>) {
        let mut batch = Vec::new();
        let mut revisions = Vec::new();
        for uri in uris {
            if uri.is_empty()
                || self.saved.contains_key(&uri)
                || self.saved_pending.contains_key(&uri)
                || uri.starts_with("spotify:local")
                || uri.starts_with("oxidify:local:")
            {
                continue;
            }
            let revision = self.saved_revisions.get(&uri).copied().unwrap_or(0);
            self.saved_pending.insert(uri.clone(), revision);
            batch.push(uri);
            revisions.push(revision);
            if batch.len() == CONTAINS_BATCH {
                self.backend.api(ApiRequest::Contains {
                    uris: std::mem::take(&mut batch),
                    revisions: std::mem::take(&mut revisions),
                });
            }
        }
        if !batch.is_empty() {
            self.backend.api(ApiRequest::Contains {
                uris: batch,
                revisions,
            });
        }
    }

    // ---- api responses -------------------------------------------------------

    fn handle_api(&mut self, response: ApiResponse) {
        match response {
            ApiResponse::Me(result) => match result {
                Ok(user) => {
                    self.user = Some(user);
                    self.loading_account_toasted = false;
                    // The library as last seen shows now; Spotify's answer
                    // replaces it when it lands.
                    if self.library.playlists.get().is_none() {
                        self.backend.send(Command::LoadLibraryCache);
                    }
                    self.start_playback_after_profile();
                    if self.allows_spotify_player_api() {
                        self.poll_remote(true);
                    }
                    let page = self.page().clone();
                    self.ensure_loaded(page);
                    if let Some(now) = self.now_playing() {
                        self.request_contains(vec![now.uri]);
                    }
                    if let Some(request) = self.queued_play.take() {
                        self.play_request(request, false);
                    }
                }
                Err(error) => {
                    if matches!(error, crate::api::ApiError::SignInExpired { .. }) {
                        self.auth = AuthStatus::Failed(
                            "Your Spotify sign-in expired. Please sign in again.".into(),
                        );
                    } else {
                        self.toast_error(format!("Couldn't load your profile: {error}"));
                    }
                }
            },
            ApiResponse::Devices(result) => {
                self.devices_loading = false;
                self.devices_fetched_at = Some(Instant::now());
                match result {
                    Ok(devices) => {
                        self.devices = devices;
                        self.control_devices_stale = true;
                        if let Some((name, since)) = self.pending_transfer_to.clone() {
                            let matching = self
                                .devices
                                .iter()
                                .find(|device| device.name == name)
                                .and_then(|device| device.id.clone());
                            if since.elapsed() > Duration::from_secs(20) {
                                self.pending_transfer_to = None;
                            } else if let Some(id) = matching {
                                self.pending_transfer_to = None;
                                self.transfer(id);
                            } else {
                                self.devices_fetched_at = None;
                            }
                        }
                        if let Some(selected) = &self.selected_device
                            && !self
                                .devices
                                .iter()
                                .any(|device| device.id.as_deref() == Some(selected.as_str()))
                        {
                            self.selected_device = None;
                        }
                    }
                    Err(error) if error.is_premium_required() && !self.is_confirmed_premium() => {
                        self.apply_free_alternate_mode();
                    }
                    Err(error) => self.toast_error(format!("Couldn't list devices: {error}")),
                }
            }
            ApiResponse::PlaybackState { seq, result } => {
                if seq != self.remote_poll_seq {
                    // An older poll finishing late describes the past.
                    return;
                }
                self.remote_poll_pending = false;
                match result {
                    Ok(state) => {
                        let previous_uri = self.remote.as_ref().and_then(|remote| {
                            remote
                                .state
                                .item
                                .as_ref()
                                .map(|item| item.uri().to_string())
                        });
                        let previous_shuffle = self
                            .remote
                            .as_ref()
                            .map(|remote| remote.state.shuffle_state);
                        self.remote = state.map(|state| RemoteSnapshot {
                            state,
                            received_at: Instant::now(),
                        });
                        if let (Some(previous), Some(current)) = (
                            previous_shuffle,
                            self.remote
                                .as_ref()
                                .map(|remote| remote.state.shuffle_state),
                        ) && previous != current
                            && self
                                .shuffle_set_at
                                .is_none_or(|at| at.elapsed() > Duration::from_secs(5))
                        {
                            // Toggled on another device; that is the
                            // listener's setting too.
                            self.shuffle_wanted = current;
                        }
                        if let Some(context) = self
                            .remote
                            .as_ref()
                            .and_then(|remote| remote.state.context.as_ref())
                            .map(|context| context.uri.clone())
                        {
                            // Mid-takeover the cluster still names the old
                            // context; noting that would dance the sidebar
                            // back and forth.
                            let stale = self.assumed_context.as_ref().is_some_and(|assumed| {
                                assumed.at.elapsed() < ASSUMED_CONTEXT_HOLD
                                    && assumed.uri != context
                            });
                            if !stale {
                                self.note_recent_context(&context);
                            }
                        }
                        let uri = self.remote.as_ref().and_then(|remote| {
                            remote
                                .state
                                .item
                                .as_ref()
                                .map(|item| item.uri().to_string())
                        });
                        if let Some(remote) = &self.remote
                            && let Some(device) = &remote.state.device
                            && device.id.is_some()
                        {
                            for known in &mut self.devices {
                                let active = known.id == device.id;
                                let volume = if active {
                                    device.volume_percent
                                } else {
                                    known.volume_percent
                                };
                                if known.is_active != active || known.volume_percent != volume {
                                    known.is_active = active;
                                    known.volume_percent = volume;
                                    self.control_devices_stale = true;
                                }
                            }
                        }
                        if let Some((wanted, _)) = self.optimistic_playing
                            && !self.local.is_active()
                            && self
                                .remote
                                .as_ref()
                                .is_some_and(|remote| remote.state.is_playing == wanted)
                        {
                            self.optimistic_playing = None;
                        }
                        if uri != previous_uri && !self.local.is_active() {
                            self.on_now_playing_changed();
                        }
                        self.resume_deferred_lyrics();
                    }
                    Err(error) if error.is_premium_required() && !self.is_confirmed_premium() => {
                        self.apply_free_alternate_mode();
                    }
                    Err(error) => log::debug!("playback state unavailable: {error}"),
                }
            }
            ApiResponse::Queue(result) => {
                if let Err(error) = &result
                    && error.is_premium_required()
                    && !self.is_confirmed_premium()
                {
                    self.apply_free_alternate_mode();
                    self.set_local_queue();
                    self.queue_fetched_at = Some(Instant::now());
                    return;
                }
                if self.alternate_local() {
                    return;
                }
                self.queue = Loadable::from_result(result);
                self.queue_revision = 0;
                if let Some(queue) = self.queue.get() {
                    let uris: Vec<String> = queue
                        .queue
                        .iter()
                        .map(|item| item.uri().to_string())
                        .collect();
                    self.request_contains(uris);
                }
            }
            ApiResponse::RecentlyPlayed { generation, result } => {
                if generation != self.home.generation {
                    return;
                }
                if let Ok(history) = &result {
                    // Oldest first, so the newest ends up at the front.
                    let contexts: Vec<String> = history
                        .iter()
                        .rev()
                        .filter_map(|play| play.context.as_ref().map(|context| context.uri.clone()))
                        .collect();
                    for context in contexts {
                        self.note_recent_context(&context);
                    }
                }
                self.home.recently_played.refresh(result);
            }
            ApiResponse::TopTracks {
                offset,
                full,
                generation,
                result,
            } => {
                if full {
                    if generation != self.home.top_songs_generation {
                        return;
                    }
                    match result {
                        Ok(page) => {
                            let received = page.items.len() as u32;
                            let tracks = page.items;
                            let uris: Vec<String> =
                                tracks.iter().map(|track| track.uri.clone()).collect();
                            self.request_contains(uris);
                            if offset == 0 {
                                self.home.top_songs = Loadable::Loaded(tracks);
                            } else if let Some(current) = self.home.top_songs.get_mut() {
                                current.extend(tracks);
                            }
                            self.home.top_songs_revision = crate::model::next_view_revision();
                            if page.next.is_some() && received > 0 && offset + received < 100 {
                                self.backend.api(ApiRequest::TopTracks {
                                    offset: offset + received,
                                    full: true,
                                    generation,
                                    read_cache: false,
                                });
                            } else {
                                self.home.top_songs_loading = false;
                                self.home.top_songs_complete = true;
                            }
                        }
                        Err(error) => {
                            self.home.top_songs.refresh(Err::<Vec<Track>, _>(error));
                            self.home.top_songs_loading = false;
                        }
                    }
                } else if generation == self.home.generation
                    && let Ok(page) = result
                {
                    let tracks = page.items;
                    let seeds: Vec<String> = tracks
                        .iter()
                        .filter_map(|track| track.id.clone())
                        .take(5)
                        .collect();
                    if !seeds.is_empty() {
                        if self.home.recommendations.get().is_none() {
                            self.home.recommendations = Loadable::Loading;
                        }
                        self.backend.api(ApiRequest::Recommendations {
                            seed_tracks: seeds,
                            seed_artists: Vec::new(),
                            generation,
                        });
                    }
                    let uris: Vec<String> = tracks.iter().map(|track| track.uri.clone()).collect();
                    self.request_contains(uris);
                    self.home.top_tracks = Loadable::Loaded(tracks);
                } else if generation == self.home.generation
                    && offset == 0
                    && let Err(error) = result
                    && self.home.top_tracks.get().is_none()
                {
                    self.home.top_tracks = Loadable::Failed(error.to_string());
                }
            }
            ApiResponse::TopArtists { generation, result } => {
                if generation != self.home.generation {
                    return;
                }
                self.home.top_artists.refresh(result);
            }
            ApiResponse::Recommendations { generation, result } => {
                if generation != self.home.generation {
                    return;
                }
                if let Ok(tracks) = &result {
                    let uris: Vec<String> = tracks.iter().map(|track| track.uri.clone()).collect();
                    self.request_contains(uris);
                }
                self.home.recommendations.refresh(result);
            }
            ApiResponse::Discover {
                term,
                generation,
                result,
            } => {
                if generation != self.home.generation {
                    return;
                }
                let filtered = result.map(|playlists| {
                    let needle = term.to_lowercase();
                    let mut seen = std::collections::HashSet::new();
                    let mut matching: Vec<Playlist> = playlists
                        .into_iter()
                        .filter(|playlist| {
                            let owner = playlist.owner.id.as_deref().unwrap_or("");
                            let name = playlist.name.to_lowercase();
                            name.contains(&needle)
                                && (owner == "spotify" || playlist.owner_name() == "Spotify")
                                && seen.insert(name)
                        })
                        .collect();
                    matching.truncate(6);
                    matching
                });
                self.home
                    .discover_pending
                    .insert(term, Loadable::from_result(filtered));
                let complete = DISCOVER_TERMS.iter().all(|term| {
                    self.home
                        .discover_pending
                        .get(*term)
                        .is_some_and(|result| !result.is_loading())
                });
                if complete {
                    self.home.discover = std::mem::take(&mut self.home.discover_pending);
                }
            }
            ApiResponse::MyPlaylists {
                offset, generation, ..
            } if generation != self.library.playlists_generation
                || !self.library.playlist_fetch.pending.contains(&offset) => {}
            ApiResponse::MyPlaylists {
                offset,
                revision,
                result,
                ..
            } => match result {
                Ok(page) => {
                    for playlist in &page.items {
                        self.adopt_saved(&playlist.uri, revision);
                    }
                    self.library.playlist_fetch.absorb(offset, page);
                    self.fill_ahead(Page::Home, false);
                    let complete = self.library.playlist_fetch.is_complete();
                    // A list from disk or an earlier fetch stays up until the
                    // live one is whole; without one, the rows show as they
                    // come.
                    if complete || !self.library.playlists_cached {
                        self.library.playlists =
                            Loadable::Loaded(self.library.playlist_fetch.items.clone());
                    }
                    if complete {
                        self.library.playlists_cached = false;
                        self.backend.send(Command::StoreLibraryCache(
                            self.library.playlist_fetch.items.clone(),
                        ));
                    }
                }
                Err(error) => {
                    self.library
                        .playlist_fetch
                        .fail_page(offset, error.to_string());
                    if offset == 0 && self.library.playlists.get().is_none() {
                        self.library.playlists = Loadable::Failed(error.to_string());
                    } else {
                        self.toast_error(format!("Couldn't load more playlists: {error}"));
                    }
                }
            },
            ApiResponse::SpotifyPlaylistImport {
                id,
                request,
                result,
            } => {
                self.finish_spotify_playlist_import(&id, request, result);
            }
            ApiResponse::Playlist {
                id,
                generation,
                result,
            } => {
                if self
                    .playlist_pages
                    .get(&id)
                    .is_none_or(|page| page.generation != generation)
                {
                    return;
                }
                if let Ok(playlist) = &result
                    && let Some(image) = pick_image(&playlist.images, 300)
                {
                    self.tint_for(Some(image));
                }
                if let Some(page) = self.playlist_pages.get_mut(&id) {
                    page.playlist.refresh(result);
                }
                self.try_adopt_playlist_cache(&id);
                self.confirm_playlist_cache(&id);
            }
            ApiResponse::PlaylistItems {
                id,
                offset,
                generation,
                result,
            } => {
                if self
                    .playlist_pages
                    .get(&id)
                    .is_none_or(|page| page.generation != generation)
                {
                    return;
                }
                let mut uris = Vec::new();
                let mut adders: Vec<String> = Vec::new();
                let mut landed = false;
                if let Some(page) = self.playlist_pages.get_mut(&id) {
                    match result {
                        Ok(_) if page.cache_complete => {
                            // A page in flight from before the cache
                            // adopted; the list is already whole.
                        }
                        Ok(items) if page.cache_provisional => {
                            // Rows from disk are up; this waits for the
                            // live snapshot to say whether they still hold.
                            page.held_live.push((offset, items));
                        }
                        Ok(items) => {
                            landed = true;
                            uris = items
                                .items
                                .iter()
                                .filter_map(|item| item.playable())
                                .map(|item| item.uri().to_string())
                                .collect();
                            adders = items
                                .items
                                .iter()
                                .filter_map(|item| item.added_by.as_ref()?.id.clone())
                                .filter(|id| !id.is_empty())
                                .collect();
                            page.contributors.extend(adders.iter().cloned());
                            page.items.absorb(offset, items);
                            // The rows load from the top, and songs a friend
                            // added often sit at the end; look there once.
                            if !page.tail_checked {
                                page.tail_checked = true;
                                let loaded = page.items.items.len() as u32;
                                if let Some(total) =
                                    page.items.total.filter(|total| *total > loaded)
                                {
                                    self.backend.api(ApiRequest::PlaylistSample {
                                        id: id.clone(),
                                        offset: total.saturating_sub(PLAYLIST_PAGE_SIZE),
                                        generation,
                                    });
                                }
                            }
                        }
                        Err(error) => page.items.fail_page(offset, friendly_page_error(&error)),
                    }
                }
                if landed {
                    self.fill_ahead(Page::Playlist(id.clone()), true);
                }
                self.request_contains(uris);
                self.request_user_names(adders);
                // The whole list is here; remember it under its snapshot.
                if let Some(page) = self.playlist_pages.get(&id)
                    && page.items.is_complete()
                    && !page.cache_complete
                    && let Some(snapshot) = page
                        .playlist
                        .get()
                        .and_then(|playlist| playlist.snapshot_id.clone())
                {
                    self.backend.send(Command::StorePlaylistCache {
                        id: id.clone(),
                        snapshot,
                        items: page.items.items.clone(),
                    });
                }
                // A sorted table means the whole list, not the loaded part.
                if self.table_sorts.contains_key(&Page::Playlist(id.clone())) {
                    self.fill_ahead(Page::Playlist(id), false);
                }
            }
            ApiResponse::PlaylistSample {
                id,
                generation,
                result,
            } => {
                if self
                    .playlist_pages
                    .get(&id)
                    .is_none_or(|page| page.generation != generation)
                {
                    return;
                }
                let mut adders: Vec<String> = Vec::new();
                if let Ok(items) = result
                    && let Some(page) = self.playlist_pages.get_mut(&id)
                {
                    adders = items
                        .items
                        .iter()
                        .filter_map(|item| item.added_by.as_ref()?.id.clone())
                        .filter(|id| !id.is_empty())
                        .collect();
                    page.contributors.extend(adders.iter().cloned());
                }
                self.request_user_names(adders);
            }
            ApiResponse::PlaylistCreated(result) => {
                self.playlist_busy = false;
                match result {
                    Ok(playlist) => {
                        self.toast(format!("Created {}", playlist.name));
                        if let Some(playlists) = self.library.playlists.get_mut() {
                            playlists.insert(0, playlist.clone());
                        }
                        self.saved.insert(playlist.uri.clone(), true);
                        if matches!(self.dialog, Some(Dialog::CreatePlaylist { .. }))
                            && let Some(Dialog::CreatePlaylist { add_uris, .. }) =
                                self.dialog.take()
                            && !add_uris.is_empty()
                        {
                            self.backend.api(ApiRequest::AddToPlaylist {
                                playlist_id: playlist.id.clone(),
                                playlist_name: playlist.name.clone(),
                                uris: add_uris,
                                position: None,
                            });
                        }
                        self.open(Page::Playlist(playlist.id));
                    }
                    Err(error) => {
                        self.toast_error(format!("Couldn't create the playlist: {error}"))
                    }
                }
            }
            ApiResponse::PlaylistUpdated { id, result } => {
                self.playlist_busy = false;
                match result {
                    Ok(()) => {
                        self.toast("Playlist updated");
                        self.playlist_pages.remove(&id);
                        self.load_playlists();
                        if matches!(self.page(), Page::Playlist(current) if *current == id) {
                            self.ensure_loaded(Page::Playlist(id));
                        }
                    }
                    Err(error) => {
                        self.toast_error(format!("Couldn't update the playlist: {error}"))
                    }
                }
            }
            ApiResponse::PlaylistItemsChanged {
                id,
                message,
                result,
            } => {
                self.playlist_busy = false;
                match result {
                    Ok(snapshot) => {
                        if !message.is_empty() {
                            self.toast(message);
                        }
                        if let Some(page) = self.playlist_pages.get_mut(&id) {
                            if let Some(playlist) = page.playlist.get_mut()
                                && snapshot.is_some()
                            {
                                playlist.snapshot_id = snapshot;
                            }
                            page.items.reset();
                            page.contributors.clear();
                            page.tail_checked = false;
                            page.cache_complete = false;
                            page.cache_provisional = false;
                            page.cache_snapshot = None;
                            page.held_live.clear();
                            page.pending_cache = None;
                        }
                        if matches!(self.page(), Page::Playlist(current) if *current == id) {
                            self.ensure_loaded(Page::Playlist(id.clone()));
                        }
                        if let Some(playlists) = self.library.playlists.get_mut() {
                            for playlist in playlists.iter_mut().filter(|p| p.id == id) {
                                playlist.snapshot_id = None;
                            }
                        }
                        self.load_playlists();
                    }
                    Err(error) => {
                        self.toast_error(format!("Playlist change failed: {error}"));
                        if let Some(page) = self.playlist_pages.get_mut(&id) {
                            page.items.reset();
                            page.contributors.clear();
                            page.tail_checked = false;
                            page.cache_complete = false;
                            page.cache_provisional = false;
                            page.cache_snapshot = None;
                            page.held_live.clear();
                            page.pending_cache = None;
                        }
                        self.ensure_loaded(Page::Playlist(id));
                    }
                }
            }
            ApiResponse::PlaylistFollowChanged {
                id,
                followed,
                revision,
                result,
            } => {
                let uri = format!("spotify:playlist:{id}");
                if !self.finish_saved_mutation(&uri, revision) {
                    return;
                }
                match result {
                    Ok(()) => {
                        self.saved_previous.remove(&uri);
                        self.saved.insert(uri, followed);
                        self.toast(if followed {
                            "Added to Your Library"
                        } else {
                            "Removed from Your Library"
                        });
                        self.load_playlists();
                        if !followed
                            && matches!(self.page(), Page::Playlist(current) if *current == id)
                        {
                            self.open(Page::Home);
                        }
                    }
                    Err(error) => {
                        self.rollback_saved(vec![uri]);
                        self.toast_error(format!("Couldn't update the playlist: {error}"));
                        if !followed {
                            self.load_playlists();
                        }
                    }
                }
            }
            ApiResponse::SavedTracks {
                offset,
                revision,
                result,
            } => {
                if !self.library.liked.pending.contains(&offset)
                    && !(self.library.liked_cached && offset == 0)
                {
                    return;
                }
                match result {
                    Ok(page) => {
                        for item in &page.items {
                            self.adopt_saved(&item.track.uri, revision);
                        }
                        if self.library.liked_cached && offset == 0 {
                            // Songs are liked onto the front of the list, so
                            // a first page and a count that match the disk's
                            // mean the rest still holds too.
                            let liked = &mut self.library.liked;
                            let same = liked.total == Some(page.total)
                                && liked
                                    .items
                                    .iter()
                                    .map(|item| &item.track.uri)
                                    .take(page.items.len())
                                    .eq(page.items.iter().map(|item| &item.track.uri))
                                && (page.items.len() as u32 == page.total
                                    || page.items.len() as u32 >= page.limit);
                            self.library.liked_cached = false;
                            if same {
                                liked.pending.remove(&0);
                                liked.loading = !liked.pending.is_empty();
                                return;
                            }
                            liked.reset();
                        }
                        self.library.liked.absorb(offset, page);
                        self.fill_ahead(Page::LikedSongs, true);
                        if self.library.liked.is_complete() {
                            self.backend
                                .send(Command::StoreLikedCache(self.library.liked.items.clone()));
                        }
                    }
                    Err(error) => self.library.liked.fail_page(offset, error.to_string()),
                }
                // A sorted table means the whole list, not the loaded part.
                if self.table_sorts.contains_key(&Page::LikedSongs) {
                    self.fill_ahead(Page::LikedSongs, false);
                }
            }
            ApiResponse::SavedAlbums {
                offset,
                revision,
                result,
            } => match result {
                Ok(page) => {
                    for item in &page.items {
                        self.adopt_saved(&item.album.uri, revision);
                    }
                    self.library.albums.absorb(offset, page);
                    self.fill_ahead(Page::Albums, true);
                }
                Err(error) => self.library.albums.fail_page(offset, error.to_string()),
            },
            ApiResponse::FollowedArtists {
                after,
                revision,
                result,
            } => {
                self.library.artists.loading = false;
                self.library.artists.loaded_once = true;
                match result {
                    Ok(page) => {
                        for artist in &page.items {
                            self.adopt_saved(&artist.uri, revision);
                        }
                        let list = &mut self.library.artists;
                        if after.is_none() {
                            list.items.clear();
                        }
                        let received = page.items.len();
                        list.items.extend(page.items);
                        let next = page.cursors.and_then(|cursors| cursors.after);
                        list.complete = next.is_none() || received == 0;
                        list.after = next;
                        list.error = None;
                    }
                    Err(error) => self.library.artists.error = Some(error.to_string()),
                }
            }
            ApiResponse::SavedShows {
                offset,
                revision,
                result,
            } => match result {
                Ok(page) => {
                    for item in &page.items {
                        self.adopt_saved(&item.show.uri, revision);
                    }
                    self.library.shows.absorb(offset, page);
                    self.fill_ahead(Page::Podcasts, true);
                }
                Err(error) => self.library.shows.fail_page(offset, error.to_string()),
            },
            ApiResponse::SavedEpisodes {
                offset,
                revision,
                result,
            } => match result {
                Ok(page) => {
                    for item in &page.items {
                        self.adopt_saved(&item.episode.uri, revision);
                    }
                    self.library.episodes.absorb(offset, page);
                    self.fill_ahead(Page::Episodes, true);
                }
                Err(error) => self.library.episodes.fail_page(offset, error.to_string()),
            },
            ApiResponse::SavedChanged {
                uris,
                revisions,
                saved,
                result,
            } => {
                let uris: Vec<_> = uris
                    .into_iter()
                    .zip(revisions)
                    .filter_map(|(uri, revision)| {
                        self.finish_saved_mutation(&uri, revision).then_some(uri)
                    })
                    .collect();
                if uris.is_empty() {
                    return;
                }
                match result {
                    Ok(()) => {
                        for uri in &uris {
                            self.saved_previous.remove(uri);
                            self.saved.insert(uri.clone(), saved);
                            match util::uri_kind(uri) {
                                Some("track") => {
                                    if self.library.liked.loaded_once {
                                        if saved {
                                            let total = self
                                                .library
                                                .liked
                                                .total
                                                .map(|total| total.saturating_add(1));
                                            self.library.liked.reset();
                                            self.library.liked.total = total;
                                            if matches!(self.page(), Page::LikedSongs) {
                                                self.load_more(Page::LikedSongs);
                                            }
                                        } else {
                                            self.library
                                                .liked
                                                .retain(|item| item.track.uri != *uri);
                                            if let Some(total) = self.library.liked.total.as_mut() {
                                                *total = total.saturating_sub(1);
                                            }
                                        }
                                    }
                                }
                                Some("album") => self.library.albums.reset(),
                                Some("artist") => self.library.artists.reset(),
                                Some("show") => self.library.shows.reset(),
                                Some("episode") => self.library.episodes.reset(),
                                _ => {}
                            }
                        }
                        let message =
                            match (uris.first().and_then(|uri| util::uri_kind(uri)), saved) {
                                (Some("track"), true) => "Added to Liked Songs",
                                (Some("track"), false) => "Removed from Liked Songs",
                                (Some("artist"), true) => "Following artist",
                                (Some("artist"), false) => "Unfollowed artist",
                                (_, true) => "Saved to Your Library",
                                (_, false) => "Removed from Your Library",
                            };
                        self.toast(message);
                    }
                    Err(error) => {
                        self.rollback_saved(uris);
                        self.toast_error(format!("Couldn't update your library: {error}"));
                    }
                }
            }
            ApiResponse::Contains {
                uris,
                revisions,
                result,
            } => {
                let flags = result.ok();
                for (index, (uri, revision)) in uris.into_iter().zip(revisions).enumerate() {
                    if self.saved_pending.get(&uri) != Some(&revision) {
                        continue;
                    }
                    self.saved_pending.remove(&uri);
                    if self.saved_revisions.get(&uri).copied().unwrap_or(0) == revision
                        && !self.saved_previous.contains_key(&uri)
                        && let Some(flag) = flags.as_ref().and_then(|flags| flags.get(index))
                    {
                        self.saved.insert(uri, *flag);
                    }
                }
            }
            ApiResponse::SearchCatalogue {
                query,
                serial,
                result,
            } => self.absorb_search_half(&query, serial, result, false),
            ApiResponse::SearchPlaylists {
                query,
                serial,
                result,
            } => self.absorb_search_half(&query, serial, result, true),
            ApiResponse::Artist { id, result } => {
                if let Ok(artist) = &result {
                    if let Some(image) = pick_image(&artist.images, 300) {
                        self.tint_for(Some(image));
                    }
                    if let Some(page) = self.artist_pages.get_mut(&id)
                        && page.top_tracks.needs_load()
                    {
                        page.top_tracks = Loadable::Loading;
                        self.backend
                            .api(ApiRequest::ArtistTopTracks { id: id.clone() });
                    }
                }
                if let Some(page) = self.artist_pages.get_mut(&id) {
                    page.artist = Loadable::from_result(result);
                }
            }
            ApiResponse::ArtistTopTracks { id, result } => {
                if let Ok(tracks) = &result {
                    let uris: Vec<String> = tracks.iter().map(|track| track.uri.clone()).collect();
                    self.request_contains(uris);
                }
                if let Some(page) = self.artist_pages.get_mut(&id) {
                    page.top_tracks = Loadable::from_result(result);
                }
            }
            ApiResponse::ArtistAlbums {
                id,
                groups,
                offset,
                result,
            } => {
                if let Some(page) = self.artist_pages.get_mut(&id) {
                    let list = page.albums.entry(groups).or_default();
                    match result {
                        Ok(albums) => list.absorb(offset, albums),
                        Err(error) => list.fail(error.to_string()),
                    }
                }
            }
            ApiResponse::RelatedArtists { id, result } => {
                if let Some(page) = self.artist_pages.get_mut(&id) {
                    page.related = Loadable::from_result(result);
                }
            }
            ApiResponse::Album { id, result } => {
                let mut uris = Vec::new();
                if let Ok(album) = &result
                    && let Some(image) = pick_image(&album.images, 300)
                {
                    self.tint_for(Some(image));
                }
                if let Some(page) = self.album_pages.get_mut(&id) {
                    match result {
                        Ok(mut album) => {
                            if let Some(tracks) = album.tracks.take() {
                                uris = tracks.items.iter().map(|track| track.uri.clone()).collect();
                                page.tracks.absorb(0, tracks);
                            }
                            page.album = Loadable::Loaded(album);
                            self.fill_ahead(Page::Album(id), true);
                        }
                        Err(error) => page.album = Loadable::Failed(error.to_string()),
                    }
                }
                self.request_contains(uris);
            }
            ApiResponse::QueueAlbumTracks { id, offset, result } => {
                let Some(pending) = self.pending_album.take() else {
                    return;
                };
                if pending.id != id || offset != pending.tracks.len() as u32 {
                    self.pending_album = Some(pending);
                    return;
                }
                match result {
                    Ok(page) => {
                        let mut pending = pending;
                        pending.tracks.extend(page.items);
                        let fetched = pending.tracks.len() as u32;
                        if fetched < page.total && page.next.is_some() {
                            self.pending_album = Some(pending);
                            self.backend.api(ApiRequest::QueueAlbumTracks {
                                id,
                                offset: fetched,
                            });
                        } else {
                            self.deliver_album_queue(pending);
                        }
                    }
                    Err(error) => {
                        self.toast_error(format!("Couldn't queue {}: {error}", pending.label));
                    }
                }
            }
            ApiResponse::AlbumTracks { id, offset, result } => {
                let mut uris = Vec::new();
                if let Some(page) = self.album_pages.get_mut(&id) {
                    match result {
                        Ok(tracks) => {
                            uris = tracks.items.iter().map(|track| track.uri.clone()).collect();
                            page.tracks.absorb(offset, tracks);
                            self.fill_ahead(Page::Album(id.clone()), true);
                        }
                        Err(error) => page.tracks.fail_page(offset, error.to_string()),
                    }
                }
                self.request_contains(uris);
                // A sorted table means the whole list, not the loaded part.
                if self.table_sorts.contains_key(&Page::Album(id.clone())) {
                    self.fill_ahead(Page::Album(id), false);
                }
            }
            ApiResponse::Show { id, result } => {
                if let Ok(show) = &result
                    && let Some(image) = pick_image(&show.images, 300)
                {
                    self.tint_for(Some(image));
                }
                if let Some(page) = self.show_pages.get_mut(&id) {
                    match result {
                        Ok(mut show) => {
                            if let Some(episodes) = show.episodes.take() {
                                page.episodes.absorb(0, episodes);
                            }
                            page.show = Loadable::Loaded(show);
                            self.fill_ahead(Page::Show(id), true);
                        }
                        Err(error) => page.show = Loadable::Failed(error.to_string()),
                    }
                }
            }
            ApiResponse::ShowEpisodes { id, offset, result } => {
                if let Some(page) = self.show_pages.get_mut(&id) {
                    match result {
                        Ok(episodes) => {
                            page.episodes.absorb(offset, episodes);
                            self.fill_ahead(Page::Show(id), true);
                        }
                        Err(error) => page.episodes.fail_page(offset, error.to_string()),
                    }
                }
            }
            ApiResponse::Track { id, result } => {
                self.track_requests.remove(&id);
                if let Ok(track) = result {
                    self.track_cache.insert(id, track);
                }
            }
            ApiResponse::Remote { action, result } => {
                if matches!(action, RemoteAction::Play | RemoteAction::Pause) {
                    self.clear_play_pending();
                }
                match result {
                    Ok(()) => {
                        self.remote_recheck_at = Some(Instant::now() + REMOTE_RECHECK);
                        self.remote_command_at = Some(Instant::now());
                        self.poll_remote_soon();
                    }
                    Err(error) if error.is_premium_required() && !self.is_confirmed_premium() => {
                        let retry_volume = if action == RemoteAction::Volume {
                            self.pending_remote_volume.map(|(percent, _)| percent)
                        } else {
                            None
                        };
                        self.apply_free_alternate_mode();
                        if let Some(percent) = retry_volume {
                            self.set_volume(percent, true);
                        }
                    }
                    Err(error) => {
                        self.optimistic_playing = None;
                        self.pending_remote_position = None;
                        self.pending_remote_volume = None;
                        let hint = if error.status() == Some(404) {
                            " Choose a device from the devices menu first."
                        } else {
                            ""
                        };
                        self.toast_error(format!(
                            "{}: {error}.{hint}",
                            remote_action_label(action)
                        ));
                        self.poll_remote_soon();
                    }
                }
            }
            ApiResponse::Transferred { device_id, result } => match result {
                Ok(()) => {
                    self.selected_device = Some(device_id);
                    self.show_devices = false;
                    self.remote_command_at = Some(Instant::now());
                    self.poll_remote_soon();
                    self.refresh_devices();
                }
                Err(error) if error.is_premium_required() && !self.is_confirmed_premium() => {
                    self.apply_free_alternate_mode();
                }
                Err(error) => self.toast_error(format!("Couldn't switch device: {error}")),
            },
            ApiResponse::QueueAdded { label, result } => match result {
                Ok(()) => {
                    self.toast(format!("Added {label} to queue"));
                    self.refresh_queue(true);
                }
                Err(error) if error.is_premium_required() && !self.is_confirmed_premium() => {
                    self.apply_free_alternate_mode();
                }
                Err(error) => self.toast_error(format!("Couldn't add to queue: {error}")),
            },
        }
    }

    fn poll_remote_soon(&mut self) {
        self.remote_polled_at = Instant::now()
            .checked_sub(REMOTE_POLL_HIDDEN)
            .unwrap_or_else(Instant::now)
            + Duration::from_millis(700);
    }

    fn poll_interval(&self, unseen: bool) -> Duration {
        match self.target() {
            _ if unseen && !self.believed_playing() => REMOTE_POLL_HIDDEN,
            Target::Local if self.local.is_active() => REMOTE_POLL_IDLE,
            _ => REMOTE_POLL_ACTIVE,
        }
    }

    fn regular_poll_interval(&self, unseen: bool) -> Duration {
        let floor = if self
            .remote_command_at
            .is_some_and(|at| at.elapsed() < REMOTE_COMMAND_WINDOW)
        {
            Duration::ZERO
        } else {
            REMOTE_POLL_MIN
        };
        self.poll_interval(unseen).max(floor)
    }

    fn poll_remote_if_due(&mut self, unseen: bool) {
        let interval = self.regular_poll_interval(unseen);
        let song_end = self.remote_song_end().filter(|end| *end < interval);
        let elapsed = self.remote_polled_at.elapsed();
        if self.remote_poll_pending || elapsed < song_end.unwrap_or(interval) {
            return;
        }
        if song_end.is_some() && elapsed < interval {
            self.remote_end_polled_at = Some(Instant::now());
        }
        self.poll_remote(false);
    }

    fn remote_song_end(&self) -> Option<Duration> {
        if matches!(self.target(), Target::Local)
            || self
                .remote_end_polled_at
                .is_some_and(|at| at.elapsed() < REMOTE_POLL_MIN)
        {
            return None;
        }
        let remote = self
            .remote_fresh()
            .filter(|remote| remote.state.is_playing)?;
        let left = remote
            .state
            .item
            .as_ref()?
            .duration_ms()
            .checked_sub(remote.state.progress_ms?)
            .filter(|left| *left > 0)?;
        let due = remote.received_at + Duration::from_millis(left.into()) + Duration::from_secs(1);
        due.checked_duration_since(self.remote_polled_at)
    }

    fn clear_remote_control_state(&mut self) {
        self.selected_device = None;
        self.remote = None;
        self.remote_poll_pending = false;
        self.remote_recheck_at = None;
        self.pending_remote_position = None;
        self.pending_remote_volume = None;
        self.pending_transfer_to = None;
        self.devices_loading = false;
        self.activating_receiver = None;
        self.devices.clear();
        self.receivers.clear();
    }

    fn apply_free_alternate_mode(&mut self) {
        let product = self.user.as_ref().and_then(|user| user.product.clone());
        let needs_switch = self.settings.playback_backend != PlaybackBackend::Alternate;
        let first = !self.free_alternate_applied;
        let start = !self.profile_playback_applied || needs_switch;
        self.settings.playback_backend = PlaybackBackend::Alternate;
        self.free_alternate_applied = true;
        self.profile_playback_applied = true;
        self.clear_remote_control_state();
        if needs_switch {
            self.settings_dirty = true;
            self.save_settings();
        }
        if start {
            self.backend.send(Command::RestartEngine {
                config: engine_config(
                    &self.dirs,
                    &self.settings,
                    std::sync::Arc::clone(&self.winamp.tap),
                    std::sync::Arc::clone(&self.winamp.eq),
                ),
                mode: PlaybackBackend::Alternate,
                alternate: AlternateConfig::from_settings(&self.settings),
            });
        }
        if first && needs_switch {
            self.toast(if is_free_spotify_product(product.as_deref()) {
                FREE_ALTERNATE_TOAST
            } else {
                UNCONFIRMED_ALTERNATE_TOAST
            });
        }
    }

    fn start_playback_after_profile(&mut self) {
        let product = self.user.as_ref().and_then(|user| user.product.clone());
        let product = product.as_deref();
        log::info!(
            "Spotify product classification: {}",
            if is_confirmed_premium_product(product) {
                "premium"
            } else {
                "unconfirmed"
            }
        );
        let plan = profile_playback_plan(
            product,
            self.settings.playback_backend,
            self.profile_playback_applied,
        );
        if requires_alternate_product(product) {
            self.apply_free_alternate_mode();
            return;
        }
        if !plan.start_engine {
            return;
        }
        self.profile_playback_applied = true;
        self.backend.send(Command::RestartEngine {
            config: engine_config(
                &self.dirs,
                &self.settings,
                std::sync::Arc::clone(&self.winamp.tap),
                std::sync::Arc::clone(&self.winamp.eq),
            ),
            mode: plan.mode,
            alternate: AlternateConfig::from_settings(&self.settings),
        });
    }

    fn notify_loading_account(&mut self) {
        if self.loading_account_toasted {
            return;
        }
        self.loading_account_toasted = true;
        self.toast("Loading account...");
    }

    fn require_transport(&mut self) -> bool {
        if self.transport_ready() {
            true
        } else {
            self.notify_loading_account();
            false
        }
    }

    // ---- navigation ------------------------------------------------------------

    pub fn open(&mut self, page: Page) {
        if *self.page() == page {
            self.ensure_loaded(page);
            return;
        }
        if self.initial_web_import == InitialWebImport::Available {
            self.initial_web_import = InitialWebImport::Unavailable;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(page.clone());
        if self.history.len() > 60 {
            self.history.remove(0);
        }
        self.history_index = self.history.len() - 1;
        self.session_dirty = true;
        self.show_devices = false;
        self.ensure_loaded(page);
    }

    pub fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }

    // ---- playback --------------------------------------------------------------

    fn remote(&mut self, action: RemoteAction, device_id: Option<String>) {
        if !self.allows_spotify_player_api() {
            return;
        }
        if device_id.is_none() && self.remote_fresh().is_none() {
            // Spotify would only answer "no active device found".
            self.clear_play_pending();
            self.toast("Nothing is playing. Pick something first");
            return;
        }
        self.backend.api(ApiRequest::Remote {
            action,
            device_id,
            play: None,
            position_ms: 0,
            percent: 0,
            flag: false,
            repeat: String::new(),
        });
    }

    /// Remembers `uri` as the most recently played context, for the sidebar's order.
    fn note_recent_context(&mut self, uri: &str) {
        if !uri.contains(":playlist:") && !uri.contains(":album:") && !uri.contains(":collection") {
            return;
        }
        if self.recent_contexts.first().map(String::as_str) == Some(uri) {
            return;
        }
        self.session_dirty = true;
        self.recent_contexts.retain(|held| held != uri);
        self.recent_contexts.insert(0, uri.to_string());
        self.recent_contexts.truncate(60);
    }

    fn load_spec(&self, request: PlayRequest, play: bool, shuffle: Option<bool>) -> LoadSpec {
        let mut spec = LoadSpec {
            context_uri: request.context_uri,
            uris: request.uris,
            offset_uri: request.offset_uri,
            offset_index: request.offset_position,
            position_ms: request.position_ms,
            play,
            shuffle,
            repeat: self.repeat_wanted,
            known_tracks: Vec::new(),
            truncated: false,
        };
        if self.alternate_local() {
            self.fill_known_tracks(&mut spec);
        }
        spec
    }

    fn fill_known_tracks(&self, spec: &mut LoadSpec) {
        let Some((rows, complete, album)) = (if spec.uris.is_empty() {
            spec.context_uri
                .as_deref()
                .and_then(|uri| self.context_rows(uri))
        } else {
            None
        }) else {
            window_listed_uris(spec);
            spec.known_tracks = self.known_local_tracks(spec);
            return;
        };
        let offset = match &spec.offset_uri {
            Some(uri) => rows.iter().position(|track| &track.uri == uri),
            None => Some((spec.offset_index.unwrap_or(0) as usize).min(rows.len() - 1)),
        };
        let Some(offset) = offset else {
            spec.known_tracks = self.known_local_tracks(spec);
            return;
        };
        let start = if offset < MAX_QUEUE_TRACKS { 0 } else { offset };
        let total = rows.len();
        let window: Vec<LocalTrack> = rows
            .into_iter()
            .skip(start)
            .take(MAX_QUEUE_TRACKS)
            .map(|track| local_with_album(track, album))
            .collect();
        if complete || window.len() == MAX_QUEUE_TRACKS || start > 0 {
            spec.uris = window.iter().map(|track| track.uri.clone()).collect();
            spec.offset_index = Some((offset - start) as u32);
            spec.truncated = !complete || start + window.len() < total;
        }
        spec.known_tracks = window;
    }

    fn context_rows(&self, context_uri: &str) -> Option<(Vec<&Track>, bool, Option<&Album>)> {
        let (rows, complete, album): (Vec<&Track>, bool, Option<&Album>) =
            if let Some(id) = context_uri.strip_prefix("spotify:playlist:") {
                let page = self.playlist_pages.get(id)?;
                let rows = page
                    .items
                    .items
                    .iter()
                    .filter_map(|item| match item.playable()? {
                        PlayableItem::Track(track) => Some(track),
                        _ => None,
                    })
                    .collect();
                (rows, page.items.is_complete(), None)
            } else if let Some(id) = context_uri.strip_prefix("spotify:album:") {
                let page = self.album_pages.get(id)?;
                let rows = page.tracks.items.iter().collect();
                (rows, page.tracks.is_complete(), page.album.get())
            } else if context_uri.ends_with(":collection") {
                let liked = &self.library.liked;
                let rows = liked.items.iter().map(|item| &item.track).collect();
                (rows, liked.is_complete(), None)
            } else {
                return None;
            };
        let rows: Vec<&Track> = rows
            .into_iter()
            .filter(|track| {
                util::uri_kind(&track.uri) == Some("track")
                    && !track.name.is_empty()
                    && track.artists.iter().any(|artist| !artist.name.is_empty())
            })
            .collect();
        (!rows.is_empty()).then_some((rows, complete, album))
    }

    fn known_local_tracks(&self, spec: &LoadSpec) -> Vec<LocalTrack> {
        let mut uris = Vec::new();
        if let Some(uri) = &spec.offset_uri {
            uris.push(uri.clone());
        }
        uris.extend(spec.uris.iter().cloned());
        let mut seen = HashSet::new();
        uris.retain(|uri| seen.insert(uri.clone()));
        seen.retain(|uri| !util::uri_id(uri).is_some_and(|id| self.track_cache.contains_key(id)));
        let mut loaded = self.loaded_local_tracks(&seen);
        uris.into_iter()
            .filter_map(|uri| {
                util::uri_id(&uri)
                    .and_then(|id| self.track_cache.get(id))
                    .map(local_from_track)
                    .or_else(|| loaded.remove(&uri))
            })
            .filter(LocalTrack::has_search_metadata)
            .collect()
    }

    fn loaded_local_tracks(&self, wanted: &HashSet<String>) -> HashMap<String, LocalTrack> {
        let mut found = HashMap::new();
        if wanted.is_empty() {
            return found;
        }
        let playlists = self.playlist_pages.values().flat_map(|page| {
            page.items
                .items
                .iter()
                .filter_map(|item| match item.playable() {
                    Some(PlayableItem::Track(track)) => Some((track, None)),
                    _ => None,
                })
        });
        let albums = self.album_pages.values().flat_map(|page| {
            page.tracks
                .items
                .iter()
                .map(|track| (track, page.album.get()))
        });
        let liked = self
            .library
            .liked
            .items
            .iter()
            .map(|saved| (&saved.track, None));
        let artists = self.artist_pages.values().flat_map(|page| {
            page.top_tracks
                .get()
                .into_iter()
                .flatten()
                .map(|track| (track, None))
        });
        let searched = self
            .search
            .results
            .get()
            .and_then(|results| results.tracks.as_ref())
            .into_iter()
            .flat_map(|page| page.items.iter().map(|track| (track, None)));
        for (track, album) in playlists
            .chain(albums)
            .chain(liked)
            .chain(artists)
            .chain(searched)
        {
            if wanted.contains(&track.uri) && !found.contains_key(&track.uri) {
                found.insert(track.uri.clone(), local_with_album(track, album));
                if found.len() == wanted.len() {
                    break;
                }
            }
        }
        found
    }

    /// With `shuffle_first`, shuffle is turned on before playback starts,
    /// in one ordered exchange: two independent requests race, and shuffle
    /// sometimes lost.
    /// A random playable track of a context the app has rows for: the
    /// start of a shuffle play. `None` when no rows are at hand.
    fn random_track_in(&self, context_uri: &str) -> Option<String> {
        let uris: Vec<&str> = if let Some(id) = context_uri.strip_prefix("spotify:playlist:") {
            self.playlist_pages
                .get(id)?
                .items
                .items
                .iter()
                .filter(|row| !row.is_local)
                .filter_map(|row| row.playable())
                .filter(|item| {
                    !matches!(item, PlayableItem::Track(track)
                        if track.is_local || track.is_playable == Some(false))
                })
                .map(|item| item.uri())
                .filter(|uri| !uri.is_empty())
                .collect()
        } else if let Some(id) = context_uri.strip_prefix("spotify:album:") {
            self.album_pages
                .get(id)?
                .tracks
                .items
                .iter()
                .filter(|track| !track.is_local && track.is_playable != Some(false))
                .map(|track| track.uri.as_str())
                .collect()
        } else if context_uri.ends_with(":collection") {
            self.library
                .liked
                .items
                .iter()
                .filter(|item| !item.track.is_local && item.track.is_playable != Some(false))
                .map(|item| item.track.uri.as_str())
                .collect()
        } else {
            return None;
        };
        if uris.is_empty() {
            return None;
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .subsec_nanos() as usize;
        Some(uris[nanos % uris.len()].to_string())
    }

    fn play_request(&mut self, request: PlayRequest, shuffle_first: bool) {
        // Shuffle is a mode the listener sets, not a property of one
        // context: once on, every play shuffles until it is turned off,
        // whichever playlist it starts. A chosen row still starts the
        // play; without one, a random song does.
        let mut request = request;
        self.played_row = None;
        if shuffle_first {
            self.shuffle_wanted = true;
            self.shuffle_set_at = Some(Instant::now());
        }
        let shuffle = shuffle_first || self.shuffle_wanted;
        if shuffle
            && request.offset_uri.is_none()
            && request.offset_position.is_none()
            && request.uris.is_empty()
            && let Some(context) = request.context_uri.clone()
        {
            request.offset_uri = self.random_track_in(&context);
        }
        let mut keys: Vec<String> = Vec::new();
        if let Some(context) = &request.context_uri {
            keys.push(context.clone());
        }
        if let Some(offset) = &request.offset_uri {
            keys.push(offset.clone());
        } else if request.uris.is_empty()
            && let Some(position) = request.offset_position
            && let Some(uri) = request
                .context_uri
                .as_deref()
                .and_then(|context| self.playlist_track_at(context, position))
        {
            keys.push(uri);
        }
        match request.offset_position {
            // The play starts at a chosen row; only that row is starting.
            Some(position) => {
                if let Some(uri) = request.uris.get(position as usize) {
                    keys.push(uri.clone());
                }
            }
            // No chosen row: the list starts at its first song.
            None if request.offset_uri.is_none() => {
                if let Some(first) = request.uris.first() {
                    keys.push(first.clone());
                }
            }
            None => {}
        }
        self.intent_track = keys
            .iter()
            .find(|key| key.contains(":track:"))
            .cloned()
            .map(|uri| (uri, Instant::now()));
        self.set_play_pending(keys);
        if let Some(context) = request.context_uri.clone() {
            self.note_recent_context(&context);
            self.assumed_context = Some(AssumedContext {
                uri: context,
                shuffle: shuffle.then_some(true),
                at: Instant::now(),
            });
        }
        if !self.transport_ready() {
            self.queued_play = Some(request);
            return;
        }
        match self.target() {
            Target::Local if !self.local.connected => {
                // The engine's session dropped (a sleep, a network change)
                // and is reconnecting on its own; hold the request and play
                // the moment it is back. The spinner keeps spinning.
                self.queued_play = Some(request);
            }
            Target::Local => {
                if !self.local_ready {
                    self.queued_play = Some(request);
                    return;
                }
                self.queued_play = None;
                self.backend.player(PlayerCommand::Load(self.load_spec(
                    request,
                    true,
                    shuffle.then_some(true),
                )));
                self.optimistic_playing = Some((true, Instant::now()));
            }
            Target::Remote(Some(device_id)) => {
                self.queued_play = None;
                if shuffle {
                    self.backend.api(ApiRequest::ShufflePlay {
                        device_id: Some(device_id),
                        play: request,
                    });
                } else {
                    self.backend.api(ApiRequest::Remote {
                        action: RemoteAction::Play,
                        device_id: Some(device_id),
                        play: Some(request),
                        position_ms: 0,
                        percent: 0,
                        flag: false,
                        repeat: String::new(),
                    });
                }
                self.optimistic_playing = Some((true, Instant::now()));
            }
            Target::Remote(None) => {
                // No remote device is active, and this computer's player is
                // not ready. Never ask Spotify to play "nowhere": either
                // wait for the connecting engine or ask for a device.
                if matches!(
                    self.local_playback,
                    LocalPlayback::Connecting | LocalPlayback::Authorizing
                ) {
                    self.queued_play = Some(request);
                } else {
                    self.clear_play_pending();
                    self.queued_play = None;
                    self.toast("Choose a device, or enable playback on this computer");
                    self.show_devices = true;
                    self.refresh_devices();
                }
            }
        }
    }

    fn adopt_playlist_cache(
        &mut self,
        account_id: &str,
        id: &str,
        generation: u64,
        snapshot: String,
        items: Vec<crate::api::models::PlaylistItem>,
    ) {
        if self.user_id() != Some(account_id) {
            return;
        }
        if let Some(page) = self.playlist_pages.get_mut(id)
            && page.generation == generation
        {
            if page.playlist.get().is_none() && !page.items.loaded_once {
                // Nothing live is in yet: the rows from disk go up now, and
                // the live snapshot says whether they stay.
                let uris: Vec<String> = items
                    .iter()
                    .filter_map(|item| item.playable())
                    .map(|item| item.uri().to_string())
                    .collect();
                let adders: Vec<String> = items
                    .iter()
                    .filter_map(|item| item.added_by.as_ref()?.id.clone())
                    .filter(|id| !id.is_empty())
                    .collect();
                page.contributors.extend(adders.iter().cloned());
                page.items.set_cached(items);
                page.cache_provisional = true;
                page.cache_snapshot = Some(snapshot);
                self.request_contains(uris);
                self.request_user_names(adders);
                return;
            }
            page.pending_cache = Some((snapshot, items));
            self.try_adopt_playlist_cache(id);
        }
    }

    /// The live playlist is in: rows shown from disk stay if its snapshot
    /// is the one they were written under, and otherwise give way to the
    /// live pages, those that landed meanwhile first.
    fn confirm_playlist_cache(&mut self, id: &str) {
        let Some(page) = self.playlist_pages.get_mut(id) else {
            return;
        };
        if page.cache_complete
            && let Some(snapshot) = page
                .playlist
                .get()
                .and_then(|playlist| playlist.snapshot_id.as_ref())
            && page.cache_snapshot.as_ref() != Some(snapshot)
        {
            page.cache_complete = false;
            page.cache_provisional = true;
        }
        if !page.cache_provisional {
            return;
        }
        let Some(playlist) = page.playlist.get() else {
            return;
        };
        let current = playlist.snapshot_id.clone();
        page.cache_provisional = false;
        let snapshot_holds = current.is_some() && current == page.cache_snapshot;
        if snapshot_holds {
            page.cache_complete = true;
            page.held_live.clear();
            return;
        }
        page.items.reset();
        page.contributors.clear();
        page.tail_checked = false;
        page.cache_snapshot = None;
        let held = std::mem::take(&mut page.held_live);
        let generation = page.generation;
        let mut uris = Vec::new();
        let mut adders: Vec<String> = Vec::new();
        for (offset, items) in held {
            uris.extend(
                items
                    .items
                    .iter()
                    .filter_map(|item| item.playable())
                    .map(|item| item.uri().to_string()),
            );
            adders.extend(
                items
                    .items
                    .iter()
                    .filter_map(|item| item.added_by.as_ref()?.id.clone())
                    .filter(|id| !id.is_empty()),
            );
            page.items.absorb(offset, items);
        }
        page.contributors.extend(adders.iter().cloned());
        if !page.items.loaded_once {
            page.items.begin(0);
            self.backend.api(ApiRequest::PlaylistItems {
                id: id.to_string(),
                offset: 0,
                generation,
            });
        }
        self.request_contains(uris);
        self.request_user_names(adders);
        self.fill_ahead(Page::Playlist(id.to_string()), true);
    }

    /// Adopt a playlist's disk cache once both it and the live playlist
    /// are here and Spotify's snapshot still matches; a stale cache is
    /// discarded, never shown.
    fn try_adopt_playlist_cache(&mut self, id: &str) {
        let mut uris = Vec::new();
        let mut adders: Vec<String> = Vec::new();
        if let Some(page) = self.playlist_pages.get_mut(id) {
            let snapshot_now = page
                .playlist
                .get()
                .and_then(|playlist| playlist.snapshot_id.as_deref());
            let snapshot_holds = match &page.pending_cache {
                None => return,
                Some((held, _)) => snapshot_now == Some(held.as_str()),
            };
            if !snapshot_holds {
                page.pending_cache = None;
                return;
            }
            if page.items.is_complete() || page.cache_complete {
                page.pending_cache = None;
                return;
            }
            let Some((snapshot, items)) = page.pending_cache.take() else {
                return;
            };
            page.cache_snapshot = Some(snapshot);
            uris = items
                .iter()
                .filter_map(|item| item.playable())
                .map(|item| item.uri().to_string())
                .collect();
            adders = items
                .iter()
                .filter_map(|item| item.added_by.as_ref()?.id.clone())
                .filter(|id| !id.is_empty())
                .collect();
            page.contributors.extend(adders.iter().cloned());
            page.items.set_cached(items);
            page.cache_complete = true;
        }
        self.request_contains(uris);
        self.request_user_names(adders);
    }

    /// Play what was playing when the app last closed. `false` when
    /// nothing is known to resume.
    fn resume_last(&mut self) -> bool {
        let Some(track) = self.resume_track.clone() else {
            return false;
        };
        if let Some(id) = self
            .resume_context
            .as_deref()
            .and_then(|uri| uri.strip_prefix("local:playlist:"))
            .and_then(|id| id.parse().ok())
        {
            let Some(playlist_index) = self.local_playlist_index(id) else {
                return false;
            };
            let rows = crate::local_playlists::local_tracks(
                &self.settings.local_playlists[playlist_index],
            );
            let index = rows.iter().position(|row| row.uri == track);
            self.play_local_playlist_at(
                id,
                index,
                if index.is_some() {
                    self.resume_position_ms
                } else {
                    0
                },
            );
            return true;
        }
        let mut request = match self.resume_context.clone() {
            Some(context) => PlayRequest::context(context).starting_at_uri(track),
            None => PlayRequest::tracks(vec![track]),
        };
        request.position_ms = self.resume_position_ms;
        self.play_request(request, false);
        true
    }

    fn toggle_play(&mut self) {
        if !self.require_transport() {
            return;
        }
        #[cfg(any(test, feature = "demo"))]
        if crate::demo::local_interaction(self) {
            if let Some(state) = crate::demo::toggle_local(&self.local) {
                self.handle_local(state);
            } else {
                self.toast("Pick something to play");
            }
            return;
        }
        let playing = self.now_playing().map(|now| now.playing);
        match self.target() {
            Target::Local => {
                if self.local.is_active() {
                    self.backend.player(PlayerCommand::Toggle);
                } else if let Some(remote) = self.remote_fresh() {
                    // Nothing is playing locally: resume on this computer.
                    let uri = remote
                        .state
                        .item
                        .as_ref()
                        .map(|item| item.uri().to_string());
                    let position = remote.state.progress_ms.unwrap_or(0);
                    if let Some(uri) = uri {
                        let mut request = match &remote.state.context {
                            Some(context) if !context.uri.is_empty() => {
                                PlayRequest::context(context.uri.clone()).starting_at_uri(uri)
                            }
                            _ => PlayRequest::tracks(vec![uri]),
                        };
                        request.position_ms = position;
                        self.play_request(request, false);
                        return;
                    }
                    if !self.resume_last() {
                        self.toast("Pick something to play");
                    }
                    return;
                } else {
                    if !self.resume_last() {
                        self.toast("Pick something to play");
                    }
                    return;
                }
            }
            Target::Remote(device_id) => {
                if device_id.is_none() && self.remote_fresh().is_none() {
                    // Nothing is known to be playing anywhere, which is how
                    // a fresh start looks before the local engine is ready:
                    // pick up where the last run left off, the way the
                    // local branch does. The engine plays it once it is up.
                    if !self.resume_last() {
                        self.toast("Pick a song, album, or playlist");
                    }
                    return;
                }
                self.set_play_pending(vec!["::toggle".into()]);
                if playing == Some(true) {
                    self.remote(RemoteAction::Pause, device_id);
                } else {
                    self.remote(RemoteAction::Play, device_id);
                }
            }
        }
        if let Some(playing) = playing {
            self.optimistic_playing = Some((!playing, Instant::now()));
        }
    }

    fn seek(&mut self, position_ms: u32) {
        if !self.require_transport() {
            return;
        }
        match self.target() {
            Target::Local => self.backend.player(PlayerCommand::Seek(position_ms)),
            Target::Remote(device_id) => {
                if device_id.is_none() && self.remote_fresh().is_none() {
                    self.toast("Nothing is playing. Pick something first");
                    return;
                }
                self.pending_remote_position = Some((position_ms, Instant::now()));
                self.backend.api(ApiRequest::Remote {
                    action: RemoteAction::Seek,
                    device_id,
                    play: None,
                    position_ms,
                    percent: 0,
                    flag: false,
                    repeat: String::new(),
                });
            }
        }
    }

    /// The volume this side set that the engine has yet to confirm, if the
    /// hold is still good. Clears itself once the engine agrees or it expires.
    fn held_local_volume(&mut self, reported: u16) -> Option<u16> {
        match self.pending_local_volume {
            Some((volume, at)) if volume != reported && at.elapsed() < OPTIMISTIC_HOLD => {
                Some(volume)
            }
            _ => {
                self.pending_local_volume = None;
                None
            }
        }
    }

    /// Whether the selected playback target accepts volume changes.
    pub fn can_set_volume(&self) -> bool {
        match self.target() {
            Target::Local => true,
            Target::Remote(id) => {
                // Playback snapshots are fresher than the device picker. Only
                // use a snapshot for this target, never another selected device.
                let device = self
                    .remote_fresh()
                    .and_then(|remote| remote.state.device.as_ref())
                    .filter(|device| id.is_none() || device.id == id)
                    .or_else(|| {
                        id.as_deref().and_then(|id| {
                            self.devices
                                .iter()
                                .find(|device| device.id.as_deref() == Some(id))
                        })
                    });
                device.is_none_or(|device| {
                    !device.is_restricted && device.supports_volume != Some(false)
                })
            }
        }
    }

    /// `settle` is false while the slider is still moving: the level is heard
    /// at once, and Spotify is told where it ended up on release.
    fn set_volume(&mut self, percent: u8, settle: bool) {
        let percent = percent.min(100);
        if !self.transport_ready() {
            self.local.volume = percent_to_volume(percent);
            return;
        }
        match self.target() {
            Target::Local => {
                let volume = percent_to_volume(percent);
                self.local.volume = volume;
                self.pending_local_volume = Some((volume, Instant::now()));
                // The engine echoes `VolumeChanged` only while this device
                // holds the Connect session, so the snapshot that would
                // otherwise persist this may never arrive.
                if self.settings.volume != volume {
                    self.settings.volume = volume;
                    self.settings_dirty = true;
                }
                self.backend.player(if settle {
                    PlayerCommand::Volume(volume)
                } else {
                    PlayerCommand::VolumePreview(volume)
                });
            }
            Target::Remote(_) if !settle || !self.can_set_volume() => {}
            Target::Remote(device_id) => {
                if device_id.is_none() && self.remote_fresh().is_none() {
                    self.toast("Nothing is playing. Pick something first");
                    return;
                }
                self.pending_remote_volume = Some((percent, Instant::now()));
                self.backend.api(ApiRequest::Remote {
                    action: RemoteAction::Volume,
                    device_id,
                    play: None,
                    position_ms: 0,
                    percent,
                    flag: false,
                    repeat: String::new(),
                });
            }
        }
    }

    fn set_shuffle(&mut self, shuffle: bool) {
        self.shuffle_wanted = shuffle;
        self.shuffle_set_at = Some(Instant::now());
        self.session_dirty = true;
        if let Some(assumed) = &mut self.assumed_context {
            assumed.shuffle = Some(shuffle);
        }
        match self.target() {
            Target::Local => {
                self.local.shuffle = shuffle;
                self.backend.player(PlayerCommand::Shuffle(shuffle));
            }
            Target::Remote(device_id) => {
                if let Some(remote) = self.remote.as_mut() {
                    remote.state.shuffle_state = shuffle;
                }
                self.backend.api(ApiRequest::Remote {
                    action: RemoteAction::Shuffle,
                    device_id,
                    play: None,
                    position_ms: 0,
                    percent: 0,
                    flag: shuffle,
                    repeat: String::new(),
                });
            }
        }
    }

    fn set_repeat(&mut self, mode: RepeatMode) {
        if !self.require_transport() {
            return;
        }
        match self.target() {
            Target::Local => {
                self.local.repeat = mode;
                self.repeat_wanted = mode;
                self.session_dirty = true;
                self.backend.player(PlayerCommand::Repeat(mode));
            }
            Target::Remote(device_id) => {
                self.repeat_wanted = mode;
                self.session_dirty = true;
                if let Some(remote) = self.remote.as_mut() {
                    remote.state.repeat_state = mode.api_name().to_string();
                }
                self.backend.api(ApiRequest::Remote {
                    action: RemoteAction::Repeat,
                    device_id,
                    play: None,
                    position_ms: 0,
                    percent: 0,
                    flag: false,
                    repeat: mode.api_name().to_string(),
                });
            }
        }
    }

    fn transfer(&mut self, device_id: String) {
        if !self.require_transport() {
            return;
        }
        if self.alternate_local() {
            self.select_this_computer();
            return;
        }
        if matches!(self.local_playback, LocalPlayback::AlternateReady { .. })
            && self.local.is_active()
            && Some(device_id.as_str()) != self.local_device_id.as_deref()
        {
            self.backend.player(PlayerCommand::Stop);
        }
        if Some(device_id.as_str()) == self.local_device_id.as_deref() {
            self.selected_device = None;
            self.show_devices = false;
            let was_playing = self.now_playing().is_some_and(|now| now.playing);
            self.backend.player(PlayerCommand::Activate);
            if let Some(remote) = self.remote_fresh()
                && let Some(item) = &remote.state.item
            {
                let uri = item.uri().to_string();
                let position = {
                    let base = remote.state.progress_ms.unwrap_or(0);
                    if remote.state.is_playing {
                        base + remote.received_at.elapsed().as_millis() as u32
                    } else {
                        base
                    }
                };
                let mut request = match &remote.state.context {
                    Some(context) if !context.uri.is_empty() => {
                        PlayRequest::context(context.uri.clone()).starting_at_uri(uri)
                    }
                    _ => PlayRequest::tracks(vec![uri]),
                };
                request.position_ms = position;
                self.backend.player(PlayerCommand::Load(self.load_spec(
                    request,
                    was_playing,
                    None,
                )));
            }
            self.poll_remote_soon();
            return;
        }
        let play = self.now_playing().is_some_and(|now| now.playing);
        self.backend.api(ApiRequest::Transfer { device_id, play });
    }

    fn add_to_queue(&mut self, uri: String, label: String) {
        if !self.transport_ready() {
            self.notify_loading_account();
            return;
        }
        if util::uri_kind(&uri) == Some("album") {
            let id = util::uri_id(&uri).unwrap_or_default().to_string();
            if !id.is_empty() {
                self.queue_album(id, label);
                return;
            }
        }
        if self.alternate_local() {
            if uri.contains(":episode:") || uri.contains(":show:") {
                self.toast_error("Podcasts are not supported in alternate playback");
                return;
            }
            let track = util::uri_id(&uri)
                .and_then(|id| self.track_cache.get(id))
                .map(local_from_track)
                .unwrap_or(LocalTrack {
                    uri: uri.clone(),
                    title: label.clone(),
                    ..LocalTrack::default()
                });
            self.backend.player(PlayerCommand::AddToQueue(track));
            self.toast(format!("Added {label} to queue"));
            self.refresh_queue(true);
            return;
        }
        let device_id = match self.target() {
            Target::Local => self.local_device_id.clone(),
            Target::Remote(device_id) => device_id,
        };
        self.backend.api(ApiRequest::AddToQueue {
            uri,
            device_id,
            label,
        });
    }

    pub(crate) fn local_playlist_refreshing(&self, id: u64) -> bool {
        self.spotify_playlist_import
            .as_ref()
            .is_some_and(|import| import.replace == Some(id) && !import.artwork_only)
    }

    fn queue_local_playlist(&mut self, id: u64) {
        const CONNECT_QUEUE_LIMIT: usize = 50;

        #[cfg(any(test, feature = "demo"))]
        let demo = crate::demo::local_interaction(self);
        #[cfg(not(any(test, feature = "demo")))]
        let demo = false;
        if self.offline && !demo {
            self.toast_error("The playback queue is unavailable offline.");
            return;
        }
        let alternate = self.local_mode() || self.alternate_local();
        if alternate {
            if !matches!(self.local_playback, LocalPlayback::AlternateReady { .. }) {
                self.toast_error("Alternate audio isn't ready. Try again when playback is ready.");
                return;
            }
        } else if !self.allows_spotify_player_api() {
            self.notify_loading_account();
            return;
        }
        let Some(index) = self.local_playlist_index(id) else {
            self.toast_error("That playlist is no longer on this device.");
            return;
        };
        let playlist = &self.settings.local_playlists[index];
        let mut tracks = crate::local_playlists::local_tracks(playlist);
        let total = tracks.len();
        tracks.retain(|track| {
            if demo {
                track.video_id.is_some()
            } else if alternate {
                track.video_id.is_some() || track.has_search_metadata()
            } else {
                track.uri.strip_prefix("spotify:track:").is_some_and(|id| {
                    self.track_cache
                        .get(id)
                        .is_none_or(|track| !track.is_local && track.is_playable != Some(false))
                })
            }
        });
        if tracks.is_empty() {
            self.toast_error(if demo {
                "No saved recording matches to queue in the demo."
            } else if alternate {
                "No songs have a title and artist or a saved recording match to queue."
            } else {
                "No songs have playable Spotify track links to queue."
            });
            return;
        }
        let skipped = total - tracks.len();
        let limit = if alternate {
            MAX_QUEUE_TRACKS
        } else {
            CONNECT_QUEUE_LIMIT
        };
        let limited = tracks.len() > limit;
        tracks.truncate(limit);
        let count = tracks.len();
        let label = format!(
            "{count} {} from {}",
            if count == 1 { "song" } else { "songs" },
            playlist.name
        );
        let mut note = String::new();
        if skipped > 0 {
            note.push_str(&format!(" Skipped {skipped} without playable metadata."));
        }
        if limited {
            note.push_str(&format!(" Limit: {limit} playable songs at a time."));
        }
        #[cfg(any(test, feature = "demo"))]
        if demo {
            if self.local.is_active() {
                self.local.queue.extend(tracks);
                self.refresh_queue(true);
            } else if let Some(state) = crate::demo::play_local(
                &self.local,
                LoadSpec {
                    known_tracks: tracks,
                    ..LoadSpec::default()
                },
            ) {
                self.handle_local(state);
            }
            self.toast(format!("Added {label} to queue.{note}"));
            return;
        }
        if alternate {
            self.backend.player(PlayerCommand::AddManyToQueue(tracks));
            self.toast(format!("Added {label} to queue.{note}"));
            return;
        }
        self.toast(format!("Adding {label} to the Spotify queue…{note}"));
        let device_id = match self.target() {
            Target::Local => self.local_device_id.clone(),
            Target::Remote(device_id) => device_id,
        };
        self.backend.api(ApiRequest::AddManyToQueue {
            uris: tracks.into_iter().map(|track| track.uri).collect(),
            device_id,
            label,
        });
    }

    fn queue_album(&mut self, id: String, label: String) {
        let alternate = self.alternate_local();
        let device_id = if alternate {
            None
        } else {
            match self.target() {
                Target::Local => self.local_device_id.clone(),
                Target::Remote(device_id) => device_id,
            }
        };
        if let Some(page) = self.album_pages.get(&id)
            && page.tracks.is_complete()
        {
            self.deliver_album_queue(PendingAlbumQueue {
                id,
                label,
                tracks: page.tracks.items.clone(),
                device_id,
            });
            return;
        }
        if self.pending_album.is_some() {
            self.toast("Still adding the previous album to the queue");
            return;
        }
        self.pending_album = Some(PendingAlbumQueue {
            id: id.clone(),
            label: label.clone(),
            tracks: Vec::new(),
            device_id,
        });
        self.backend
            .api(ApiRequest::QueueAlbumTracks { id, offset: 0 });
        self.toast(format!("Adding {label} to the queue…"));
    }

    fn deliver_album_queue(&mut self, pending: PendingAlbumQueue) {
        let tracks: Vec<Track> = pending
            .tracks
            .iter()
            .filter(|track| {
                !track.is_local && track.is_playable != Some(false) && !track.uri.is_empty()
            })
            .cloned()
            .collect();
        if tracks.is_empty() {
            self.toast_error(format!("No songs of {} can be queued", pending.label));
            return;
        }
        if self.alternate_local() {
            for track in &tracks {
                self.backend
                    .player(PlayerCommand::AddToQueue(local_from_track(track)));
            }
            let count = tracks.len();
            self.toast(format!(
                "Added {} from {} to queue",
                if count == 1 {
                    "1 song".to_string()
                } else {
                    format!("{count} songs")
                },
                pending.label
            ));
            self.refresh_queue(true);
            return;
        }
        let current = match self.target() {
            Target::Local => self.local_device_id.clone(),
            Target::Remote(device_id) => device_id,
        };
        if current != pending.device_id {
            self.toast_error(format!(
                "Playback moved; add {} again on the new device",
                pending.label
            ));
            return;
        }
        let uris = tracks.iter().map(|track| track.uri.clone()).collect();
        self.backend.api(ApiRequest::AddManyToQueue {
            uris,
            device_id: pending.device_id,
            label: pending.label,
        });
    }

    fn select_this_computer(&mut self) {
        self.selected_device = None;
        self.show_devices = false;
        if matches!(self.local_playback, LocalPlayback::AlternateReady { .. }) {
            return;
        }
        if self.local_ready {
            self.backend.player(PlayerCommand::Activate);
        }
    }

    fn adopt_saved(&mut self, uri: &str, revision: u64) {
        if !self.saved_previous.contains_key(uri)
            && self.saved_revisions.get(uri).copied().unwrap_or(0) <= revision
        {
            self.saved.insert(uri.to_string(), true);
        }
    }

    fn advance_saved_revision(&mut self, uri: &str) -> u64 {
        self.saved_revision += 1;
        self.saved_revisions
            .insert(uri.to_string(), self.saved_revision);
        self.saved_revision
    }

    fn finish_saved_mutation(&mut self, uri: &str, revision: u64) -> bool {
        if self.saved_revisions.get(uri) != Some(&revision)
            || !self.saved_previous.contains_key(uri)
        {
            return false;
        }
        self.advance_saved_revision(uri);
        self.saved_pending.remove(uri);
        true
    }

    fn rollback_saved(&mut self, uris: Vec<String>) {
        let previous: Vec<_> = uris
            .iter()
            .map(|uri| {
                self.saved.remove(uri);
                self.saved_previous.remove(uri).flatten()
            })
            .collect();
        self.request_contains(uris.clone());
        for (uri, value) in uris.into_iter().zip(previous) {
            if let Some(value) = value {
                self.saved.insert(uri, value);
            }
        }
    }

    fn set_saved(&mut self, uri: String, saved: bool) {
        let revision = self.advance_saved_revision(&uri);
        self.saved_pending.remove(&uri);
        let previous = self.saved.insert(uri.clone(), saved);
        self.saved_previous.insert(uri.clone(), previous);
        if uri.starts_with("spotify:playlist:") {
            let id = util::uri_id(&uri).unwrap_or_default().to_string();
            self.backend.api(ApiRequest::FollowPlaylist {
                id,
                follow: saved,
                revision,
            });
            return;
        }
        self.backend.api(ApiRequest::SetSaved {
            uris: vec![uri],
            revisions: vec![revision],
            saved,
        });
    }

    // ---- actions -----------------------------------------------------------------

    fn apply_actions(&mut self, ctx: &egui::Context) {
        let mut actions = std::mem::take(&mut self.actions);
        while !actions.is_empty() {
            for action in actions.drain(..) {
                self.apply(action, ctx);
            }
            actions = std::mem::take(&mut self.actions);
        }
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        match action {
            #[cfg(feature = "demo")]
            Action::DemoFixture(fixture) => crate::demo::set_fixture(self, fixture),
            Action::Open(page) => self.open(page),
            Action::OpenUri(uri) => {
                if let Some(page) = Page::from_uri(&uri) {
                    self.open(page);
                }
            }
            Action::Back => {
                if self.can_go_back() {
                    self.history_index -= 1;
                    let page = self.page().clone();
                    self.ensure_loaded(page);
                }
            }
            Action::Forward => {
                if self.can_go_forward() {
                    self.history_index += 1;
                    let page = self.page().clone();
                    self.ensure_loaded(page);
                }
            }
            Action::PlayContext {
                uri,
                offset_uri,
                offset_index,
            } => {
                let mut request = PlayRequest::context(uri);
                request.offset_uri = offset_uri;
                request.offset_position = offset_index;
                self.play_request(request, false);
            }
            Action::PlayUris { uris, index } => {
                if uris.is_empty() {
                    return;
                }
                let (uris, index) = cap_uris(&uris, index);
                let request = PlayRequest::tracks(uris).starting_at_index(index);
                self.play_request(request, false);
            }
            Action::PlayEpisode { uri, resume_ms } => {
                // A row's saved position can lag the active player. Preserve
                // the live position and treat Play on that episode as resume.
                if self.episode_is_at_target(&uri) {
                    if !self.believed_playing() {
                        self.toggle_play();
                    }
                    return;
                }
                let mut request = PlayRequest::tracks(vec![uri]).starting_at_index(0);
                request.position_ms = resume_ms.unwrap_or(0);
                self.play_request(request, false);
            }
            Action::PlayFromRow {
                context,
                uri,
                index,
                resume_ms,
            } => {
                if !matches!(context, RowContext::AlternateQueue { .. })
                    && util::uri_kind(&uri) == Some("episode")
                    && self.episode_is_at_target(&uri)
                {
                    if !self.believed_playing() {
                        self.toggle_play();
                    }
                    return;
                }
                let (mut request, view_context, played) = match context {
                    RowContext::AlternateQueue { revision, current } => {
                        if revision != 0
                            && revision == self.queue_revision
                            && revision == self.local.queue_revision
                            && matches!(self.local_playback, LocalPlayback::AlternateReady { .. })
                        {
                            self.played_row = None;
                            self.queued_play = None;
                            self.intent_track = None;
                            self.clear_play_pending();
                            let index = (!current).then_some(index);
                            #[cfg(any(test, feature = "demo"))]
                            if crate::demo::local_interaction(self) {
                                if let Some(state) =
                                    crate::demo::play_local_queue_row(&self.local, index, &uri)
                                {
                                    self.handle_local(state);
                                }
                                return;
                            }
                            self.backend.player(PlayerCommand::PlayQueueRow {
                                revision,
                                index,
                                uri,
                            });
                        }
                        return;
                    }
                    RowContext::Context {
                        uri: context_uri, ..
                    } => {
                        let request = match self.repeated_row_position(&context_uri, &uri, index) {
                            Some(position) => PlayRequest::context(context_uri.clone())
                                .starting_at_index(position),
                            None => PlayRequest::context(context_uri.clone())
                                .starting_at_uri(uri.clone()),
                        };
                        let played = PlayedRow {
                            context: context_uri,
                            view: false,
                            index,
                            uri,
                        };
                        (request, None, Some(played))
                    }
                    RowContext::Uris(uris) => {
                        let index = if uris.get(index as usize).is_some_and(|held| *held == uri) {
                            index
                        } else {
                            uris.iter()
                                .position(|held| *held == uri)
                                .map_or(index, |position| position as u32)
                        };
                        let (uris, index) = cap_uris(&uris, index);
                        (
                            PlayRequest::tracks(uris).starting_at_index(index),
                            None,
                            None,
                        )
                    }
                    RowContext::View {
                        uris, context_uri, ..
                    } => {
                        let played = uris.get(index as usize).cloned().map(|uri| PlayedRow {
                            context: context_uri.clone(),
                            view: true,
                            index,
                            uri,
                        });
                        let (uris, index) = cap_uris(&uris, index);
                        (
                            PlayRequest::tracks(uris).starting_at_index(index),
                            Some(context_uri),
                            played,
                        )
                    }
                };
                request.position_ms = resume_ms.unwrap_or(0);
                self.play_request(request, false);
                self.played_row = played;
                if let Some(context_uri) = view_context {
                    self.note_recent_context(&context_uri);
                    self.assumed_context = Some(AssumedContext {
                        uri: context_uri,
                        shuffle: None,
                        at: Instant::now(),
                    });
                }
            }
            Action::ShufflePlay(uri) => {
                // librespot and the Web API both start an offsetless play
                // at track one and only then shuffle what follows, so the
                // first songs came out in order. Picking the random start
                // here makes even the first song anyone's guess.
                let mut request = PlayRequest::context(uri.clone());
                request.offset_uri = self.random_track_in(&uri);
                self.play_request(request, true);
            }
            Action::TogglePlay => self.toggle_play(),
            Action::RetryFailedAlternate {
                revision,
                uri,
                error,
            } => {
                if self.alternate_local() {
                    self.backend.player(PlayerCommand::RetryFailedAlternate {
                        revision,
                        uri,
                        error,
                    });
                }
            }
            Action::ReviewFailedAlternate {
                revision,
                uri,
                error,
            } => {
                if self.alternate_local()
                    && self.local.queue_revision == revision
                    && self.local.alternate_terminal_failure
                    && self.local.playback == Playback::Paused
                    && !self.local.loading
                    && !self.any_play_pending()
                    && self.local.error.as_deref() == Some(error.as_str())
                    && self
                        .local
                        .track
                        .as_ref()
                        .is_some_and(|track| track.uri == uri)
                    && let Some((id, index)) = self.failed_alternate_row()
                {
                    crate::ui::local_playlists::open_failed_recording(
                        ctx,
                        id,
                        index,
                        self.local_playlist_tracks_revision,
                        revision,
                        uri,
                        error,
                    );
                }
            }
            Action::Next => {
                if !self.require_transport() {
                    return;
                }
                match self.target() {
                    Target::Local => self.backend.player(PlayerCommand::Next),
                    Target::Remote(device_id) => self.remote(RemoteAction::Next, device_id),
                }
            }
            Action::Previous => {
                if !self.require_transport() {
                    return;
                }
                match self.target() {
                    Target::Local => self.backend.player(PlayerCommand::Previous),
                    Target::Remote(device_id) => self.remote(RemoteAction::Previous, device_id),
                }
            }
            Action::Seek(position_ms) => self.seek(position_ms),
            Action::SeekBy(offset) => {
                if let Some(now) = self.now_playing() {
                    let target = (i64::from(now.position_ms) + offset)
                        .clamp(0, i64::from(now.duration_ms))
                        as u32;
                    self.seek(target);
                }
            }
            Action::SetVolume(percent) => {
                self.volume_before_mute = None;
                self.set_volume(percent, true);
            }
            Action::PreviewVolume(percent) => self.set_volume(percent, false),
            Action::VolumeBy(delta) => {
                if let Some(now) = self.now_playing() {
                    let next =
                        (i16::from(now.volume_percent) + i16::from(delta)).clamp(0, 100) as u8;
                    self.volume_before_mute = None;
                    self.set_volume(next, true);
                } else if self.is_connected() {
                    let current = volume_to_percent(self.local.volume);
                    let next = (i16::from(current) + i16::from(delta)).clamp(0, 100) as u8;
                    self.set_volume(next, true);
                }
            }
            Action::ToggleMute => {
                if !self.can_set_volume() {
                    return;
                }
                let current = self
                    .now_playing()
                    .map(|now| now.volume_percent)
                    .unwrap_or_else(|| volume_to_percent(self.local.volume));
                if current == 0 {
                    let restore = self.volume_before_mute.take().unwrap_or(50).max(5);
                    self.set_volume(restore, true);
                } else {
                    self.volume_before_mute = Some(current);
                    self.set_volume(0, true);
                }
            }
            Action::ToggleShuffle => {
                self.set_shuffle(!self.shuffle_wanted);
            }
            Action::SetShuffle(shuffle) => self.set_shuffle(shuffle),
            Action::CycleRepeat => {
                let mode = self
                    .now_playing()
                    .map_or(self.repeat_wanted, |now| now.repeat);
                self.set_repeat(mode.next());
            }
            Action::SetRepeat(mode) => self.set_repeat(mode),
            Action::AddToQueue { uri, label } => self.add_to_queue(uri, label),
            Action::QueueLocalPlaylist(id) => self.queue_local_playlist(id),
            Action::MoveQueueRowNext {
                revision,
                index,
                uri,
            } => {
                self.edit_queue_row(revision, index, uri, true);
            }
            Action::RemoveQueueRow {
                revision,
                index,
                uri,
            } => {
                self.edit_queue_row(revision, index, uri, false);
            }
            Action::ToggleSaved(uri) => {
                let saved = self.saved.get(&uri).copied().unwrap_or(false);
                self.set_saved(uri, !saved);
            }
            Action::AddToPlaylist {
                playlist_id,
                playlist_name,
                uris,
                position,
                confirmed,
            } => self.add_to_playlist(playlist_id, playlist_name, uris, position, confirmed),
            Action::RemoveFromPlaylist { playlist_id, uris } => {
                let snapshot_id = self
                    .playlist_pages
                    .get(&playlist_id)
                    .and_then(|page| page.playlist.get())
                    .and_then(|playlist| playlist.snapshot_id.clone());
                if let Some(page) = self.playlist_pages.get_mut(&playlist_id) {
                    let removed: HashSet<&str> = uris.iter().map(String::as_str).collect();
                    page.items.retain(|item| {
                        item.playable()
                            .is_none_or(|playable| !removed.contains(playable.uri()))
                    });
                }
                self.playlist_busy = true;
                self.backend.api(ApiRequest::RemoveFromPlaylist {
                    playlist_id,
                    uris,
                    snapshot_id,
                });
            }
            Action::MoveInPlaylist {
                playlist_id,
                from,
                to,
            } => {
                if self.playlist_rows_stale(&playlist_id) {
                    self.toast_error("Wait for the playlist to update");
                    return;
                }
                let snapshot_id = self
                    .playlist_pages
                    .get(&playlist_id)
                    .and_then(|page| page.playlist.get())
                    .and_then(|playlist| playlist.snapshot_id.clone());
                if let Some(page) = self.playlist_pages.get_mut(&playlist_id) {
                    page.items.reorder(from as usize, to as usize);
                }
                self.playlist_busy = true;
                self.backend.api(ApiRequest::ReorderPlaylist {
                    playlist_id,
                    range_start: from,
                    insert_before: to,
                    snapshot_id,
                });
            }
            Action::ShowDialog(dialog) => {
                if dialog == Dialog::Jump {
                    self.jump = JumpState {
                        focus_pending: true,
                        ..JumpState::default()
                    };
                }
                self.dialog = Some(dialog);
            }
            Action::CloseDialog => {
                self.dialog = None;
                self.jump.entries = None;
                self.jump.ranked = None;
            }
            Action::SetStatsPeriod(period) => self.stats_period = period,
            Action::ClearHistory => {
                if self.history_clear.is_none() && self.user_id().is_some() {
                    self.history_revision += 1;
                    self.history_clear = Some((self.history_revision, self.plays.len()));
                    self.backend.send(Command::ClearHistory {
                        revision: self.history_revision,
                    });
                }
            }
            Action::CreatePlaylist {
                name,
                public,
                add_uris,
            } => {
                self.playlist_busy = true;
                self.dialog = Some(Dialog::CreatePlaylist {
                    name: name.clone(),
                    public,
                    add_uris,
                });
                self.backend.api(ApiRequest::CreatePlaylist {
                    name,
                    public,
                    description: String::new(),
                });
            }
            Action::UpdatePlaylist {
                id,
                name,
                description,
                public,
            } => {
                self.dialog = None;
                let changes = self.changed_playlist_details(&id, name, description, public);
                if changes.kept_description {
                    self.toast_error(
                        "Spotify doesn't let apps remove a playlist description, so it was kept",
                    );
                }
                if changes.name.is_some()
                    || changes.description.is_some()
                    || changes.public.is_some()
                {
                    self.playlist_busy = true;
                    self.backend.api(ApiRequest::UpdatePlaylist {
                        id,
                        name: changes.name,
                        description: changes.description,
                        public: changes.public,
                    });
                }
            }
            Action::DeletePlaylist(id) => {
                self.dialog = None;
                if let Some(playlists) = self.library.playlists.get_mut() {
                    playlists.retain(|playlist| playlist.id != id);
                }
                self.set_saved(format!("spotify:playlist:{id}"), false);
            }
            Action::Transfer(device_id) => self.transfer(device_id),
            Action::ActivateReceiver(receiver) => {
                if !self.require_transport() || self.alternate_local() {
                    return;
                }
                if self.activating_receiver.is_none() {
                    self.activating_receiver = Some(receiver.name.clone());
                    self.backend.send(Command::ActivateReceiver(receiver));
                }
            }
            Action::RefreshDevices => {
                if !self.allows_spotify_player_api() {
                    return;
                }
                self.devices_fetched_at = None;
                self.refresh_devices();
                self.backend.send(Command::DiscoverReceivers);
            }
            Action::RefreshQueue => self.refresh_queue(true),
            Action::CopyLink(url) => {
                ctx.copy_text(url);
                self.toast("Link copied");
            }
            Action::CopySignInLink(text) => {
                ctx.copy_text(text);
                self.toast("Sign-in link copied");
            }
            Action::Search(query) => {
                let typed = query == self.search.query;
                self.search.query = query.clone();
                self.search.typed_at = None;
                self.open(Page::Search);
                if self.local_mode() {
                    return;
                }
                if typed {
                    self.submit_typed_search(query.trim().to_string());
                } else {
                    self.search.edit_run += 1;
                    self.run_search(query.trim().to_string());
                }
            }
            Action::EndSearchRun => self.search.edit_run += 1,
            Action::SetSearchFilter(filter) => self.search.filter = filter,
            Action::FocusSearch => {
                self.search.focus_requested = true;
                if !matches!(self.page(), Page::Search) {
                    self.open(Page::Search);
                }
            }
            Action::LoadMore(page) => self.load_more(page),
            Action::LoadMoreArtistAlbums(id) => {
                let Some(page) = self.artist_pages.get_mut(&id) else {
                    return;
                };
                let groups = page.filter.groups().to_string();
                let list = page.albums.entry(groups.clone()).or_default();
                if let Some(offset) = list.next_offset.filter(|_| list.can_load_more()) {
                    list.begin(offset);
                    self.backend
                        .api(ApiRequest::ArtistAlbums { id, groups, offset });
                }
            }
            Action::SetDiscographyFilter { artist_id, filter } => {
                if let Some(page) = self.artist_pages.get_mut(&artist_id) {
                    page.filter = filter;
                }
                self.load_artist_albums(&artist_id, filter);
            }
            Action::ToggleShowAllTop(id) => {
                if let Some(page) = self.artist_pages.get_mut(&id) {
                    page.show_all_top = !page.show_all_top;
                }
            }
            Action::Reload(page) => self.reload(page),
            Action::SignInWithPersonalApp(client_id) => {
                if self.offline {
                    return;
                }
                let client_id = client_id.trim();
                if !crate::auth::valid_client_id(client_id) {
                    self.handle_auth(AuthStatus::Failed(
                        "Copy the Client ID from your Spotify app settings and try again.".into(),
                    ));
                    return;
                }
                self.settings.web_client_id = Some(client_id.to_owned());
                self.save_settings();
                self.handle_auth(AuthStatus::SignedOut);
                self.auth = AuthStatus::Connecting;
                self.backend.send(Command::SignIn {
                    client_id: client_id.to_owned(),
                });
            }
            Action::CancelSignIn => self.backend.send(Command::CancelSignIn),
            Action::SpotifyWebSignIn => {
                if !self.offline && self.can_start_spotify_web_sign_in() {
                    if self.initial_web_import_visible() {
                        self.spotify_web = WebSession::WaitingForSignIn;
                    }
                    self.backend.send(Command::SpotifyWebSignIn);
                }
            }
            Action::SpotifyWebCancelSignIn => self.backend.send(Command::SpotifyWebCancelSignIn),
            Action::SpotifyWebSignOut => {
                self.backend.send(Command::SpotifyWebSignOut);
                self.cancel_spotify_web_import();
                self.spotify_web = WebSession::SignedOut;
                self.spotify_web_playlists.clear();
                self.spotify_web_loading = false;
                self.spotify_web_error = None;
            }
            Action::SignOut => {
                self.spotify_playlist_import_pending = false;
                self.backend.send(Command::SignOut);
                self.handle_auth(AuthStatus::SignedOut);
                self.history = vec![Page::Home];
                self.history_index = 0;
            }
            Action::OpenSpotifyPlaylistPicker => {
                self.initial_web_import = InitialWebImport::Unavailable;
                self.spotify_web_picker = false;
                self.open_spotify_playlist_picker(ctx);
            }
            Action::OpenSpotifyWebPlaylistPicker => {
                if self.initial_web_import == InitialWebImport::Available {
                    self.initial_web_import = if *self.page() == Page::Home
                        && !self.sign_in_visible()
                        && self.settings.local_playlists.is_empty()
                        && matches!(self.auth, AuthStatus::SignedOut | AuthStatus::Starting)
                        && matches!(self.spotify_web, WebSession::SignedOut)
                    {
                        InitialWebImport::Open
                    } else {
                        InitialWebImport::Unavailable
                    };
                }
                self.spotify_web_picker = true;
                self.open_spotify_playlist_picker(ctx);
            }
            Action::ImportSpotifyPlaylist { id, refresh } => {
                self.start_spotify_playlist_import(id, refresh, None);
            }
            Action::ConfirmRefreshLocalPlaylist => {
                if let Some(Dialog::ConfirmRefreshLocalPlaylist { id, source, .. }) =
                    self.dialog.clone()
                {
                    self.dialog = None;
                    crate::ui::local_playlists::note_refresh_requested(ctx, id);
                    self.start_spotify_playlist_import(
                        source.playlist_id.clone(),
                        Some(id),
                        Some(source),
                    );
                }
            }
            Action::ImportSpotifyExport(text) => self.import_spotify_export(&text),
            Action::ChooseSpotifyExportFile => self.choose_spotify_export_file(ctx),
            Action::ImportLocalPlaylist {
                name,
                text,
                replace,
            } => {
                self.import_local_playlist(name, text, replace, false);
            }
            Action::ImportLibraryTrackList { name, text } => {
                self.import_local_playlist(name, text, None, true);
            }
            Action::ImportPlaylistLinks {
                request,
                text,
                youtube_only,
            } => {
                self.start_playlist_link_import(request, &text, youtube_only);
            }
            Action::StopPlaylistLinkImport(request) => {
                if self.playlist_links_importing(request) {
                    if self
                        .playlist_link_import
                        .as_ref()
                        .and_then(|batch| batch.current)
                        .is_some_and(|(current, _)| {
                            self.spotify_playlist_import
                                .as_ref()
                                .is_some_and(|import| import.request == current)
                        })
                    {
                        self.spotify_playlist_import = None;
                    }
                    self.finish_playlist_link_import(Some("Import stopped."));
                }
            }
            Action::OpenLocalPlaylist(id) => self.local_playlist_selected = Some(id),
            Action::ShowSignIn => {
                self.initial_web_import = InitialWebImport::Unavailable;
                self.show_sign_in = true;
            }
            Action::OpenOnboarding => {
                self.initial_web_import = InitialWebImport::Unavailable;
                self.show_onboarding = true;
                ctx.request_repaint();
            }
            Action::OpenLocalLibrary => {
                if std::mem::take(&mut self.show_onboarding) {
                    let page = if self.initial_web_import_visible() {
                        Page::Home
                    } else {
                        Page::Settings
                    };
                    self.open(page);
                    ctx.request_repaint();
                }
                self.initial_web_import = InitialWebImport::Unavailable;
                self.show_sign_in = false;
                self.spotify_playlist_import_pending = false;
            }
            Action::PlayLocalPlaylist { id, track } => self.play_local_playlist(id, track),
            Action::FindLocalPlaylistMatches(id) => self.find_local_playlist_matches(id),
            Action::CheckLocalPlaylistRecording {
                playlist,
                track,
                request,
                link,
            } => {
                self.direct_recording_check = None;
                if self.offline {
                    self.toast_error("Go online to check a YouTube link.");
                    return;
                }
                if self.local_playlist_matching.contains(&playlist)
                    || self.local_playlist_refreshing(playlist)
                {
                    self.toast_error(
                        "Wait for the playlist to finish updating, then check the link again.",
                    );
                    return;
                }
                let Some(original_tracks) = self
                    .settings
                    .local_playlists
                    .iter()
                    .find(|list| list.id == playlist && track < list.tracks.len())
                    .map(|list| list.tracks.clone())
                else {
                    self.toast_error("That song is no longer in the playlist. Reopen it and check the link again.");
                    return;
                };
                let id = crate::local_playlists::youtube_video_id(&link);
                self.direct_recording_check = Some(DirectRecordingCheck {
                    request,
                    playlist,
                    track,
                    original_tracks,
                    result: id
                        .is_none()
                        .then(|| Err("Paste a valid YouTube video link.".to_owned())),
                });
                if let Some(id) = id {
                    self.backend
                        .send(Command::CheckLocalPlaylistRecording { request, id });
                }
            }
            Action::CancelLocalPlaylistRecording(request) => {
                if self
                    .direct_recording_check
                    .as_ref()
                    .is_some_and(|check| check.request == request)
                {
                    self.direct_recording_check = None;
                }
            }
            Action::SaveLocalPlaylistRecording(request) => {
                let Some(check) = self
                    .direct_recording_check
                    .as_ref()
                    .filter(|check| check.request == request)
                else {
                    self.toast_error("The link check expired. Check the link again before saving.");
                    return;
                };
                if self.local_playlist_matching.contains(&check.playlist)
                    || self.local_playlist_refreshing(check.playlist)
                {
                    self.toast_error(
                        "Wait for the playlist to finish updating, then check the link again.",
                    );
                    return;
                }
                if !self.settings.local_playlists.iter().any(|list| {
                    list.id == check.playlist
                        && list.tracks.len() == check.original_tracks.len()
                        && list
                            .tracks
                            .iter()
                            .zip(&check.original_tracks)
                            .all(|(track, original)| track.same_except_spotify_art(original))
                }) {
                    self.direct_recording_check.as_mut().unwrap().result = Some(Err(
                        "The playlist changed. Reopen the song and check the link again.".into(),
                    ));
                    self.toast_error(
                        "The playlist changed. Reopen the song and check the link again.",
                    );
                    return;
                }
                let Some(Ok(candidate)) = check.result.clone() else {
                    self.toast_error("Check the link before saving the recording.");
                    return;
                };
                let (playlist, track) = (check.playlist, check.track);
                if self.set_local_playlist_match(playlist, track, Some(candidate), true) {
                    self.direct_recording_check = None;
                    self.toast("Recording saved");
                }
            }
            Action::UseLocalPlaylistSuggestions(id) => self.use_local_playlist_suggestions(id),
            Action::RefreshLocalPlaylistArtwork(id) => self.refresh_local_playlist_artwork(id, ctx),
            Action::ChooseLocalPlaylistCover(id) => self.choose_local_playlist_cover(id, ctx),
            Action::ResetLocalPlaylistCover(id) => self.set_local_playlist_cover(id, None, ctx),
            Action::SelectLocalPlaylistMatch {
                playlist,
                track,
                candidate,
            } => {
                self.select_local_playlist_match(playlist, track, candidate);
            }
            Action::RenameLocalPlaylist { playlist, name } => {
                self.rename_local_playlist(playlist, name)
            }
            Action::RemoveLocalPlaylistTrack { playlist, track } => {
                self.remove_local_playlist_track(playlist, track)
            }
            Action::MoveLocalPlaylistTrack {
                playlist,
                track,
                up,
            } => self.move_local_playlist_track(playlist, track, up),
            Action::AppendLocalPlaylistTracks { playlist, text } => {
                self.append_local_playlist_tracks(playlist, text)
            }
            Action::ResetLocalPlaylistMatch { playlist, track } => {
                if self.set_local_playlist_match(playlist, track, None, false)
                    && let Some(matches) = self
                        .local_playlist_candidates
                        .get_mut(&playlist)
                        .and_then(|rows| rows.get_mut(track))
                {
                    *matches = None;
                }
            }
            Action::RemoveLocalPlaylist(id) => {
                if self.local_playlist_refreshing(id) || self.local_playlist_matching.contains(&id)
                {
                    self.toast_error(
                        "Wait for this playlist to finish updating before removing it.",
                    );
                    return;
                }
                let Some(index) = self.local_playlist_index(id) else {
                    return;
                };
                let playlist = self.settings.local_playlists.remove(index);
                if !self.write_local_playlists() {
                    self.settings.local_playlists.insert(index, playlist);
                    return;
                }
                if let Some(cover) = playlist.custom_cover {
                    ctx.forget_image(&crate::images::playlist_cover_url(cover));
                    self.backend.delete_playlist_cover(cover);
                }
                self.pending_thumbnail_discards.extend(
                    playlist
                        .tracks
                        .iter()
                        .flat_map(|track| track.artwork_ids())
                        .map(str::to_owned),
                );
                self.local_playlist_candidates.remove(&id);
                self.local_playlist_failed.remove(&id);
                self.local_playlist_metadata_failed.remove(&id);
                self.local_playlist_auto_match
                    .retain(|(queued, _, _)| *queued != id);
                if *self.page() == Page::ImportedPlaylist(id) {
                    self.history[self.history_index] = Page::Home;
                    self.session_dirty = true;
                }
                if self.local_playlist_selected == Some(id) {
                    self.local_playlist_selected = self
                        .settings
                        .local_playlists
                        .first()
                        .map(|playlist| playlist.id);
                }
            }
            Action::ToggleSidebar => {
                self.settings.sidebar_visible = !self.settings.sidebar_visible;
                self.settings_dirty = true;
            }
            Action::ToggleSidebarCollapsed => {
                self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
                // Folding a hidden library opens it out: the key brought it
                // back, so the rail is what appears.
                self.settings.sidebar_visible = true;
                self.settings_dirty = true;
            }
            Action::ToggleQueuePanel => {
                self.show_queue_panel = !self.show_queue_panel;
                if self.show_queue_panel {
                    self.show_lyrics_panel = false;
                    self.show_now_playing_panel = false;
                    self.refresh_queue(true);
                }
            }
            Action::ToggleLyricsPanel => {
                self.show_lyrics_panel = !self.show_lyrics_panel;
                if self.show_lyrics_panel {
                    self.show_queue_panel = false;
                    self.show_now_playing_panel = false;
                    self.lyrics_following = true;
                    self.request_lyrics();
                }
            }
            Action::ToggleNowPlayingPanel => {
                self.show_now_playing_panel = !self.show_now_playing_panel;
                if self.show_now_playing_panel {
                    self.show_queue_panel = false;
                    self.show_lyrics_panel = false;
                    self.refresh_queue(true);
                    self.prefetch_now_playing_artist();
                }
                self.note_session_change();
            }
            Action::SetHomeFilter(filter) => self.home.filter = filter,
            Action::RetryLyrics => self.request_lyrics(),
            Action::SetLyricsOffset(offset) => {
                self.lyrics_offset_ms = offset.clamp(-10_000, 10_000);
                self.lyrics_line_shown = None;
            }
            Action::ToggleFullscreenLyrics => {
                self.fullscreen_lyrics = !self.fullscreen_lyrics;
                self.fullscreen_reached = false;
                if self.fullscreen_lyrics {
                    self.lyrics_following = true;
                    self.request_lyrics();
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen_lyrics));
            }
            Action::ToggleDevicesPopup => {
                self.show_devices = !self.show_devices;
                if self.show_devices && self.allows_spotify_player_api() {
                    self.refresh_devices();
                    // Receivers waiting on the network are invisible to the
                    // Web API, so look for them ourselves.
                    self.backend.send(Command::DiscoverReceivers);
                }
            }
            Action::CheckForUpdates => self.check_for_updates(true),
            Action::DownloadUpdate => self.download_update(ctx),
            Action::SettingsChanged => {
                self.settings_dirty = true;
                ctx.set_theme(match self.settings.theme {
                    ThemeChoice::Dark => egui::ThemePreference::Dark,
                    ThemeChoice::Light => egui::ThemePreference::Light,
                    ThemeChoice::System => egui::ThemePreference::System,
                });
            }
            Action::RestartEngine => {
                if self.user.is_none() {
                    if !self.offline
                        && matches!(self.auth, AuthStatus::SignedOut | AuthStatus::Failed(_))
                    {
                        self.start_signed_out_audio();
                    }
                    return;
                }
                if !self.is_confirmed_premium() {
                    self.settings.playback_backend = PlaybackBackend::Alternate;
                }
                self.save_settings();
                let config = engine_config(
                    &self.dirs,
                    &self.settings,
                    std::sync::Arc::clone(&self.winamp.tap),
                    std::sync::Arc::clone(&self.winamp.eq),
                );
                self.backend.send(Command::RestartEngine {
                    config,
                    mode: self.settings.playback_backend,
                    alternate: AlternateConfig::from_settings(&self.settings),
                });
                if self.local_ready || self.settings.playback_backend == PlaybackBackend::Alternate
                {
                    self.toast("Restarting local playback");
                }
            }
            Action::SelectLocalPlayback => self.select_this_computer(),
            Action::ShowWindow => {
                if self.window_hidden {
                    // No window exists; the outer loop creates one.
                    self.wants_show = true;
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
            Action::HideWindow => {
                if self.tray.is_some() {
                    self.hide_intent = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Action::EnablePlayback => {
                if self.user.is_none() {
                    self.notify_loading_account();
                    return;
                }
                if !self.is_confirmed_premium() {
                    self.apply_free_alternate_mode();
                    return;
                }
                if self.settings.playback_backend == PlaybackBackend::Alternate {
                    self.open(Page::Settings);
                    self.toast(if crate::alternate::has_bundled_ytdlp() {
                        "Apply playback settings to start alternate local audio"
                    } else {
                        "Set a Piped API URL or yt-dlp path, then apply playback settings"
                    });
                    return;
                }
                if !self.local_ready
                    && !matches!(
                        self.local_playback,
                        LocalPlayback::Authorizing | LocalPlayback::Connecting
                    )
                {
                    self.settings.playback_authorized = true;
                    self.settings_dirty = true;
                    self.backend.send(Command::AuthorizePlayback);
                }
            }
            Action::OpenUrl(url) => ctx.open_url(egui::OpenUrl::new_tab(url)),
            Action::ClearArtCache => self.backend.send(Command::ClearArtCache),
            Action::SaveProxyPassword => self.save_proxy_password(),
            Action::ImportYoutubeCookies(path) => {
                self.backend.send(Command::ImportYoutubeCookies(path));
            }
            Action::RemoveYoutubeCookies => self.backend.send(Command::RemoveYoutubeCookies),
            Action::ClearLibraryCache => {
                for page in self.playlist_pages.values_mut() {
                    page.pending_cache = None;
                }
                self.backend.send(Command::ClearLibraryCache);
            }
            Action::ToggleWinampWindow => {
                // One window at a time: this one closes and the loop in
                // `main` opens the other kind where each was last.
                if self.settings.winamp_window {
                    self.winamp.remember_position();
                } else {
                    self.session_window_size = self.last_window_size.or(self.session_window_size);
                    self.session_window_pos = self.last_window_pos.or(self.session_window_pos);
                }
                self.settings.winamp_window = !self.settings.winamp_window;
                self.settings_dirty = true;
                self.switch_intent = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Action::SetSkin(name) => {
                self.settings.skin = name;
                self.settings_dirty = true;
            }
            Action::InstallSkin(path) => {
                self.winamp.install(path, &self.dirs.skins_dir(), ctx);
            }
            Action::SetSkinScale(scale) => {
                self.settings.skin_scale = Some(scale);
                self.settings_dirty = true;
            }
            Action::ToggleWinampOnTop => {
                self.settings.winamp_on_top = !self.settings.winamp_on_top;
                self.settings_dirty = true;
            }
            Action::ToggleWinampPlaylist => {
                self.settings.playlist_open = !self.settings.playlist_open;
                self.settings_dirty = true;
                if self.settings.playlist_open {
                    self.refresh_queue(false);
                }
            }
            Action::SetPlaylistHeight(height) => {
                self.settings.playlist_height = height.clamp(
                    crate::skin::layout::PLAYLIST_MIN_HEIGHT,
                    crate::skin::layout::PLAYLIST_MAX_HEIGHT,
                );
                self.settings_dirty = true;
            }
            Action::ToggleWinampEq => {
                self.settings.eq_open = !self.settings.eq_open;
                self.settings_dirty = true;
            }
            Action::ToggleEq => {
                self.settings.eq_on = !self.settings.eq_on;
                self.push_eq();
            }
            Action::SetEqBand(band, gain_db) => {
                if let Some(slot) = self.settings.eq_bands_db.get_mut(band) {
                    *slot = gain_db.clamp(-crate::eq::RANGE_DB, crate::eq::RANGE_DB);
                    self.push_eq();
                }
            }
            Action::FlattenEq => {
                self.settings.eq_bands_db = [0.0; 10];
                self.push_eq();
            }
            Action::SetEqPreamp(gain_db) => {
                self.settings.eq_preamp_db = gain_db.clamp(-crate::eq::RANGE_DB, 0.0);
                self.push_eq();
            }
            Action::ApplyEqPreset(index) => {
                if let Some(preset) = crate::eq::PRESETS.get(index) {
                    self.settings.eq_bands_db = preset.bands_db;
                    self.settings.eq_on = true;
                    self.push_eq();
                }
            }
            Action::SetBalance(balance) => {
                self.settings.balance = balance.clamp(-1.0, 1.0);
                self.push_eq();
            }
            Action::ToggleMono => {
                self.settings.mono = !self.settings.mono;
                self.push_eq();
            }
            Action::ToggleWinampShade => {
                self.settings.winamp_shaded = !self.settings.winamp_shaded;
                self.settings_dirty = true;
            }
            Action::ToggleWinampPlaylistShade => {
                self.settings.playlist_shaded = !self.settings.playlist_shaded;
                self.settings_dirty = true;
            }
            Action::CycleVisualiser => {
                self.settings.vis = self.settings.vis.next();
                self.settings_dirty = true;
                self.winamp.analyser.reset();
            }
            Action::OpenSkinsFolder => {
                let folder = self.dirs.skins_dir();
                let opened =
                    std::fs::create_dir_all(&folder).and_then(|()| open::that_detached(&folder));
                if let Err(error) = opened {
                    self.toast_error(format!("Couldn't open {}: {error}", folder.display()));
                }
            }
            Action::Quit => {
                self.quit_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn changed_playlist_details(
        &self,
        id: &str,
        name: String,
        description: String,
        public: bool,
    ) -> PlaylistDetailChanges {
        let original = self
            .playlist_pages
            .get(id)
            .and_then(|page| page.playlist.get())
            .or_else(|| {
                self.library
                    .playlists
                    .get()
                    .and_then(|playlists| playlists.iter().find(|playlist| playlist.id == id))
            });
        let original_description = original
            .and_then(|playlist| playlist.description.as_deref())
            .map(util::strip_html)
            .unwrap_or_default();
        let cleared = description.is_empty();
        PlaylistDetailChanges {
            name: original
                .is_none_or(|playlist| playlist.name != name)
                .then_some(name),
            kept_description: cleared && !original_description.is_empty(),
            description: (!cleared && description != original_description).then_some(description),
            public: original
                .is_none_or(|playlist| playlist.public != Some(public))
                .then_some(public),
        }
    }

    pub fn toast(&mut self, message: impl Into<String>) {
        self.toasts.push(Toast {
            message: message.into(),
            kind: ToastKind::Info,
            created: Instant::now(),
        });
        self.cap_toasts();
    }

    pub fn toast_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        log::warn!("{message}");
        self.toasts.push(Toast {
            message,
            kind: ToastKind::Error,
            created: Instant::now(),
        });
        self.cap_toasts();
    }

    fn cap_toasts(&mut self) {
        let excess = self.toasts.len().saturating_sub(4);
        self.toasts.drain(..excess);
    }

    /// Playlists the signed-in user can add to.
    pub fn editable_playlists(&self) -> Vec<(String, String)> {
        let Some(user_id) = self.user_id() else {
            return Vec::new();
        };
        self.library
            .playlists
            .get()
            .map(|playlists| {
                playlists
                    .iter()
                    .filter(|playlist| playlist.owned_by(user_id) || playlist.collaborative)
                    .map(|playlist| (playlist.id.clone(), playlist.name.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The album, playlist, or Liked Songs the interface treats as playing.
    pub fn playing_context_heading(&self) -> Option<(String, Page)> {
        let uri = self.playing_context_uri()?;
        if uri.ends_with(":collection") {
            return Some(("Liked Songs".into(), Page::LikedSongs));
        }
        if let Some(id) = uri.strip_prefix("spotify:playlist:") {
            let name = self
                .library
                .playlists
                .get()
                .and_then(|playlists| {
                    playlists
                        .iter()
                        .find(|playlist| playlist.id == id)
                        .map(|playlist| playlist.name.clone())
                })
                .or_else(|| {
                    self.playlist_pages
                        .get(id)
                        .and_then(|page| page.playlist.get().map(|playlist| playlist.name.clone()))
                })
                .unwrap_or_else(|| "Playlist".into());
            return Some((name, Page::Playlist(id.to_string())));
        }
        if let Some(id) = uri.strip_prefix("spotify:album:") {
            let name = self
                .album_pages
                .get(id)
                .and_then(|page| page.album.get().map(|album| album.name.clone()))
                .or_else(|| {
                    self.now_playing()
                        .filter(|now| now.album_id.as_deref() == Some(id))
                        .map(|now| now.album_name.clone())
                })
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| "Album".into());
            return Some((name, Page::Album(id.to_string())));
        }
        if let Some(id) = uri.strip_prefix("spotify:artist:") {
            let name = self
                .now_playing()
                .and_then(|now| {
                    now.artists
                        .iter()
                        .find(|artist| artist.id.as_deref() == Some(id))
                        .map(|artist| artist.name.clone())
                })
                .unwrap_or_else(|| "Artist".into());
            return Some((name, Page::Artist(id.to_string())));
        }
        if let Some(id) = uri.strip_prefix("spotify:show:") {
            return Some(("Podcast".into(), Page::Show(id.to_string())));
        }
        None
    }

    /// Whether a loaded playlist already holds the song, as far as the
    /// pages fetched so far can tell.
    pub fn playlist_holds(&self, playlist_id: &str, uri: &str) -> bool {
        self.playlist_contains_any(playlist_id, std::slice::from_ref(&uri.to_string()))
    }

    /// The playing playlist as a row context when the listener can edit
    /// it, so the playing song's menu can take it out of that playlist.
    pub fn playing_editable_context(&self, uri: &str) -> Option<RowContext> {
        let context_uri = self.playing_context_uri()?;
        let id = context_uri.strip_prefix("spotify:playlist:")?.to_string();
        let editable = self
            .editable_playlists()
            .iter()
            .any(|(playlist_id, _)| *playlist_id == id);
        editable.then(|| RowContext::View {
            uris: std::sync::Arc::from([uri.to_string()]),
            context_uri: context_uri.clone(),
            editable_playlist: Some((id, None)),
        })
    }

    fn playlist_contains_any(&self, playlist_id: &str, uris: &[String]) -> bool {
        let Some(page) = self.playlist_pages.get(playlist_id) else {
            return false;
        };
        let wanted: HashSet<&str> = uris.iter().map(String::as_str).collect();
        page.items.items.iter().any(|item| {
            item.playable()
                .is_some_and(|playable| wanted.contains(playable.uri()))
        })
    }

    fn playlist_rows_stale(&self, playlist_id: &str) -> bool {
        self.playlist_pages.get(playlist_id).is_some_and(|page| {
            page.cache_provisional
                || (page.cache_complete
                    && page
                        .playlist
                        .get()
                        .and_then(|playlist| playlist.snapshot_id.as_ref())
                        != page.cache_snapshot.as_ref())
        })
    }

    fn add_to_playlist(
        &mut self,
        playlist_id: String,
        playlist_name: String,
        uris: Vec<String>,
        position: Option<u32>,
        confirmed: bool,
    ) {
        if position.is_some() && self.playlist_rows_stale(&playlist_id) {
            self.toast_error("Wait for the playlist to update");
            return;
        }
        if !confirmed && self.playlist_contains_any(&playlist_id, &uris) {
            let title = uris
                .first()
                .and_then(|uri| crate::util::uri_id(uri))
                .and_then(|id| self.track_cache.get(id))
                .map(|track| track.name.clone())
                .unwrap_or_else(|| {
                    if uris.len() > 1 {
                        "these songs".into()
                    } else {
                        "this song".into()
                    }
                });
            self.dialog = Some(Dialog::ConfirmAddToPlaylist {
                playlist_id,
                playlist_name,
                uris,
                title,
                position,
            });
            return;
        }
        self.dialog = None;
        self.playlist_busy = true;
        self.backend.api(ApiRequest::AddToPlaylist {
            playlist_id,
            playlist_name,
            uris,
            position,
        });
    }
}

impl App {
    pub fn pump(&mut self, ctx: &egui::Context) {
        self.handle_control_commands();
        self.handle_events(ctx);
        self.settle_local_mode();
        self.finish_local_playlist_cover(ctx);
        self.finish_spotify_export_file(ctx);
        self.finish_update_download();
        self.handle_media_commands();
        self.handle_tray();
        self.tick(ctx);
        self.apply_actions(ctx);
        self.discard_unused_thumbnails(ctx, true);
    }

    /// Everything that must keep happening whether or not a window exists:
    /// backend events, MPRIS, the tray, polling, and pending actions. The
    /// headless loop in `main` drives this with a windowless context while
    /// the app lives in the tray.
    pub fn background_frame(&mut self, ctx: &egui::Context) {
        self.pump(ctx);
        self.sync_media_controls();
    }

    pub fn frame_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        self.apply_theme(ctx);
        self.lock_scroll_axis(ctx);
        if self.spotify_playlist_import_pending
            && (self.spotify_web_picker && matches!(self.spotify_web, WebSession::SignedIn { .. })
                || !self.spotify_web_picker && self.is_connected() && self.user_id().is_some())
        {
            self.open_spotify_playlist_picker(ctx);
        }
        // The mini player has no sign-in screen; someone who needs one gets
        // the big window.
        let needs_sign_in = self.sign_in_visible();
        if self.settings.winamp_window && needs_sign_in && !self.switch_intent {
            self.actions.push(Action::ToggleWinampWindow);
        }
        if self.settings.winamp_window {
            crate::ui::winamp::show(self, ui);
        } else {
            crate::ui::show(self, ui);
        }
        self.apply_actions(ctx);
        self.sync_media_controls();

        if !self.settings.winamp_window {
            if let Some(rect) = ctx.input(|input| input.viewport().inner_rect) {
                self.last_window_size = Some([rect.width(), rect.height()]);
            }
            if let Some(rect) = ctx.input(|input| input.viewport().outer_rect) {
                self.last_window_pos = Some([rect.min.x, rect.min.y]);
            }
            if self.fullscreen_lyrics {
                match ctx.input(|input| input.viewport().fullscreen) {
                    Some(true) => self.fullscreen_reached = true,
                    Some(false) if self.fullscreen_reached => {
                        self.fullscreen_lyrics = false;
                        self.fullscreen_reached = false;
                    }
                    _ => {}
                }
            }
        }

        if self.believed_playing() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        if !self.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        if self.any_play_pending() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        if self.is_connected() {
            ctx.request_repaint_after(REMOTE_POLL_ACTIVE);
        }
        if ctx.input(|input| input.viewport().close_requested())
            && !self.quit_requested
            && !self.switch_intent
            && self.hides_to_tray()
        {
            // The window genuinely closes; the process stays in the tray and
            // the outer loop recreates a window on demand. No compositor
            // tricks: this works the same on every desktop.
            self.hide_intent = true;
        }
    }

    /// Keeps a scroll gesture on one axis.
    ///
    /// A trackpad reports a little of the other axis during a one-axis
    /// gesture, so a page whose rows scroll sideways drifted diagonally. The
    /// axis is chosen from the first movement of a gesture and held until it
    /// pauses, the way the platforms' own scrolling behaves.
    fn lock_scroll_axis(&mut self, ctx: &egui::Context) {
        let (raw, from_trackpad, ended) = ctx.input(|input| {
            let mut sum = egui::Vec2::ZERO;
            let mut pointish = false;
            let mut ended = false;
            for event in &input.events {
                if let egui::Event::MouseWheel {
                    unit, delta, phase, ..
                } = event
                {
                    sum += *delta;
                    pointish |= *unit == egui::MouseWheelUnit::Point;
                    ended |= matches!(phase, egui::TouchPhase::End | egui::TouchPhase::Cancel);
                }
            }
            (sum, pointish, ended)
        });
        let now = Instant::now();
        if raw != egui::Vec2::ZERO {
            self.scroll_from_trackpad = from_trackpad;
        }
        // Linux compositors hand touchpad deltas through unscaled and they
        // land well short of what other players scroll; wheels arrive as
        // lines and are scaled already. macOS feels right as delivered.
        let trackpad_here = cfg!(target_os = "linux") && self.scroll_from_trackpad;
        if trackpad_here {
            ctx.input_mut(|input| input.smooth_scroll_delta *= TRACKPAD_SCALE);
        }
        // macOS glides after the fingers lift; Linux hands over raw deltas
        // that stop dead. While the fingers move, remember where the gesture
        // has been; the frame it ends, carry its speed of the last tenth of
        // a second on, decaying, the way native scroll views here feel.
        if trackpad_here && raw != egui::Vec2::ZERO {
            self.glide = None;
            self.scroll_accum += raw * TRACKPAD_SCALE;
            self.scroll_history
                .add(ctx.input(|input| input.time), self.scroll_accum);
            self.scroll_last_event = Some(now);
            // Wayland announces the lift; where nothing does, the quiet-gap
            // check below needs a frame to run in.
            ctx.request_repaint_after(Duration::from_millis(60));
        } else if raw != egui::Vec2::ZERO || ctx.input(|input| input.pointer.any_down()) {
            // A wheel takes over, or a press catches the page.
            self.glide = None;
            self.scroll_history.clear();
            self.scroll_last_event = None;
        }
        let quiet = self
            .scroll_last_event
            .is_some_and(|at| now.duration_since(at).as_secs_f32() > 0.15);
        if ended || quiet {
            let mut velocity = self.scroll_history.velocity().unwrap_or(egui::Vec2::ZERO);
            if let Some((axis, _)) = self.scroll_lock {
                match axis {
                    ScrollAxis::Horizontal => velocity.y = 0.0,
                    ScrollAxis::Vertical => velocity.x = 0.0,
                }
            }
            self.glide = (velocity.length() > GLIDE_START).then_some(velocity);
            self.scroll_history.clear();
            self.scroll_accum = egui::Vec2::ZERO;
            self.scroll_last_event = None;
        }
        if let Some(velocity) = self.glide {
            if raw == egui::Vec2::ZERO {
                let dt = ctx.input(|input| input.stable_dt).clamp(0.001, 0.05);
                ctx.input_mut(|input| input.smooth_scroll_delta += velocity * dt);
                let slower = velocity * (-dt / GLIDE_DECAY).exp();
                self.glide = (slower.length() > GLIDE_STOP).then_some(slower);
            }
            ctx.request_repaint();
        }
        let held = self
            .scroll_lock
            .filter(|(_, at)| now.duration_since(*at) < SCROLL_GESTURE_GAP)
            .map(|(axis, _)| axis);
        let moved = raw != egui::Vec2::ZERO;
        let axis = match held {
            Some(axis) => axis,
            None if moved && raw.x.abs() > raw.y.abs() * 1.2 => ScrollAxis::Horizontal,
            None if moved => ScrollAxis::Vertical,
            None => {
                self.scroll_lock = None;
                return;
            }
        };
        if moved {
            self.scroll_lock = Some((axis, now));
        }
        ctx.input_mut(|input| match axis {
            ScrollAxis::Horizontal => input.smooth_scroll_delta.y = 0.0,
            ScrollAxis::Vertical => input.smooth_scroll_delta.x = 0.0,
        });
    }

    /// Persist state when a window closes (to the tray or for good).
    pub fn save_state(&mut self) {
        self.save_settings();
        self.save_session();
        self.save_proxy_password();
    }

    fn save_proxy_password(&mut self) {
        if self.proxy_password != self.saved_proxy_password {
            write_proxy_password(&self.dirs, &self.proxy_password);
            self.saved_proxy_password.clone_from(&self.proxy_password);
        }
    }

    /// Write the restorable session: page, recents, resume point, sorts.
    fn save_session(&mut self) {
        self.session_dirty = false;
        self.last_session_save = Instant::now();
        if let Some(now) = self.now_playing() {
            self.resume_context = self.playing_context_uri();
            self.resume_track = Some(now.uri.clone());
            self.resume_position_ms = now.position_ms;
        }
        if !self.offline {
            SessionState {
                last_page: Some(self.page().encode()),
                recent_contexts: self.recent_contexts.clone(),
                last_context: self.resume_context.clone(),
                last_track: self.resume_track.clone(),
                last_position_ms: self.resume_position_ms,
                shuffle_on: self.shuffle_wanted,
                repeat: self.repeat_wanted.api_name().into(),
                sorts: self
                    .table_sorts
                    .iter()
                    .map(|(page, sort)| (page.encode(), *sort))
                    .collect(),
                window_size: self.last_window_size.or(self.session_window_size),
                window_pos: self.last_window_pos.or(self.session_window_pos),
                queue_open: Some(self.show_queue_panel),
                now_playing_open: Some(self.show_now_playing_panel),
                winamp_pos: self.winamp.last_pos.or(self.winamp.restore_pos),
            }
            .save(&self.dirs.session_file());
        }
    }

    /// Final teardown at real quit.
    pub fn shutdown(&mut self) -> Option<PreparedUpdate> {
        if let Some(mut picker) = self.spotify_export_picker.take() {
            picker.0.close();
        }
        if let Some(mut picker) = self.playlist_cover_picker.take() {
            picker.receiver.close();
            if let Ok(Ok(Some(cover))) = picker.receiver.try_recv() {
                self.backend.art().delete_playlist_cover(cover);
            }
        }
        self.save_state();
        self.discard_unused_thumbnails(&egui::Context::default(), false);
        self.backend.shutdown();
        self.finish_update_download();
        match self.update_install.take() {
            Some(UpdateInstall::Ready(prepared)) => Some(prepared),
            _ => None,
        }
    }
}

fn read_proxy_password(dirs: &AppDirs) -> String {
    std::fs::read_to_string(dirs.proxy_password_file())
        .map(|text| text.trim_end_matches(['\r', '\n']).to_string())
        .unwrap_or_default()
}

fn write_proxy_password(dirs: &AppDirs, password: &str) {
    let path = dirs.proxy_password_file();
    if password.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temporary = path.with_extension("tmp");
    match crate::auth::write_private(&temporary, password.as_bytes()) {
        Ok(()) => {
            if let Err(error) = std::fs::rename(&temporary, &path) {
                log::error!("unable to keep the proxy password: {error}");
            }
        }
        Err(error) => log::error!("unable to keep the proxy password: {error}"),
    }
}

pub fn engine_config(
    dirs: &AppDirs,
    settings: &Settings,
    tap: std::sync::Arc<crate::vis::AudioTap>,
    eq: crate::eq::SharedEq,
) -> EngineConfig {
    EngineConfig {
        tap,
        eq,
        device_name: settings.device_name.trim().to_string(),
        bitrate_kbps: settings.bitrate,
        normalisation: settings.normalisation,
        autoplay: settings.autoplay,
        gapless: settings.gapless,
        backend: settings.platform_backend(),
        audio_device: settings
            .audio_device
            .clone()
            .filter(|device| !device.trim().is_empty()),
        initial_volume: settings.volume,
        credentials_dir: dirs.credentials_dir(),
        volume_dir: dirs.volume_dir(),
        audio_cache_dir: settings.audio_cache.then(|| dirs.audio_cache_dir()),
        audio_cache_limit: Some(settings.audio_cache_mb.max(64) * 1024 * 1024),
        proxy: if settings.proxy_mode == settings::ProxyMode::Http {
            match settings::manual_proxy_address(settings) {
                Ok(address) => Some(address),
                Err(error) => {
                    log::error!(
                        "the proxy settings are unusable ({error}); streaming connects without a proxy"
                    );
                    None
                }
            }
        } else {
            None
        },
    }
}

/// The equalizer as the settings describe it.
pub fn eq_settings(settings: &Settings) -> crate::eq::EqSettings {
    crate::eq::EqSettings {
        on: settings.eq_on,
        preamp_db: settings.eq_preamp_db,
        bands_db: settings.eq_bands_db,
        balance: settings.balance,
        mono: settings.mono,
    }
    .clamped()
}

pub fn volume_to_percent(volume: u16) -> u8 {
    ((u32::from(volume) * 100 + u32::from(u16::MAX) / 2) / u32::from(u16::MAX)) as u8
}

pub fn percent_to_volume(percent: u8) -> u16 {
    ((u32::from(percent.min(100)) * u32::from(u16::MAX)) / 100) as u16
}

const FREE_ALTERNATE_TOAST: &str =
    "Spotify Free uses bundled alternate local audio; not Spotify audio/Connect.";
const UNCONFIRMED_ALTERNATE_TOAST: &str =
    "Spotify playback is not confirmed Premium; using bundled alternate audio";

fn normalized_product(product: Option<&str>) -> Option<&str> {
    product.map(str::trim).filter(|value| !value.is_empty())
}

/// Only an explicit Premium product may use Spotify Connect / librespot.
pub fn is_confirmed_premium_product(product: Option<&str>) -> bool {
    normalized_product(product).is_some_and(|value| value.eq_ignore_ascii_case("premium"))
}

/// Free, open, empty, missing, and unknown products use Alternate.
pub fn requires_alternate_product(product: Option<&str>) -> bool {
    !is_confirmed_premium_product(product)
}

/// Spotify `product` values that are known Free-tier labels.
pub fn is_free_spotify_product(product: Option<&str>) -> bool {
    normalized_product(product).is_some_and(|value| {
        value.eq_ignore_ascii_case("free") || value.eq_ignore_ascii_case("open")
    })
}

/// Persist Alternate when the account is not confirmed Premium and settings still say Connect.
pub fn should_force_alternate(product: Option<&str>, current: PlaybackBackend) -> bool {
    requires_alternate_product(product) && current != PlaybackBackend::Alternate
}

/// What to do the first time `/me` arrives. Local engines stay down until this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfilePlaybackPlan {
    pub mode: PlaybackBackend,
    pub start_engine: bool,
    pub persist_alternate: bool,
    pub toast_free: bool,
    pub toast_unconfirmed: bool,
}

/// Map account product + stored mode to one engine start. Repeated loads are no-ops.
pub fn profile_playback_plan(
    product: Option<&str>,
    stored: PlaybackBackend,
    already_applied: bool,
) -> ProfilePlaybackPlan {
    let mode = if is_confirmed_premium_product(product) {
        stored
    } else {
        PlaybackBackend::Alternate
    };
    if already_applied {
        return ProfilePlaybackPlan {
            mode,
            start_engine: false,
            persist_alternate: false,
            toast_free: false,
            toast_unconfirmed: false,
        };
    }
    let persist_alternate = should_force_alternate(product, stored);
    ProfilePlaybackPlan {
        mode,
        start_engine: true,
        persist_alternate,
        toast_free: persist_alternate && is_free_spotify_product(product),
        toast_unconfirmed: persist_alternate && !is_free_spotify_product(product),
    }
}

/// Volume and other transport controls stay on this computer.
pub fn uses_local_transport(
    playback_backend: PlaybackBackend,
    product: Option<&str>,
    local_playback: &LocalPlayback,
    profile_loaded: bool,
) -> bool {
    playback_backend == PlaybackBackend::Alternate
        || matches!(local_playback, LocalPlayback::AlternateReady { .. })
        || (profile_loaded && requires_alternate_product(product))
}

fn queue_from_local(
    local: &LocalState,
    cache: &HashMap<String, Track>,
) -> crate::api::models::Queue {
    let currently_playing = local
        .track
        .as_ref()
        .map(|track| playable_from_local(track, cache));
    let queue = local
        .queue
        .iter()
        .map(|track| playable_from_local(track, cache))
        .collect();
    crate::api::models::Queue {
        currently_playing,
        queue,
    }
}

fn playable_from_local(
    track: &LocalTrack,
    cache: &HashMap<String, Track>,
) -> crate::api::models::PlayableItem {
    let spotify_id = track.uri.strip_prefix("spotify:track:");
    if let Some(cached) = spotify_id
        .and_then(|id| cache.get(id))
        .filter(|cached| cached.uri == track.uri)
    {
        return crate::api::models::PlayableItem::Track(cached.clone());
    }
    crate::api::models::PlayableItem::Track(Track {
        id: spotify_id.map(str::to_string),
        name: track.title.clone(),
        uri: track.uri.clone(),
        duration_ms: track.duration_ms,
        artists: track
            .artists
            .iter()
            .map(|name| crate::api::models::ArtistRef {
                id: None,
                name: name.clone(),
                uri: None,
            })
            .collect(),
        album: Some(crate::api::models::Album {
            name: track.album.clone(),
            images: track
                .art_url
                .as_ref()
                .map(|url| {
                    vec![crate::api::models::Image {
                        url: url.clone(),
                        width: None,
                        height: None,
                    }]
                })
                .unwrap_or_default(),
            ..crate::api::models::Album::default()
        }),
        ..Track::default()
    })
}

fn page_related_needs_load(pages: &HashMap<String, ArtistPage>, id: &str) -> bool {
    pages.get(id).is_some_and(|page| page.related.needs_load())
}

fn remote_action_label(action: RemoteAction) -> &'static str {
    match action {
        RemoteAction::Play => "Couldn't start playback",
        RemoteAction::Pause => "Couldn't pause",
        RemoteAction::Next => "Couldn't skip",
        RemoteAction::Previous => "Couldn't go back",
        RemoteAction::Seek => "Couldn't seek",
        RemoteAction::Volume => "Couldn't change the volume",
        RemoteAction::Shuffle => "Couldn't change shuffle",
        RemoteAction::Repeat => "Couldn't change repeat",
    }
}

fn friendly_page_error(error: &crate::api::ApiError) -> String {
    match error.status() {
        Some(403) | Some(404) => {
            "Spotify doesn't make this playlist's songs available to third-party apps.".to_string()
        }
        _ => error.to_string(),
    }
}

/// Spotify balks at gigantic track lists, so a play that starts deep in
/// one keeps the five hundred songs from its start onward.
fn unique_unknown_user_ids(
    known: &HashMap<String, Option<String>>,
    ids: Vec<String>,
) -> Vec<String> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut unknown = Vec::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        if known.contains_key(&id) {
            continue;
        }
        unknown.push(id);
    }
    unknown
}

fn local_with_album(track: &Track, album: Option<&Album>) -> LocalTrack {
    let mut local = local_from_track(track);
    if let Some(album) = album {
        if local.album.is_empty() {
            local.album = album.name.clone();
        }
        if local.art_url.is_none() {
            local.art_url = pick_image(&album.images, 640).map(str::to_string);
        }
        if local.art_small_url.is_none() {
            local.art_small_url = pick_image(&album.images, 64).map(str::to_string);
        }
    }
    local
}

fn window_listed_uris(spec: &mut LoadSpec) {
    let total = spec.uris.len();
    if total <= MAX_QUEUE_TRACKS {
        return;
    }
    let start = match &spec.offset_uri {
        Some(uri) => spec.uris.iter().position(|listed| listed == uri),
        None => spec.offset_index.map(|index| index as usize),
    }
    .unwrap_or(0)
    .min(total - 1);
    spec.truncated = true;
    if start >= MAX_QUEUE_TRACKS {
        spec.uris.drain(..start);
        spec.uris.truncate(MAX_QUEUE_TRACKS);
        if spec.offset_uri.is_none() {
            spec.offset_index = Some(0);
        }
    }
}

fn cap_uris(uris: &[String], index: u32) -> (Vec<String>, u32) {
    const MAX: usize = 500;
    if uris.len() <= MAX {
        return (uris.to_vec(), index);
    }
    let start = (index as usize).min(uris.len() - 1);
    let end = (start + MAX).min(uris.len());
    (uris[start..end].to_vec(), 0)
}

/// Seconds since the Unix epoch, for the listening history.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ApiError;
    use crate::paths::AppDirs;

    fn search_page<T>(items: Vec<T>) -> crate::api::models::Page<T> {
        let total = items.len() as u32;
        crate::api::models::Page {
            items,
            total,
            limit: total,
            offset: 0,
            next: None,
        }
    }

    fn catalogue_half(serial: u64, found: bool) -> ApiResponse {
        let tracks = found.then(|| {
            search_page(vec![Track {
                id: Some("t1".into()),
                name: "Weird Fishes".into(),
                uri: "spotify:track:t1".into(),
                ..Track::default()
            }])
        });
        ApiResponse::SearchCatalogue {
            query: "radiohead".into(),
            serial,
            result: Ok(crate::api::models::SearchResults {
                tracks,
                ..Default::default()
            }),
        }
    }

    fn playlist_half(serial: u64, found: bool) -> ApiResponse {
        let playlists = found.then(|| {
            search_page(vec![Playlist {
                id: "p1".into(),
                name: "This Is Radiohead".into(),
                uri: "spotify:playlist:p1".into(),
                ..Playlist::default()
            }])
        });
        ApiResponse::SearchPlaylists {
            query: "radiohead".into(),
            serial,
            result: Ok(crate::api::models::SearchResults {
                playlists,
                ..Default::default()
            }),
        }
    }

    /// Each half of a search shows the moment it lands, whichever comes
    /// first, and the page waits for the other instead of calling the
    /// search empty.
    #[test]
    fn each_half_of_a_search_shows_as_it_arrives() {
        for playlists_first in [false, true] {
            let mut app = test_app();
            app.run_search("radiohead".into());
            let serial = app.search.serial;
            assert!(app.search.pending());
            assert!(matches!(app.search.results, Loadable::Loading));
            let (first, second) = if playlists_first {
                (playlist_half(serial, true), catalogue_half(serial, true))
            } else {
                (catalogue_half(serial, true), playlist_half(serial, true))
            };
            app.handle_api(first);
            let results = app.search.results.get().expect("the first half shows");
            assert_eq!(results.playlists.is_some(), playlists_first);
            assert_eq!(results.tracks.is_some(), !playlists_first);
            assert!(app.search.pending(), "the other half is still on its way");
            app.handle_api(second);
            let results = app.search.results.get().expect("both halves show");
            assert!(results.tracks.is_some() && results.playlists.is_some());
            assert!(!app.search.pending());
            app.backend.shutdown();
        }
    }

    /// A newer search's first half replaces the older search's page, and a
    /// late half of the older search is thrown away.
    #[test]
    fn a_newer_search_replaces_the_page_and_stale_halves_are_dropped() {
        let mut app = test_app();
        app.run_search("radiohead".into());
        let old = app.search.serial;
        app.handle_api(catalogue_half(old, true));
        app.handle_api(playlist_half(old, true));
        assert!(!app.search.pending());
        app.search.query = "radiohead live".into();
        app.run_search("radiohead live".into());
        let new = app.search.serial;
        assert_ne!(old, new);
        // The old answers stay on the page while the new ones travel.
        assert!(
            app.search
                .results
                .get()
                .is_some_and(|r| r.playlists.is_some())
        );
        let mut half = catalogue_half(new, true);
        if let ApiResponse::SearchCatalogue { query, .. } = &mut half {
            *query = "radiohead live".into();
        }
        app.handle_api(half);
        let results = app.search.results.get().unwrap();
        assert!(results.tracks.is_some());
        assert!(
            results.playlists.is_none(),
            "the old search's playlists must not sit beside the new songs"
        );
        app.handle_api(playlist_half(old, true));
        assert!(app.search.results.get().unwrap().playlists.is_none());
        assert!(app.search.playlists_pending);
        app.backend.shutdown();
    }

    /// A half that fails leaves the other half's answers up; only a search
    /// where nothing at all arrived turns the page red, and two empty
    /// halves make it empty.
    #[test]
    fn a_failed_half_keeps_the_other_s_answers() {
        let mut app = test_app();
        app.run_search("radiohead".into());
        let serial = app.search.serial;
        app.handle_api(catalogue_half(serial, true));
        app.handle_api(ApiResponse::SearchPlaylists {
            query: "radiohead".into(),
            serial,
            result: Err(ApiError::RateLimited),
        });
        assert!(app.search.results.get().is_some_and(|r| r.tracks.is_some()));
        assert!(!app.search.pending());

        let mut app = test_app();
        app.run_search("radiohead".into());
        let serial = app.search.serial;
        app.handle_api(ApiResponse::SearchCatalogue {
            query: "radiohead".into(),
            serial,
            result: Err(ApiError::RateLimited),
        });
        assert!(
            matches!(app.search.results, Loadable::Loading),
            "one failed half waits for the other"
        );
        app.handle_api(ApiResponse::SearchPlaylists {
            query: "radiohead".into(),
            serial,
            result: Err(ApiError::RateLimited),
        });
        assert!(matches!(app.search.results, Loadable::Failed(_)));

        let mut app = test_app();
        app.run_search("radiohead".into());
        let serial = app.search.serial;
        app.handle_api(catalogue_half(serial, false));
        app.handle_api(playlist_half(serial, false));
        assert!(app.search.results.get().is_some_and(|r| r.is_empty()));
        assert!(!app.search.pending());
        app.backend.shutdown();
    }

    #[test]
    fn the_proxy_password_lives_alone_and_atomically() {
        let root = std::env::temp_dir().join(format!(
            "oxidify-proxy-password-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        assert_eq!(read_proxy_password(&dirs), "");
        write_proxy_password(&dirs, "s3cret");
        assert_eq!(read_proxy_password(&dirs), "s3cret");
        write_proxy_password(&dirs, "");
        assert_eq!(read_proxy_password(&dirs), "");
        assert!(!dirs.proxy_password_file().exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_saved_proxy_password_survives_trailing_line_endings() {
        let root = std::env::temp_dir().join(format!(
            "oxidify-proxy-password-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        write_proxy_password(&dirs, "s3cret");
        std::fs::write(
            dirs.proxy_password_file(),
            b"s3cret
",
        )
        .expect("wrote");
        assert_eq!(read_proxy_password(&dirs), "s3cret");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn test_app() -> App {
        let root = std::env::temp_dir().join(format!(
            "oxidify-free-route-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.backend.set_offline(true);
        app.auth = AuthStatus::Connected {
            username: "test".into(),
        };
        app
    }

    #[test]
    fn top_songs_cache_requires_account_generation_and_pending_live_result() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.home.top_songs_generation = 7;
        app.home.top_songs_loading = true;
        app.adopt_top_songs_cache("other", 7, vec![Track::default()]);
        assert!(app.home.top_songs.get().is_none());
        app.adopt_top_songs_cache("user", 6, vec![Track::default()]);
        assert!(app.home.top_songs.get().is_none());
        app.adopt_top_songs_cache("user", 7, vec![Track::default()]);
        assert_eq!(app.home.top_songs.get().unwrap().len(), 1);
        assert!(app.home.top_songs_loading);
        assert!(!app.home.top_songs_complete);
        app.adopt_top_songs_cache("user", 7, Vec::new());
        assert_eq!(app.home.top_songs.get().unwrap().len(), 1);
        app.handle_api(ApiResponse::TopTracks {
            offset: 0,
            full: true,
            generation: 7,
            result: Err(premium_required()),
        });
        assert_eq!(app.home.top_songs.get().unwrap().len(), 1);
        assert!(!app.home.top_songs_loading);
        assert!(!app.home.top_songs_complete);
    }

    #[test]
    fn refresh_top_songs_supersedes_loading_and_rejects_old_results() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.load_top_songs(false);
        let old = app.home.top_songs_generation;
        app.load_top_songs(false);
        assert_eq!(app.home.top_songs_generation, old);
        app.reload(Page::TopSongs);
        assert_eq!(app.home.top_songs_generation, old + 1);
        app.adopt_top_songs_cache("user", old, vec![Track::default()]);
        app.handle_api(ApiResponse::TopTracks {
            offset: 0,
            full: true,
            generation: old,
            result: Ok(crate::api::models::Page::default()),
        });
        assert!(app.home.top_songs.get().is_none());
        assert!(app.home.top_songs_loading);
        app.handle_api(ApiResponse::TopTracks {
            offset: 0,
            full: true,
            generation: old + 1,
            result: Ok(crate::api::models::Page::default()),
        });
        assert!(app.home.top_songs_complete);
    }

    #[test]
    fn search_refresh_repeats_current_query_and_advances_serial() {
        let mut app = test_app();
        app.search.query = "Bonobo".into();
        app.run_search("Bonobo".into());
        let serial = app.search.serial;
        app.reload(Page::Search);
        assert_eq!(app.search.serial, serial + 1);
        assert_eq!(app.search.committed, "Bonobo");
        assert!(app.search.typed_at.is_none());
    }

    #[test]
    fn playlist_refresh_rejects_in_flight_disk_cache() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        let id = "playlist".to_string();
        app.ensure_loaded(Page::Playlist(id.clone()));
        let old = app.playlist_pages[&id].generation;
        app.reload(Page::Playlist(id.clone()));
        assert_ne!(app.playlist_pages[&id].generation, old);
        app.adopt_playlist_cache("user", &id, old, "snapshot".into(), Vec::new());
        let page = &app.playlist_pages[&id];
        assert!(page.pending_cache.is_none());
        assert!(!page.cache_complete);
        assert!(page.items.loading);
    }

    fn playlist_item(index: u32) -> crate::api::models::PlaylistItem {
        crate::api::models::PlaylistItem {
            item: Some(PlayableItem::Track(Track {
                id: Some(format!("t{index}")),
                uri: format!("spotify:track:t{index}"),
                name: format!("Song {index}"),
                ..Track::default()
            })),
            ..Default::default()
        }
    }

    fn items_page(
        offset: u32,
        total: u32,
    ) -> crate::api::models::Page<crate::api::models::PlaylistItem> {
        let end = (offset + 50).min(total);
        crate::api::models::Page {
            items: (offset..end).map(playlist_item).collect(),
            total,
            limit: 50,
            offset,
            next: (end < total).then(|| "next".to_string()),
        }
    }

    fn playlist_with_snapshot(id: &str, snapshot: &str) -> Playlist {
        Playlist {
            id: id.into(),
            uri: format!("spotify:playlist:{id}"),
            name: "Focus".into(),
            snapshot_id: Some(snapshot.into()),
            ..Playlist::default()
        }
    }

    /// The rows written to disk go up the moment they are read, before
    /// Spotify answers; when its snapshot is the one they were written
    /// under they stay, and a live page that arrived meanwhile is dropped.
    #[test]
    fn a_playlist_opens_from_disk_and_keeps_its_rows_when_the_snapshot_holds() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        let id = "p".to_string();
        app.ensure_loaded(Page::Playlist(id.clone()));
        let generation = app.playlist_pages[&id].generation;
        let cached: Vec<_> = (0..120).map(playlist_item).collect();
        app.adopt_playlist_cache("user", &id, generation, "snap".into(), cached);
        let page = &app.playlist_pages[&id];
        assert_eq!(
            page.items.items.len(),
            120,
            "the rows from disk show at once"
        );
        assert!(page.cache_provisional);
        assert!(!page.cache_complete);
        app.handle_api(ApiResponse::PlaylistItems {
            id: id.clone(),
            offset: 0,
            generation,
            result: Ok(items_page(0, 120)),
        });
        assert_eq!(
            app.playlist_pages[&id].items.items.len(),
            120,
            "the live page waits"
        );
        app.handle_api(ApiResponse::Playlist {
            id: id.clone(),
            generation,
            result: Ok(playlist_with_snapshot(&id, "snap")),
        });
        let page = &app.playlist_pages[&id];
        assert!(page.cache_complete);
        assert!(!page.cache_provisional);
        assert!(page.held_live.is_empty());
        assert_eq!(page.items.items.len(), 120);
        assert!(page.items.is_complete());
    }

    #[test]
    fn a_playlist_discards_disk_rows_when_the_snapshot_differs() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        let id = "p".to_string();
        app.ensure_loaded(Page::Playlist(id.clone()));
        let generation = app.playlist_pages[&id].generation;
        let cached: Vec<_> = (0..120).map(playlist_item).collect();
        app.adopt_playlist_cache("user", &id, generation, "snap".into(), cached);
        let mut playlist = playlist_with_snapshot(&id, "other");
        playlist.items_count = Some(crate::api::models::TrackCount { total: 120 });
        app.handle_api(ApiResponse::Playlist {
            id: id.clone(),
            generation,
            result: Ok(playlist),
        });
        let page = &app.playlist_pages[&id];
        assert!(!page.cache_complete);
        assert!(page.items.items.is_empty());
        assert!(page.held_live.is_empty());
    }

    #[test]
    fn a_pending_playlist_cache_is_rejected_when_the_snapshot_differs() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        let id = "p".to_string();
        app.ensure_loaded(Page::Playlist(id.clone()));
        let generation = app.playlist_pages[&id].generation;
        let mut playlist = playlist_with_snapshot(&id, "other");
        playlist.items_count = Some(crate::api::models::TrackCount { total: 120 });
        app.handle_api(ApiResponse::Playlist {
            id: id.clone(),
            generation,
            result: Ok(playlist),
        });
        let cached: Vec<_> = (0..120).map(playlist_item).collect();
        app.adopt_playlist_cache("user", &id, generation, "snap".into(), cached);
        let page = &app.playlist_pages[&id];
        assert!(!page.cache_complete);
        assert!(page.items.items.is_empty());
    }

    /// When the snapshot has moved on, the rows from disk give way to the
    /// live pages, starting with the one that landed meanwhile, and the
    /// rest are asked for together.
    #[test]
    fn a_playlist_from_disk_gives_way_when_its_snapshot_moved_on() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        let id = "p".to_string();
        app.ensure_loaded(Page::Playlist(id.clone()));
        let generation = app.playlist_pages[&id].generation;
        let cached: Vec<_> = (500..503).map(playlist_item).collect();
        app.adopt_playlist_cache("user", &id, generation, "old".into(), cached);
        app.handle_api(ApiResponse::PlaylistItems {
            id: id.clone(),
            offset: 0,
            generation,
            result: Ok(items_page(0, 230)),
        });
        app.handle_api(ApiResponse::Playlist {
            id: id.clone(),
            generation,
            result: Ok(playlist_with_snapshot(&id, "new")),
        });
        let page = &app.playlist_pages[&id];
        assert!(!page.cache_provisional);
        assert!(!page.cache_complete);
        assert_eq!(
            page.items.items.len(),
            50,
            "the live page replaced the stale rows"
        );
        assert_eq!(
            page.items.items[0].playable().unwrap().uri(),
            "spotify:track:t0"
        );
        assert_eq!(
            page.items.pending.iter().copied().collect::<Vec<_>>(),
            vec![50, 100, 150, 200],
            "the rest of the list is on its way together"
        );
    }

    /// A long playlist's pages are asked for several at a time, land in
    /// any order, and show in order.
    #[test]
    fn a_long_playlist_s_pages_are_asked_for_together() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        let id = "p".to_string();
        app.ensure_loaded(Page::Playlist(id.clone()));
        let generation = app.playlist_pages[&id].generation;
        assert_eq!(app.playlist_pages[&id].items.pending.len(), 1);
        app.handle_api(ApiResponse::PlaylistItems {
            id: id.clone(),
            offset: 0,
            generation,
            result: Ok(items_page(0, 230)),
        });
        assert_eq!(app.playlist_pages[&id].items.pending.len(), PAGE_WINDOW);
        for offset in [100, 50] {
            app.handle_api(ApiResponse::PlaylistItems {
                id: id.clone(),
                offset,
                generation,
                result: Ok(items_page(offset, 230)),
            });
        }
        let page = &app.playlist_pages[&id];
        assert_eq!(page.items.items.len(), 150);
        assert_eq!(
            page.items.items[149].playable().unwrap().uri(),
            "spotify:track:t149"
        );
        assert_eq!(
            page.items.pending.len(),
            2,
            "the last two pages are still coming"
        );
    }

    /// Liked Songs from disk stay up when the live first page and count
    /// match, which is the common case; otherwise the live list takes over.
    #[test]
    fn liked_songs_from_disk_stay_when_the_first_live_page_matches() {
        let saved = |index: u32| crate::api::models::SavedTrack {
            added_at: None,
            track: Track {
                id: Some(format!("t{index}")),
                uri: format!("spotify:track:t{index}"),
                ..Track::default()
            },
        };
        let live_page = |offset: u32, total: u32, first: u32| crate::api::models::Page {
            items: (first + offset..first + (offset + 50).min(total))
                .map(saved)
                .collect(),
            total,
            limit: 50,
            offset,
            next: (offset + 50 < total).then(|| "next".to_string()),
        };
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.ensure_loaded(Page::LikedSongs);
        app.adopt_liked_cache("user", (0..120).map(saved).collect());
        assert_eq!(app.library.liked.items.len(), 120);
        assert!(app.library.liked_cached);
        app.handle_api(ApiResponse::SavedTracks {
            offset: 0,
            revision: 0,
            result: Ok(live_page(0, 120, 0)),
        });
        assert_eq!(
            app.library.liked.items.len(),
            120,
            "the disk's list still holds"
        );
        assert!(!app.library.liked_cached);
        assert!(app.library.liked.is_complete());

        // A newly liked song sits at the front: the list is fetched again.
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.ensure_loaded(Page::LikedSongs);
        app.adopt_liked_cache("user", (1..121).map(saved).collect());
        app.handle_api(ApiResponse::SavedTracks {
            offset: 0,
            revision: 0,
            result: Ok(live_page(0, 121, 0)),
        });
        assert_eq!(app.library.liked.items.len(), 50);
        assert_eq!(app.library.liked.items[0].track.uri, "spotify:track:t0");
        assert_eq!(
            app.library.liked.pending.len(),
            2,
            "the other pages are on their way"
        );
    }

    /// The playlist list from disk stays until the live one is whole, and
    /// a live list with no disk behind it shows page by page.
    #[test]
    fn the_playlist_list_from_disk_stays_until_the_live_one_is_whole() {
        let list_page = |offset: u32, total: u32| crate::api::models::Page {
            items: (offset..(offset + 50).min(total))
                .map(|index| playlist_with_snapshot(&format!("p{index}"), "s"))
                .collect(),
            total,
            limit: 50,
            offset,
            next: (offset + 50 < total).then(|| "next".to_string()),
        };
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.load_playlists();
        app.adopt_library_cache("user", vec![playlist_with_snapshot("old", "s")]);
        assert_eq!(app.library.playlists.get().map(Vec::len), Some(1));
        app.handle_api(ApiResponse::MyPlaylists {
            offset: 0,
            generation: app.library.playlists_generation,
            revision: 0,
            result: Ok(list_page(0, 80)),
        });
        assert_eq!(
            app.library.playlists.get().map(Vec::len),
            Some(1),
            "half a live list does not replace the whole one from disk"
        );
        app.handle_api(ApiResponse::MyPlaylists {
            offset: 50,
            generation: app.library.playlists_generation,
            revision: 0,
            result: Ok(list_page(50, 80)),
        });
        assert_eq!(app.library.playlists.get().map(Vec::len), Some(80));
        assert!(!app.library.playlists_cached);
    }

    #[test]
    fn late_top_songs_cache_cannot_replace_live_tracks() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.home.top_songs_generation = 7;
        app.home.top_songs_loading = true;
        app.handle_api(ApiResponse::TopTracks {
            offset: 0,
            full: true,
            generation: 7,
            result: Ok(crate::api::models::Page::default()),
        });
        app.adopt_top_songs_cache("user", 7, vec![Track::default()]);
        assert!(app.home.top_songs.get().unwrap().is_empty());
        assert!(!app.home.top_songs_loading);
        assert!(app.home.top_songs_complete);
    }

    #[test]
    fn signing_out_keeps_the_client_id_for_next_sign_in() {
        let mut app = test_app();
        let client_id = "0123456789abcdef0123456789abcdef";
        app.settings.web_client_id = Some(client_id.to_owned());
        app.apply(Action::SignOut, &egui::Context::default());
        assert!(matches!(app.auth, AuthStatus::SignedOut));
        assert_eq!(app.settings.web_client_id.as_deref(), Some(client_id));
        app.backend.shutdown();
    }

    fn album_track(uri: &str, playable: Option<bool>) -> Track {
        Track {
            uri: uri.into(),
            is_playable: playable,
            ..Track::default()
        }
    }

    #[test]
    fn album_queue_resolves_pages_then_delivers_the_whole_album() {
        let mut app = test_app();
        app.user = Some(user_with_product("free"));
        assert!(app.alternate_local());
        app.queue_album("album1".into(), "Album".into());
        assert!(app.pending_album.is_some());
        app.handle_api(ApiResponse::QueueAlbumTracks {
            id: "album1".into(),
            offset: 0,
            result: Ok(crate::api::models::Page {
                items: vec![
                    album_track("spotify:track:1", None),
                    album_track("spotify:track:2", None),
                ],
                total: 3,
                next: Some("next".into()),
                ..crate::api::models::Page::default()
            }),
        });
        let pending = app.pending_album.as_ref().expect("still fetching page two");
        assert_eq!(pending.tracks.len(), 2);
        app.handle_api(ApiResponse::QueueAlbumTracks {
            id: "album1".into(),
            offset: 2,
            result: Ok(crate::api::models::Page {
                items: vec![album_track("spotify:track:3", None)],
                total: 3,
                next: None,
                ..crate::api::models::Page::default()
            }),
        });
        assert!(app.pending_album.is_none());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.contains("Album"))
        );
    }

    #[test]
    fn album_queue_drops_unavailable_and_local_rows() {
        let mut app = test_app();
        app.user = Some(user_with_product("free"));
        app.deliver_album_queue(PendingAlbumQueue {
            id: "album1".into(),
            label: "Album".into(),
            tracks: vec![
                album_track("spotify:track:1", None),
                album_track("spotify:track:2", Some(false)),
                album_track("", None),
                album_track("spotify:track:3", Some(true)),
            ],
            device_id: None,
        });
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.starts_with("Added 2 songs"))
        );
    }

    #[test]
    fn album_queue_ignores_answers_that_do_not_match_the_request() {
        let mut app = test_app();
        app.user = Some(user_with_product("free"));
        app.queue_album("album1".into(), "Album".into());
        app.handle_api(ApiResponse::QueueAlbumTracks {
            id: "other".into(),
            offset: 0,
            result: Ok(crate::api::models::Page {
                items: vec![album_track("spotify:track:x", None)],
                total: 1,
                next: None,
                ..crate::api::models::Page::default()
            }),
        });
        let pending = app
            .pending_album
            .as_ref()
            .expect("the request keeps waiting");
        assert!(pending.tracks.is_empty());
    }

    #[test]
    fn album_queue_reports_a_failed_fetch_without_partial_rows() {
        let mut app = test_app();
        app.user = Some(user_with_product("free"));
        app.queue_album("album1".into(), "Album".into());
        app.handle_api(ApiResponse::QueueAlbumTracks {
            id: "album1".into(),
            offset: 0,
            result: Err(ApiError::RateLimited),
        });
        assert!(app.pending_album.is_none());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.contains("Couldn't queue Album"))
        );
    }

    #[test]
    fn a_fully_loaded_album_queues_without_fetching() {
        let mut app = test_app();
        app.user = Some(user_with_product("free"));
        let page = app.album_pages.entry("album1".into()).or_default();
        page.tracks.absorb(
            0,
            crate::api::models::Page {
                items: vec![album_track("spotify:track:1", None)],
                total: 1,
                ..crate::api::models::Page::default()
            },
        );
        assert!(page.tracks.is_complete());
        app.queue_album("album1".into(), "Album".into());
        assert!(app.pending_album.is_none());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.starts_with("Added 1 song"))
        );
    }

    fn user_with_product(product: &str) -> User {
        User {
            id: "user".into(),
            display_name: Some("Test".into()),
            product: Some(product.into()),
            ..User::default()
        }
    }

    fn premium_required() -> ApiError {
        ApiError::Status {
            status: 403,
            message: "Player command failed: Premium required".into(),
        }
    }

    #[test]
    fn update_checks_report_manual_results_and_keep_daily_checks_quiet() {
        let mut app = test_app();
        app.finish_update_check(false, Ok(None));
        assert!(app.toasts.is_empty());
        app.finish_update_check(false, Err("offline".into()));
        assert!(app.toasts.is_empty());

        let release = crate::updates::Release {
            version: "1.2.3".into(),
            url: "https://github.com/Master0fFate/oxidify/releases/tag/v1.2.3".into(),
            asset: None,
        };
        app.update_checking = true;
        app.finish_update_check(false, Ok(Some(release.clone())));
        assert!(!app.update_checking);
        assert_eq!(app.update, Some(release.clone()));
        assert_eq!(app.update_status(), Some(UpdateStatus::Manual));
        assert_eq!(app.toasts.len(), 1);
        app.finish_update_check(false, Ok(Some(release.clone())));
        assert_eq!(app.toasts.len(), 1);
        app.finish_update_check(true, Err("GitHub is unavailable".into()));
        assert_eq!(app.update, Some(release));
        assert_eq!(
            app.toasts.last().unwrap().message,
            "Couldn't check for updates: GitHub is unavailable"
        );
        app.finish_update_check(true, Ok(None));
        assert!(app.update.is_none());
        assert_eq!(app.toasts.last().unwrap().message, "Oxidify is up to date");

        app.check_for_updates(true);
        assert!(app.update_checking);
        let started = app.last_update_check;
        app.check_for_updates(true);
        assert_eq!(app.last_update_check, started);
        app.update_checking = false;
        app.offline = true;
        app.check_for_updates(true);
        assert!(!app.update_checking);
        let root = app.dirs.state.parent().unwrap().to_path_buf();
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_update_download_keeps_its_release_and_can_be_retried_after_failure() {
        let mut app = test_app();
        let release = Release {
            version: "1.2.3".into(),
            url: "https://github.com/Master0fFate/oxidify/releases/tag/v1.2.3".into(),
            asset: Some(crate::updates::Asset::demo()),
        };
        app.finish_update_check(true, Ok(Some(release.clone())));
        assert_eq!(app.update_status(), Some(UpdateStatus::Available));

        let (finished, download) = oneshot::channel();
        app.update_install = Some(UpdateInstall::Downloading(download));
        assert_eq!(app.update_status(), Some(UpdateStatus::Downloading));
        assert!(!app.can_check_for_updates());
        app.finish_update_check(false, Ok(None));
        app.finish_update_download();
        assert_eq!(app.update.as_ref(), Some(&release));
        assert_eq!(app.update_status(), Some(UpdateStatus::Downloading));

        assert!(
            finished
                .send(Err("package checksum did not match".into()))
                .is_ok()
        );
        app.finish_update_download();
        assert_eq!(app.update_status(), Some(UpdateStatus::Available));
        assert!(app.can_check_for_updates());
        assert_eq!(
            app.toasts.last().unwrap().message,
            "Couldn't download the update: package checksum did not match"
        );

        let root = app.dirs.state.parent().unwrap().to_path_buf();
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clicking_a_manual_update_opens_its_official_page() {
        let mut app = test_app();
        let url = "https://github.com/Master0fFate/oxidify/releases/tag/v1.2.3";
        app.finish_update_check(
            false,
            Ok(Some(Release {
                version: "1.2.3".into(),
                url: url.into(),
                asset: None,
            })),
        );
        let mut output = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            app.apply(Action::DownloadUpdate, ui.ctx());
        });
        output.textures_delta.clear();
        assert!(output.platform_output.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::OpenUrl(open) if open.url == url)
        }));
        assert!(app.update_install.is_none());

        let root = app.dirs.state.parent().unwrap().to_path_buf();
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn top_song_pages_invalidate_views_without_changing_request_generation() {
        let mut app = test_app();
        app.home.top_songs_generation = 7;
        let mut revision = app.home.top_songs_revision;
        for offset in 0..2 {
            app.handle_api(ApiResponse::TopTracks {
                offset,
                full: true,
                generation: 7,
                result: Ok(crate::api::models::Page {
                    items: vec![Track {
                        id: Some(format!("track{offset}")),
                        uri: format!("spotify:track:track{offset}"),
                        ..Default::default()
                    }],
                    total: 2,
                    limit: 1,
                    offset,
                    next: (offset == 0).then(|| "next".into()),
                }),
            });
            assert_ne!(revision, app.home.top_songs_revision);
            revision = app.home.top_songs_revision;
            assert_eq!(app.home.top_songs_generation, 7);
            assert_eq!(app.home.top_songs.get().unwrap().len(), offset as usize + 1);
        }
        let names_revision = app.user_names_revision;
        app.reset_data();
        assert_ne!(names_revision, app.user_names_revision);
        let root = app.dirs.state.parent().unwrap().to_path_buf();
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn volume_conversions_round_trip() {
        assert_eq!(volume_to_percent(u16::MAX), 100);
        assert_eq!(volume_to_percent(0), 0);
        assert_eq!(volume_to_percent(percent_to_volume(70)), 70);
        assert_eq!(percent_to_volume(200), u16::MAX);
    }

    #[test]
    fn free_product_detection_is_case_insensitive() {
        for product in ["free", "FREE", "Free", " free ", "open", "OPEN", "Open"] {
            assert!(is_free_spotify_product(Some(product)), "{product}");
            assert!(requires_alternate_product(Some(product)), "{product}");
            assert!(!is_confirmed_premium_product(Some(product)), "{product}");
        }
        assert!(!is_free_spotify_product(Some("premium")));
        assert!(!is_free_spotify_product(Some("PREMIUM")));
        assert!(!is_free_spotify_product(Some("Premium")));
        assert!(!is_free_spotify_product(None));
        assert!(!is_free_spotify_product(Some("")));
        assert!(is_confirmed_premium_product(Some("premium")));
        assert!(is_confirmed_premium_product(Some("PREMIUM")));
        assert!(is_confirmed_premium_product(Some(" Premium ")));
        for product in [None, Some(""), Some("  "), Some("unknown"), Some("student")] {
            assert!(requires_alternate_product(product), "{product:?}");
            assert!(!is_confirmed_premium_product(product), "{product:?}");
        }
    }

    #[test]
    fn free_profile_forces_alternate_premium_does_not() {
        assert!(should_force_alternate(
            Some("free"),
            PlaybackBackend::Spotify
        ));
        assert!(should_force_alternate(
            Some("FREE"),
            PlaybackBackend::Spotify
        ));
        assert!(should_force_alternate(
            Some("open"),
            PlaybackBackend::Spotify
        ));
        assert!(should_force_alternate(None, PlaybackBackend::Spotify));
        assert!(should_force_alternate(Some(""), PlaybackBackend::Spotify));
        assert!(should_force_alternate(
            Some("unknown"),
            PlaybackBackend::Spotify
        ));
        assert!(!should_force_alternate(
            Some("free"),
            PlaybackBackend::Alternate
        ));
        assert!(!should_force_alternate(
            Some("premium"),
            PlaybackBackend::Spotify
        ));
        assert!(!should_force_alternate(
            Some("PREMIUM"),
            PlaybackBackend::Alternate
        ));
    }

    #[test]
    fn profile_playback_plan_maps_once_per_account() {
        let free_from_spotify =
            profile_playback_plan(Some("FREE"), PlaybackBackend::Spotify, false);
        assert_eq!(free_from_spotify.mode, PlaybackBackend::Alternate);
        assert!(free_from_spotify.start_engine);
        assert!(free_from_spotify.persist_alternate);
        assert!(free_from_spotify.toast_free);

        let open_from_spotify =
            profile_playback_plan(Some("open"), PlaybackBackend::Spotify, false);
        assert_eq!(open_from_spotify.mode, PlaybackBackend::Alternate);
        assert!(open_from_spotify.start_engine);

        let free_already_alternate =
            profile_playback_plan(Some("free"), PlaybackBackend::Alternate, false);
        assert_eq!(free_already_alternate.mode, PlaybackBackend::Alternate);
        assert!(free_already_alternate.start_engine);
        assert!(!free_already_alternate.persist_alternate);
        assert!(!free_already_alternate.toast_free);

        let premium_spotify =
            profile_playback_plan(Some("premium"), PlaybackBackend::Spotify, false);
        assert_eq!(premium_spotify.mode, PlaybackBackend::Spotify);
        assert!(premium_spotify.start_engine);
        assert!(!premium_spotify.persist_alternate);
        assert!(!premium_spotify.toast_free);

        let premium_alternate =
            profile_playback_plan(Some("premium"), PlaybackBackend::Alternate, false);
        assert_eq!(premium_alternate.mode, PlaybackBackend::Alternate);
        assert!(premium_alternate.start_engine);
        assert!(!premium_alternate.persist_alternate);

        let again = profile_playback_plan(Some("free"), PlaybackBackend::Alternate, true);
        assert!(!again.start_engine);
        assert!(!again.persist_alternate);
        let premium_again = profile_playback_plan(Some("premium"), PlaybackBackend::Spotify, true);
        assert_eq!(premium_again.mode, PlaybackBackend::Spotify);
        assert!(!premium_again.start_engine);

        for product in [None, Some(""), Some("unknown")] {
            let plan = profile_playback_plan(product, PlaybackBackend::Spotify, false);
            assert_eq!(plan.mode, PlaybackBackend::Alternate, "{product:?}");
            assert!(plan.start_engine, "{product:?}");
            assert!(plan.persist_alternate, "{product:?}");
            assert!(!plan.toast_free, "{product:?}");
            assert!(plan.toast_unconfirmed, "{product:?}");
            let once = profile_playback_plan(product, PlaybackBackend::Alternate, true);
            assert!(!once.start_engine, "{product:?}");
        }
    }

    fn assert_local_transport_only(app: &mut App) {
        assert!(app.alternate_local() || app.transport_ready());
        assert_eq!(app.target(), Target::Local);
        assert!(!app.allows_spotify_player_api());
        app.set_volume(40, true);
        assert_eq!(app.local.volume, percent_to_volume(40));
        assert!(app.pending_remote_volume.is_none());
        app.seek(1_000);
        assert!(app.pending_remote_position.is_none());
        app.set_shuffle(true);
        app.set_repeat(RepeatMode::Context);
        app.play_request(PlayRequest::tracks(vec!["spotify:track:x".into()]), false);
        assert!(app.pending_remote_volume.is_none());
        app.add_to_queue("spotify:track:x".into(), "X".into());
        app.transfer("speaker".into());
        assert!(app.selected_device.is_none() || app.alternate_local());
        app.poll_remote(true);
        app.refresh_devices();
        app.refresh_queue(true);
        assert!(!app.remote_poll_pending);
        assert!(!app.devices_loading);
        assert!(!matches!(app.queue, Loadable::Loading));
    }

    #[test]
    fn local_transport_guard_covers_free_open_and_alternate() {
        for product in [
            Some("free"),
            Some("FREE"),
            Some("open"),
            Some("Open"),
            None,
            Some(""),
            Some("unknown"),
        ] {
            assert!(
                uses_local_transport(
                    PlaybackBackend::Spotify,
                    product,
                    &LocalPlayback::Unavailable,
                    true,
                ),
                "{product:?}"
            );
        }
        assert!(uses_local_transport(
            PlaybackBackend::Alternate,
            Some("premium"),
            &LocalPlayback::Connecting,
            true,
        ));
        assert!(uses_local_transport(
            PlaybackBackend::Alternate,
            None,
            &LocalPlayback::Failed("nope".into()),
            false,
        ));
        assert!(!uses_local_transport(
            PlaybackBackend::Spotify,
            Some("premium"),
            &LocalPlayback::Unavailable,
            true,
        ));
        assert!(!uses_local_transport(
            PlaybackBackend::Spotify,
            None,
            &LocalPlayback::Unavailable,
            false,
        ));

        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.settings.playback_authorized = true;
        app.user = Some(user_with_product("free"));
        app.local_ready = false;
        app.local_playback = LocalPlayback::Unavailable;
        app.selected_device = Some("speaker".into());
        assert_local_transport_only(&mut app);

        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.user = Some(user_with_product("open"));
        app.local_ready = false;
        app.local_playback = LocalPlayback::Unavailable;
        app.selected_device = Some("speaker".into());
        assert_local_transport_only(&mut app);

        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Alternate;
        app.user = None;
        app.local_ready = false;
        app.local_playback = LocalPlayback::Connecting;
        app.selected_device = Some("speaker".into());
        assert_local_transport_only(&mut app);

        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.user = Some(User {
            id: "user".into(),
            product: None,
            ..User::default()
        });
        app.local_ready = false;
        app.local_playback = LocalPlayback::Unavailable;
        app.selected_device = Some("speaker".into());
        assert_local_transport_only(&mut app);
    }

    #[test]
    fn volume_routing_premium_with_stored_spotify_can_be_remote() {
        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.user = Some(user_with_product("premium"));
        app.local_ready = false;
        app.local_playback = LocalPlayback::Unavailable;
        app.selected_device = Some("speaker".into());
        assert!(!app.alternate_local());
        assert_eq!(app.target(), Target::Remote(Some("speaker".into())));
        app.set_volume(25, true);
        assert_eq!(
            app.pending_remote_volume.map(|(percent, _)| percent),
            Some(25)
        );
    }

    #[test]
    fn free_profile_forces_alternate_persists_and_restarts() {
        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.settings.playback_authorized = true;
        app.selected_device = Some("speaker".into());
        app.remote_poll_pending = true;
        app.handle_api(ApiResponse::Me(Ok(user_with_product("FREE"))));
        assert_eq!(app.settings.playback_backend, PlaybackBackend::Alternate);
        assert!(app.free_alternate_applied);
        assert!(app.profile_playback_applied);
        assert!(app.selected_device.is_none());
        assert!(app.remote.is_none());
        assert_eq!(app.target(), Target::Local);
        assert!(!app.allows_spotify_player_api());
        assert!(app.settings.playback_authorized);
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == FREE_ALTERNATE_TOAST)
        );
        let loaded = Settings::load(&app.dirs.settings_file());
        assert_eq!(loaded.playback_backend, PlaybackBackend::Alternate);

        let toast_count = app.toasts.len();
        app.handle_api(ApiResponse::Me(Ok(user_with_product("free"))));
        assert_eq!(app.toasts.len(), toast_count);
        assert!(app.profile_playback_applied);
    }

    #[test]
    fn premium_profile_keeps_spotify_backend() {
        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.handle_api(ApiResponse::Me(Ok(user_with_product("premium"))));
        assert_eq!(app.settings.playback_backend, PlaybackBackend::Spotify);
        assert!(!app.free_alternate_applied);
        assert!(app.profile_playback_applied);
        assert!(
            app.toasts
                .iter()
                .all(|toast| toast.message != FREE_ALTERNATE_TOAST)
        );
        app.handle_api(ApiResponse::Me(Ok(user_with_product("premium"))));
        assert_eq!(app.settings.playback_backend, PlaybackBackend::Spotify);
        assert!(app.profile_playback_applied);
    }

    #[test]
    fn premium_profile_keeps_user_selected_alternate() {
        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Alternate;
        app.handle_api(ApiResponse::Me(Ok(user_with_product("premium"))));
        assert_eq!(app.settings.playback_backend, PlaybackBackend::Alternate);
        assert!(!app.free_alternate_applied);
        assert!(app.profile_playback_applied);
        assert_eq!(app.target(), Target::Local);
    }

    #[test]
    fn unknown_profile_forces_alternate_and_blocks_player_api() {
        for product in [None, Some(""), Some("unknown")] {
            let mut app = test_app();
            app.settings.playback_backend = PlaybackBackend::Spotify;
            app.settings.playback_authorized = true;
            app.selected_device = Some("speaker".into());
            let user = User {
                id: "user".into(),
                display_name: Some("Test".into()),
                product: product.map(str::to_string),
                ..User::default()
            };
            app.handle_api(ApiResponse::Me(Ok(user)));
            assert_eq!(app.settings.playback_backend, PlaybackBackend::Alternate);
            assert!(app.profile_playback_applied);
            assert!(app.free_alternate_applied);
            assert!(!app.is_confirmed_premium());
            assert!(!app.allows_spotify_player_api());
            assert_eq!(app.target(), Target::Local);
            assert!(
                app.toasts
                    .iter()
                    .any(|toast| toast.message == UNCONFIRMED_ALTERNATE_TOAST),
                "{product:?}"
            );
            let loaded = Settings::load(&app.dirs.settings_file());
            assert_eq!(loaded.playback_backend, PlaybackBackend::Alternate);
            app.poll_remote(true);
            assert!(!app.remote_poll_pending);
        }
    }

    #[test]
    fn me_failure_does_not_start_playback() {
        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.handle_api(ApiResponse::Me(Err(ApiError::Status {
            status: 500,
            message: "try again".into(),
        })));
        assert!(app.user.is_none());
        assert!(!app.profile_playback_applied);
        assert_eq!(app.settings.playback_backend, PlaybackBackend::Spotify);
        assert!(!app.transport_ready());
    }

    #[test]
    fn alternate_connecting_or_failed_never_routes_remote() {
        for status in [
            LocalPlayback::Unavailable,
            LocalPlayback::Connecting,
            LocalPlayback::Authorizing,
            LocalPlayback::Failed("nope".into()),
        ] {
            let mut app = test_app();
            app.settings.playback_backend = PlaybackBackend::Alternate;
            app.local_ready = false;
            app.local_playback = status;
            app.selected_device = Some("speaker".into());
            assert!(app.alternate_local());
            assert_eq!(app.target(), Target::Local);
        }
    }

    #[test]
    fn remote_polling_is_skipped_for_free_and_alternate() {
        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Alternate;
        app.poll_remote(true);
        app.refresh_devices();
        assert!(!app.remote_poll_pending);
        assert!(!app.devices_loading);

        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.user = Some(user_with_product("free"));
        app.poll_remote(true);
        app.refresh_devices();
        assert!(!app.remote_poll_pending);
        assert!(!app.devices_loading);

        app.user = Some(user_with_product("premium"));
        app.poll_remote(true);
        app.refresh_devices();
        assert!(app.remote_poll_pending);
        assert!(app.devices_loading);
    }

    #[test]
    fn connected_without_profile_cannot_poll_or_route_remote() {
        let mut app = test_app();
        app.user = None;
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.settings.playback_authorized = true;
        app.local_ready = false;
        app.local_playback = LocalPlayback::Unavailable;
        app.selected_device = Some("speaker".into());
        app.handle_auth(AuthStatus::Connected {
            username: "x".into(),
        });
        assert!(app.user.is_none());
        assert!(!app.transport_ready());
        assert!(!app.allows_spotify_player_api());
        assert_eq!(app.target(), Target::Local);
        assert!(!app.remote_poll_pending);

        app.poll_remote(true);
        app.refresh_devices();
        app.refresh_queue(true);
        assert!(!app.remote_poll_pending);
        assert!(!app.devices_loading);
        assert!(!matches!(app.queue, Loadable::Loading));

        app.set_volume(33, true);
        assert_eq!(app.local.volume, percent_to_volume(33));
        assert!(app.pending_remote_volume.is_none());

        app.seek(2_000);
        assert!(app.pending_remote_position.is_none());

        app.play_request(PlayRequest::tracks(vec!["spotify:track:x".into()]), false);
        assert!(app.queued_play.is_some());

        let selected = app.selected_device.clone();
        app.transfer("speaker".into());
        assert_eq!(app.selected_device, selected);
        app.add_to_queue("spotify:track:x".into(), "X".into());
        assert!(!matches!(app.queue, Loadable::Loading));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == "Loading account...")
        );
    }

    #[test]
    fn premium_required_volume_switches_once_without_error_storm() {
        let mut app = test_app();
        app.settings.playback_backend = PlaybackBackend::Spotify;
        app.pending_remote_volume = Some((40, Instant::now()));
        app.handle_api(ApiResponse::Remote {
            action: RemoteAction::Volume,
            result: Err(premium_required()),
        });
        assert_eq!(app.settings.playback_backend, PlaybackBackend::Alternate);
        assert_eq!(app.target(), Target::Local);
        assert_eq!(app.local.volume, percent_to_volume(40));
        assert!(app.pending_remote_volume.is_none());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == UNCONFIRMED_ALTERNATE_TOAST)
        );
        assert!(
            !app.toasts
                .iter()
                .any(|toast| toast.kind == ToastKind::Error)
        );

        app.handle_api(ApiResponse::Remote {
            action: RemoteAction::Volume,
            result: Err(premium_required()),
        });
        assert_eq!(
            app.toasts
                .iter()
                .filter(|toast| toast.message == UNCONFIRMED_ALTERNATE_TOAST)
                .count(),
            1
        );
        assert!(
            !app.toasts
                .iter()
                .any(|toast| toast.kind == ToastKind::Error)
        );
    }

    fn headless_app() -> App {
        let root = std::env::temp_dir().join(format!("oxidify-volume-test-{}", std::process::id()));
        let dirs = AppDirs {
            config: root.join("config"),
            state: root.join("state"),
            cache: root.join("cache"),
        };
        let mut app = App::new(
            &Waker::default(),
            dirs,
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        app.user = Some(user_with_product("premium"));
        app.profile_playback_applied = true;
        app.local_ready = true;
        app
    }

    fn snapshot_at(percent: u8) -> LocalState {
        LocalState {
            volume: percent_to_volume(percent),
            ..LocalState::default()
        }
    }

    #[test]
    fn a_volume_set_here_is_saved_immediately() {
        let mut app = headless_app();
        app.set_volume(80, true);
        assert_eq!(volume_to_percent(app.settings.volume), 80);
        assert!(app.settings_dirty);
    }

    #[test]
    fn a_stale_engine_snapshot_does_not_pull_the_volume_back() {
        let mut app = headless_app();
        app.set_volume(80, true);

        // The engine reports `VolumeChanged` asynchronously, so its next
        // snapshot still carries the volume from before the change.
        app.handle_local(snapshot_at(20));
        assert_eq!(volume_to_percent(app.local.volume), 80);
        assert_eq!(volume_to_percent(app.settings.volume), 80);

        // Once it has caught up, its snapshots are trusted again.
        app.handle_local(snapshot_at(80));
        assert_eq!(volume_to_percent(app.local.volume), 80);
    }

    #[test]
    fn a_volume_changed_outside_the_app_is_adopted() {
        let mut app = headless_app();
        app.handle_local(snapshot_at(35));
        assert_eq!(volume_to_percent(app.local.volume), 35);
        assert_eq!(volume_to_percent(app.settings.volume), 35);
    }

    /// What a Raycast script sends becomes the same action a menu pick or a
    /// media key would produce.
    #[test]
    fn a_control_command_becomes_the_action_it_names() {
        // #given
        let mut app = headless_app();
        let queue: std::sync::Arc<std::sync::Mutex<Vec<ControlCommand>>> = Default::default();
        app.control_commands = Some(std::sync::Arc::clone(&queue));

        // #when
        queue.lock().expect("the queue").extend([
            ControlCommand::Next,
            ControlCommand::Previous,
            ControlCommand::SeekBy(-15_000),
            ControlCommand::VolumeBy(10),
            ControlCommand::SetVolume(240),
            ControlCommand::ToggleShuffle,
            ControlCommand::Show,
        ]);
        app.handle_control_commands();

        // #then
        assert!(
            matches!(
                app.actions.as_slice(),
                [
                    Action::Next,
                    Action::Previous,
                    Action::SeekBy(-15_000),
                    Action::VolumeBy(10),
                    // A percentage above the scale is clamped, not wrapped.
                    Action::SetVolume(100),
                    Action::ToggleShuffle,
                    Action::ShowWindow,
                ]
            ),
            "{:?}",
            app.actions
        );
        assert!(queue.lock().expect("the queue").is_empty());
    }

    /// The verbs a Stream Deck key needs and a media key never asked for:
    /// a state said outright rather than toggled, an absolute position, a
    /// URI, and moving the sound to another device.
    #[test]
    fn a_key_can_ask_for_a_state_rather_than_a_toggle() {
        // #given
        let mut app = headless_app();
        let queue: std::sync::Arc<std::sync::Mutex<Vec<ControlCommand>>> = Default::default();
        app.control_commands = Some(std::sync::Arc::clone(&queue));

        // #when
        queue.lock().expect("the queue").extend([
            ControlCommand::SetShuffle(true),
            ControlCommand::SetRepeat(RepeatMode::Track),
            ControlCommand::SeekTo(90_000),
            ControlCommand::PlayUri("spotify:playlist:pl1".to_owned()),
            ControlCommand::Transfer("abc123".to_owned()),
            ControlCommand::RefreshDevices,
            // Nothing is playing in a headless app, so there is no track to
            // save and this one falls away rather than erroring.
            ControlCommand::ToggleSaved,
        ]);
        app.handle_control_commands();

        // #then
        assert!(
            matches!(
                app.actions.as_slice(),
                [
                    Action::SetShuffle(true),
                    Action::SetRepeat(RepeatMode::Track),
                    Action::Seek(90_000),
                    Action::PlayContext {
                        offset_uri: None,
                        offset_index: None,
                        ..
                    },
                    Action::Transfer(_),
                    Action::RefreshDevices,
                ]
            ),
            "{:?}",
            app.actions
        );
        assert!(queue.lock().expect("the queue").is_empty());
    }

    /// The snapshot a client polls keeps its first nine fields where they
    /// were, so a script written against the older shape still reads them,
    /// and says "unknown" rather than guessing at a saved flag nobody has
    /// told it yet.
    #[test]
    fn the_snapshot_appends_what_a_key_needs_without_moving_what_was_there() {
        // #given
        let mut app = headless_app();
        app.handle_local(LocalState {
            playback: Playback::Playing,
            loading: false,
            track: Some(crate::player::LocalTrack {
                uri: "spotify:track:t1".to_owned(),
                title: "Go".to_owned(),
                artists: vec!["The Band".to_owned()],
                album: "First".to_owned(),
                art_url: Some("https://i.scdn.co/image/abc".to_owned()),
                duration_ms: 200_000,
                ..Default::default()
            }),
            position_ms: 20_000,
            volume: percent_to_volume(35),
            shuffle: true,
            repeat: RepeatMode::Track,
            ..LocalState::default()
        });

        // #when
        let now = app.now_playing();
        let snapshot = app.control_snapshot(now.as_ref());
        let fields: Vec<&str> = snapshot.split('\t').collect();

        // #then
        assert_eq!(
            fields,
            [
                // The nine a media key or a Raycast script already read.
                "playing",
                "Go",
                "The Band",
                "First",
                "20000",
                "200000",
                "35",
                "on",
                "track",
                // The three a Stream Deck key needs, appended.
                "https://i.scdn.co/image/abc",
                // Not signed in, so nobody has said whether this is saved.
                "unknown",
                // Local playback is this computer, which Spotify has not
                // named because it is not a remote device.
                "Oxidify",
            ]
        );
        // No devices seen yet is an empty array, not an empty string, so a
        // client never special-cases the answer.
        assert_eq!(
            app.control_devices_snapshot(),
            crate::single_instance::NO_DEVICES
        );
    }

    /// The device slot is written when Spotify answers rather than every
    /// frame, so the thing to check is that an answer still reaches it.
    #[test]
    fn a_device_list_reaches_the_slot_when_spotify_answers() {
        // #given
        let mut app = headless_app();
        let slot = std::sync::Arc::new(std::sync::Mutex::new(
            crate::single_instance::NO_DEVICES.to_owned(),
        ));
        app.control_devices = Some(std::sync::Arc::clone(&slot));
        app.control_devices_stale = false;

        // #when
        app.handle_api(ApiResponse::Devices(Ok(vec![Device {
            id: Some("abc123".to_owned()),
            name: "Kitchen\tspeaker".to_owned(),
            kind: "Speaker".to_owned(),
            is_active: true,
            ..Device::default()
        }])));
        app.sync_media_controls();

        // #then
        let written = slot.lock().expect("the slot").clone();
        assert_eq!(
            written,
            r#"[{"active":true,"id":"abc123","kind":"Speaker","name":"Kitchen\tspeaker"}]"#,
            "a name is carried whole, tab and all, because JSON escapes it \
             where the tab-separated snapshot could not"
        );
        // Written once and not again until the next answer.
        assert!(!app.control_devices_stale);
    }

    /// `play` and `pause` say what state to end in, so the one that would
    /// undo the current state does nothing.
    #[test]
    fn play_and_pause_do_not_toggle_the_wrong_way() {
        let mut app = headless_app();
        let queue: std::sync::Arc<std::sync::Mutex<Vec<ControlCommand>>> = Default::default();
        app.control_commands = Some(std::sync::Arc::clone(&queue));

        // Nothing is playing in a headless app, so `pause` has nothing to do
        // and `play` asks for the toggle.
        queue
            .lock()
            .expect("the queue")
            .extend([ControlCommand::Pause, ControlCommand::Play]);
        app.handle_control_commands();

        assert!(
            matches!(app.actions.as_slice(), [Action::TogglePlay]),
            "{:?}",
            app.actions
        );
    }

    /// A skin with a bitmap in it, for pretending one was read.
    fn some_skin(name: &str) -> crate::skin::Skin {
        let image = image::RgbImage::from_pixel(275, 116, image::Rgb([9, 9, 9]));
        let mut png = std::io::Cursor::new(Vec::new());
        image.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let archive = crate::skin::zip::write(&[("main.bmp", png.get_ref(), false)]);
        crate::skin::Skin::from_archive(name, &archive).unwrap()
    }

    #[test]
    fn a_skin_read_late_does_not_override_a_newer_choice() {
        let mut app = headless_app();
        app.settings.winamp_window = true;
        app.settings.skin = Some("B.wsz".into());
        app.skin_loaded(crate::winamp::Loaded {
            name: "A.wsz".into(),
            result: Ok(some_skin("A")),
            installed: false,
        });
        assert_eq!(app.winamp.worn.as_deref(), Some("A.wsz"));
        assert_eq!(app.settings.skin.as_deref(), Some("B.wsz"));
    }

    #[test]
    fn a_dropped_skin_becomes_the_choice_and_a_failed_one_is_forgotten() {
        let mut app = headless_app();
        app.settings.winamp_window = true;
        app.skin_loaded(crate::winamp::Loaded {
            name: "Dropped.wsz".into(),
            result: Ok(some_skin("Dropped")),
            installed: true,
        });
        assert_eq!(app.settings.skin.as_deref(), Some("Dropped.wsz"));
        assert_eq!(app.winamp.worn.as_deref(), Some("Dropped.wsz"));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message == "Added the Dropped skin")
        );

        app.settings.skin = Some("Gone.wsz".into());
        app.skin_loaded(crate::winamp::Loaded {
            name: "Gone.wsz".into(),
            result: Err(crate::skin::SkinError::Empty),
            installed: false,
        });
        assert_eq!(app.settings.skin.as_deref(), Some("Dropped.wsz"));
        assert_eq!(app.winamp.worn.as_deref(), Some("Dropped.wsz"));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.starts_with("Gone: "))
        );
    }
    #[test]
    fn episode_play_uses_the_requested_rows_saved_place() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        app.apply(
            Action::PlayEpisode {
                uri: "spotify:episode:started".into(),
                resume_ms: Some(42_000),
            },
            &ctx,
        );
        assert_eq!(app.queued_play.as_ref().unwrap().position_ms, 42_000);
        app.apply(
            Action::PlayEpisode {
                uri: "spotify:episode:new".into(),
                resume_ms: None,
            },
            &ctx,
        );
        assert_eq!(app.queued_play.as_ref().unwrap().position_ms, 0);
        app.backend.shutdown();
    }

    #[test]
    fn replaying_the_active_episode_does_not_seek_back_to_stale_progress() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        crate::demo::populate(&mut app);
        app.remote.as_mut().unwrap().state.item =
            Some(PlayableItem::Episode(crate::api::models::Episode {
                uri: "spotify:episode:active".into(),
                duration_ms: 100_000,
                ..Default::default()
            }));
        app.remote.as_mut().unwrap().state.progress_ms = Some(80_000);
        app.remote.as_mut().unwrap().state.is_playing = true;
        app.apply(
            Action::PlayEpisode {
                uri: "spotify:episode:active".into(),
                resume_ms: Some(42_000),
            },
            &ctx,
        );
        assert!(app.queued_play.is_none());
        assert!(app.pending_remote_position.is_none());
        assert!(app.now_playing().unwrap().position_ms >= 80_000);
        app.backend.shutdown();
    }

    #[test]
    fn paused_episode_resumes_here_but_another_target_still_gets_play() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        crate::demo::populate(&mut app);
        app.local_ready = false;
        let remote = app.remote.as_mut().unwrap();
        remote.state.item = Some(PlayableItem::Episode(crate::api::models::Episode {
            uri: "spotify:episode:active".into(),
            duration_ms: 100_000,
            ..Default::default()
        }));
        remote.state.progress_ms = Some(80_000);
        remote.state.is_playing = false;
        app.apply(
            Action::PlayEpisode {
                uri: "spotify:episode:active".into(),
                resume_ms: Some(42_000),
            },
            &ctx,
        );
        assert!(app.pending_remote_position.is_none());
        assert!(matches!(app.optimistic_playing, Some((true, _))));
        assert!(app.pending_play_keys.iter().any(|key| key == "::toggle"));
        app.clear_play_pending();
        app.selected_device = Some("another-receiver".into());
        app.apply(
            Action::PlayEpisode {
                uri: "spotify:episode:active".into(),
                resume_ms: Some(42_000),
            },
            &ctx,
        );
        assert!(
            app.pending_play_keys
                .iter()
                .any(|key| key == "spotify:episode:active")
        );
        app.backend.shutdown();
    }

    #[test]
    fn remote_volume_capabilities_gate_every_volume_action() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        crate::demo::populate(&mut app);
        app.local_ready = false;
        let device = app.remote.as_mut().unwrap().state.device.as_mut().unwrap();
        device.supports_volume = Some(false);
        device.volume_percent = Some(40);
        // A stale picker entry still claims volume support. The live
        // playback snapshot must win.
        assert!(matches!(app.target(), Target::Remote(_)));
        assert!(!app.can_set_volume());
        assert!(!app.now_playing().unwrap().can_set_volume);
        app.apply(Action::SetVolume(10), &ctx);
        app.apply(Action::PreviewVolume(20), &ctx);
        app.apply(Action::VolumeBy(-5), &ctx);
        app.apply(Action::ToggleMute, &ctx);
        assert!(app.pending_remote_volume.is_none());
        assert!(app.volume_before_mute.is_none());
        assert_eq!(app.now_playing().unwrap().volume_percent, 40);
        app.remote
            .as_mut()
            .unwrap()
            .state
            .device
            .as_mut()
            .unwrap()
            .supports_volume = None;
        assert!(app.can_set_volume());
        app.apply(Action::SetVolume(10), &ctx);
        assert!(matches!(app.pending_remote_volume, Some((10, _))));
        app.remote
            .as_mut()
            .unwrap()
            .state
            .device
            .as_mut()
            .unwrap()
            .is_restricted = true;
        assert!(!app.can_set_volume());
        app.backend.shutdown();
    }

    #[test]
    fn playlist_episode_resume_keeps_context_and_visible_queue() {
        let ctx = egui::Context::default();
        let mut app = test_app();
        let episode = "spotify:episode:middle";
        app.apply(
            Action::PlayFromRow {
                context: RowContext::Context {
                    uri: "spotify:playlist:list".into(),
                    editable_playlist: None,
                },
                uri: episode.into(),
                index: 1,
                resume_ms: Some(42_000),
            },
            &ctx,
        );
        let request = app.queued_play.as_ref().unwrap();
        assert_eq!(
            request.context_uri.as_deref(),
            Some("spotify:playlist:list")
        );
        assert_eq!(request.offset_uri.as_deref(), Some(episode));
        assert_eq!(request.position_ms, 42_000);
        let uris: Vec<String> = vec![
            "spotify:track:first".into(),
            episode.into(),
            "spotify:track:last".into(),
        ];
        app.apply(
            Action::PlayFromRow {
                context: RowContext::View {
                    uris: uris.clone().into(),
                    context_uri: "spotify:playlist:list".into(),
                    editable_playlist: None,
                },
                uri: episode.into(),
                index: 1,
                resume_ms: Some(42_000),
            },
            &ctx,
        );
        let request = app.queued_play.as_ref().unwrap();
        assert_eq!(request.uris, uris);
        assert_eq!(request.offset_position, Some(1));
        assert_eq!(request.position_ms, 42_000);
        app.backend.shutdown();
    }

    fn local_track(uri: &str) -> crate::player::LocalTrack {
        crate::player::LocalTrack {
            uri: uri.to_owned(),
            title: "Song".to_owned(),
            artists: vec!["Artist".to_owned()],
            album: "Album".to_owned(),
            duration_ms: 180_000,
            ..Default::default()
        }
    }

    fn remote_track(uri: &str) -> PlayableItem {
        PlayableItem::Track(Track {
            uri: uri.to_owned(),
            name: "Remote".to_owned(),
            duration_ms: 120_000,
            ..Track::default()
        })
    }

    #[test]
    fn playback_accessors_match_now_playing_without_building_it() {
        let mut app = test_app();
        app.local.track = Some(local_track("spotify:track:local"));
        app.local.playback = Playback::Playing;
        let now = app.now_playing().expect("local now playing");
        assert_eq!(app.current_track_uri_str(), Some(now.uri.as_str()));
        assert_eq!(app.believed_playing(), now.playing);
        assert!(app.believed_playing());

        app.local.playback = Playback::Paused;
        let now = app.now_playing().expect("paused still current");
        assert_eq!(app.current_track_uri_str(), Some(now.uri.as_str()));
        assert!(!app.believed_playing());
        assert_eq!(app.believed_playing(), now.playing);

        app.optimistic_playing = Some((true, Instant::now()));
        assert!(app.believed_playing());
        assert_eq!(app.believed_playing(), app.now_playing().unwrap().playing);

        app.optimistic_playing = None;
        app.intent_track = Some(("spotify:track:intent".into(), Instant::now()));
        assert_eq!(app.current_track_uri_str(), Some("spotify:track:intent"));
    }

    #[test]
    fn remote_on_this_device_is_not_current_when_local_is_idle() {
        let mut app = test_app();
        app.local_device_id = Some("dev1".into());
        app.remote = Some(RemoteSnapshot {
            state: PlaybackState {
                is_playing: true,
                item: Some(remote_track("spotify:track:remote")),
                device: Some(Device {
                    id: Some("dev1".into()),
                    name: "This PC".into(),
                    ..Device::default()
                }),
                ..PlaybackState::default()
            },
            received_at: Instant::now(),
        });
        assert!(app.now_playing().is_none());
        assert!(app.current_track_uri_str().is_none());
        assert!(!app.believed_playing());

        app.remote
            .as_mut()
            .unwrap()
            .state
            .device
            .as_mut()
            .unwrap()
            .id = Some("phone".into());
        assert_eq!(app.current_track_uri_str(), Some("spotify:track:remote"));
        assert!(app.believed_playing());
        let now = app.now_playing().unwrap();
        assert_eq!(app.current_track_uri_str(), Some(now.uri.as_str()));
        assert_eq!(app.believed_playing(), now.playing);
    }

    #[test]
    fn unique_unknown_user_ids_dedupes_and_skips_known() {
        let mut known = HashMap::new();
        known.insert("have".into(), Some("Name".into()));
        let ids = unique_unknown_user_ids(
            &known,
            vec![
                "a".into(),
                "have".into(),
                "a".into(),
                "b".into(),
                "b".into(),
            ],
        );
        assert_eq!(ids, vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn alternate_queue_rebuilds_on_track_change_not_position() {
        let mut app = test_app();
        app.local_playback = LocalPlayback::AlternateReady {
            source: "yt".into(),
        };
        let first = local_track("spotify:track:one");
        let queued = local_track("spotify:track:two");
        app.handle_local(LocalState {
            playback: Playback::Playing,
            track: Some(first.clone()),
            queue: vec![queued.clone()],
            source_label: Some("YouTube".into()),
            ..LocalState::default()
        });
        let Loadable::Loaded(original) = &app.queue else {
            panic!("queue should load");
        };
        let original_len = original.queue.len();

        let mut moved = app.local.clone();
        moved.position_ms = 12_000;
        app.handle_local(moved);
        let Loadable::Loaded(after) = &app.queue else {
            panic!("queue should stay loaded");
        };
        assert_eq!(after.queue.len(), original_len);

        let mut next = app.local.clone();
        next.track = Some(queued);
        app.handle_local(next);
        let Loadable::Loaded(changed) = &app.queue else {
            panic!("queue should stay loaded");
        };
        assert_eq!(
            changed.currently_playing.as_ref().map(|item| item.uri()),
            Some("spotify:track:two")
        );
    }

    fn test_local_playlist(id: u64) -> LocalPlaylist {
        LocalPlaylist {
            id,
            name: "Test".into(),
            tracks: vec![
                crate::local_playlists::LocalPlaylistTrack {
                    title: "One More Time".into(),
                    artist: Some("Daft Punk".into()),
                    spotify_id: Some("63g5hKbNqyO1aTnJfOwJzZ".into()),
                    duration_ms: None,
                    played_cover: None,
                    spotify_art: None,
                    selected_direct: false,
                    selected: Some(crate::alternate::Candidate {
                        id: "FGBhQbmPwH8".into(),
                        title: "One More Time".into(),
                        uploader: "Daft Punk".into(),
                        duration_ms: None,
                    }),
                },
                crate::local_playlists::LocalPlaylistTrack {
                    title: "Lisztomania".into(),
                    artist: Some("Phoenix".into()),
                    spotify_id: None,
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
    fn spotify_export_file_imports_and_reports_failures() {
        let mut app = test_app();
        app.import_spotify_export_file(Ok(None));
        assert!(app.settings.local_playlists.is_empty());
        app.import_spotify_export_file(Err("unreadable".into()));
        assert!(app.toasts.iter().any(|toast| toast.message == "unreadable"));
        let invalid = r#"{"playlists": []}"#;
        app.import_spotify_export_file(Ok(Some(invalid.into())));
        assert!(app.settings.local_playlists.is_empty());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.message.contains("no songs"))
        );
        let export = r#"{"playlists":[{"name":"Road trip","items":[{"track":{"trackName":"One More Time","artistName":"Daft Punk","trackUri":"spotify:track:63g5hKbNqyO1aTnJfOwJzZ"}}]}]}"#;
        app.import_spotify_export_file(Ok(Some(export.into())));
        assert_eq!(app.settings.local_playlists.len(), 1);
        let playlist = &app.settings.local_playlists[0];
        assert_eq!(playlist.name, "Road trip");
        assert_eq!(playlist.tracks.len(), 1);
        assert_eq!(playlist.tracks[0].artist.as_deref(), Some("Daft Punk"));
        assert!(app.local_playlist_error.is_none());
    }

    #[test]
    fn local_playlist_plays_through_alternate_audio() {
        let mut app = test_app();
        app.user = Some(user_with_product("free"));
        app.settings.playback_backend = PlaybackBackend::Alternate;
        app.local_playback = LocalPlayback::AlternateReady {
            source: "test".into(),
        };
        app.settings.local_playlists.push(test_local_playlist(41));
        app.play_local_playlist(41, None);
        assert!(app.optimistic_playing.is_some());
        let keys = &app.pending_play_keys;
        assert!(
            keys.iter()
                .any(|uri| uri == "spotify:track:63g5hKbNqyO1aTnJfOwJzZ")
        );
        assert!(keys.iter().any(|uri| uri == "oxidify:local:41:1"));
        assert_eq!(
            app.intent_track.as_ref().map(|(uri, _)| uri.as_str()),
            Some("spotify:track:63g5hKbNqyO1aTnJfOwJzZ")
        );
    }

    #[test]
    fn local_playlist_plays_spotify_links_on_connect() {
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.selected_device = Some("device-1".into());
        app.settings.local_playlists.push(test_local_playlist(42));
        app.play_local_playlist(42, Some(0));
        assert!(app.optimistic_playing.is_some());
        assert_eq!(
            app.intent_track.as_ref().map(|(uri, _)| uri.as_str()),
            Some("spotify:track:63g5hKbNqyO1aTnJfOwJzZ")
        );
        let mut app = test_app();
        app.user = Some(user_with_product("premium"));
        app.selected_device = Some("device-1".into());
        app.settings.local_playlists.push(test_local_playlist(43));
        app.play_local_playlist(43, Some(1));
        assert!(app.optimistic_playing.is_some());
        assert_eq!(
            app.intent_track.as_ref().map(|(uri, _)| uri.as_str()),
            Some("spotify:track:63g5hKbNqyO1aTnJfOwJzZ")
        );
    }
}
