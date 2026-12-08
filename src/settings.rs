//! User preferences, stored as one readable JSON file.

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    Dark,
    Light,
    System,
}

/// What the mini player's display shows of the sound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VisMode {
    #[default]
    Bars,
    Scope,
    Off,
}

impl VisMode {
    /// The next mode round, the order a click on the display goes through.
    pub fn next(self) -> Self {
        match self {
            Self::Bars => Self::Scope,
            Self::Scope => Self::Off,
            Self::Off => Self::Bars,
        }
    }
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [Self::Dark, Self::Light, Self::System];

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::System => "Follow system",
        }
    }
}

/// The colour that marks what is playing, selected, and saved. Oxide is
/// Oxidify's own; green is offered for those who want it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accent {
    #[default]
    #[serde(rename = "blue")]
    Oxide,
    Green,
}

impl Accent {
    pub const ALL: [Accent; 2] = [Self::Oxide, Self::Green];

    pub fn label(self) -> &'static str {
        match self {
            Self::Oxide => "Oxide",
            Self::Green => "Green",
        }
    }
}

/// Where this computer plays audio. Spotify Connect (librespot) is the default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaybackBackend {
    #[default]
    Spotify,
    Alternate,
}

impl PlaybackBackend {
    pub const ALL: [PlaybackBackend; 2] = [Self::Spotify, Self::Alternate];

    pub fn label(self) -> &'static str {
        match self {
            Self::Spotify => "Spotify Connect",
            Self::Alternate => "Alternate local audio",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlternatePlaybackMode {
    #[default]
    Performance,
    Quality,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyMode {
    Off,
    #[default]
    System,
    Http,
    Socks5,
}

impl ProxyMode {
    pub const ALL: [ProxyMode; 4] = [Self::Off, Self::System, Self::Http, Self::Socks5];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::System => "System",
            Self::Http => "HTTP",
            Self::Socks5 => "SOCKS5",
        }
    }

    pub fn is_manual(self) -> bool {
        matches!(self, Self::Http | Self::Socks5)
    }
}

pub fn manual_proxy_address(settings: &Settings) -> Result<String, String> {
    let host = settings.proxy_host.trim().trim_end_matches('.');
    let port = settings.proxy_port.trim();
    if host.is_empty() || port.is_empty() {
        return Err("Set both an address and a port.".into());
    }
    if host.contains(['@', ':', '/']) {
        return Err("The address is a host name or IP, without @ : or /.".into());
    }
    let port: u16 = port
        .parse()
        .map_err(|_| "The port is a number from 1 to 65535.".to_string())?;
    if port == 0 {
        return Err("The port is a number from 1 to 65535.".into());
    }
    let scheme = match settings.proxy_mode {
        ProxyMode::Socks5 => "socks5",
        _ => "http",
    };
    Ok(format!("{scheme}://{host}:{port}"))
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProxySetting {
    Off,
    System,
    Manual {
        address: String,
        username: String,
        password: String,
    },
}

pub fn resolve_proxy(settings: &Settings, password: &str) -> Result<ProxySetting, String> {
    match settings.proxy_mode {
        ProxyMode::Off => Ok(ProxySetting::Off),
        ProxyMode::System => Ok(ProxySetting::System),
        ProxyMode::Http | ProxyMode::Socks5 => {
            let address = manual_proxy_address(settings)?;
            let username = settings.proxy_username.trim().to_string();
            if username.is_empty() {
                Ok(ProxySetting::Manual {
                    address,
                    username: String::new(),
                    password: String::new(),
                })
            } else {
                Ok(ProxySetting::Manual {
                    address,
                    username,
                    password: password.to_string(),
                })
            }
        }
    }
}

fn proxy_mode_is_system(mode: &ProxyMode) -> bool {
    *mode == ProxyMode::System
}

fn default_alternate_min_score() -> f32 {
    0.55
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The Spotify Connect name other devices see.
    pub device_name: String,
    /// 96, 160, or 320 kbps.
    pub bitrate: u16,
    pub normalisation: bool,
    pub autoplay: bool,
    pub gapless: bool,
    /// librespot backend name; `None` picks the platform default.
    pub audio_backend: Option<String>,
    pub audio_device: Option<String>,
    pub audio_cache: bool,
    pub audio_cache_mb: u64,
    pub theme: ThemeChoice,
    /// The accent colour: Oxidify's blue, or green.
    pub accent: Accent,
    /// Tint the interface with the colour of the playing album's art.
    pub accent_from_art: bool,
    /// Last local volume, 0..=65535.
    pub volume: u16,
    /// Whether the library sidebar is visible.
    pub sidebar_visible: bool,
    /// Your Library is folded down to a rail of covers.
    pub sidebar_collapsed: bool,
    /// Your Library shows a grid of covers instead of rows.
    pub sidebar_grid: bool,
    pub sidebar_width: f32,
    pub lyrics_width: f32,
    pub queue_width: f32,
    /// The Now Playing view's width.
    pub now_playing_width: f32,
    pub search_history: Vec<String>,
    pub show_shortcut_hints: bool,
    /// An optional personal Spotify Web API application id. The shared
    /// application remains active for coverage when this is present.
    pub web_client_id: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) local_playlists: Vec<crate::local_playlists::LocalPlaylist>,
    #[serde(default, skip_serializing_if = "proxy_mode_is_system")]
    pub proxy_mode: ProxyMode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proxy_host: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proxy_port: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub proxy_username: String,
    /// Local playback has been authorized at least once on this machine, so
    /// the app can resume it silently instead of prompting.
    pub playback_authorized: bool,
    /// Closing the window hides to the tray and keeps the music playing.
    pub keep_playing_in_background: bool,
    /// Ask GitHub once a day whether a newer release exists.
    pub check_for_updates: bool,
    pub discord_presence: bool,
    /// Context URIs pinned to the top of the sidebar, in pin order.
    pub pinned_contexts: Vec<String>,
    /// Local audio engine. Missing from older files; defaults to Spotify Connect.
    pub playback_backend: PlaybackBackend,
    pub alternate_playback_mode: AlternatePlaybackMode,
    /// User-configured Piped-compatible API base URL. Empty means unused.
    pub piped_api_base: String,
    /// Optional path to a user-installed yt-dlp binary. Empty means PATH, or
    /// the official pinned build this app extracts locally.
    pub ytdlp_path: String,
    /// Minimum rank score (0..=1) required to play a third-party match.
    #[serde(default = "default_alternate_min_score")]
    pub alternate_min_score: f32,
    /// Skip to the next track when no match meets `alternate_min_score`.
    /// HTTP, stall, and decode failures still stop the current track.
    #[serde(default = "default_true")]
    pub alternate_skip_on_miss: bool,
    /// The sidebar's own playlist order, set by dragging rows. Empty means
    /// the automatic order: the pinned block first, then recently played.
    pub sidebar_order: Vec<String>,
    /// Interface zoom, egui's zoom factor; Ctrl+plus/minus changes it.
    pub zoom: f32,
    /// The Winamp window is open.
    pub winamp_window: bool,
    /// The skin the Winamp window wears: a file or folder name in the skins
    /// folder. `None` is the built-in skin.
    pub skin: Option<String>,
    /// Screen pixels per skin pixel; `None` picks double size for the
    /// display.
    pub skin_scale: Option<u8>,
    /// The Winamp window stays above other windows.
    pub winamp_on_top: bool,
    /// The mini player's visualiser: bars, scope, or off.
    pub vis: VisMode,
    /// The playlist window is open under the mini player.
    pub playlist_open: bool,
    /// How tall the playlist window is, in skin pixels.
    pub playlist_height: u32,
    /// The equalizer window is open under the mini player.
    pub eq_open: bool,
    /// The equalizer shapes local playback.
    pub eq_on: bool,
    /// The preamp, in decibels, never above zero.
    pub eq_preamp_db: f32,
    /// The ten bands, in decibels, 60 Hz to 16 kHz.
    pub eq_bands_db: [f32; 10],
    /// The balance, -1 all left to 1 all right.
    pub balance: f32,
    /// Play both channels the same.
    pub mono: bool,
    /// The playlist window is rolled up to its title bar.
    pub playlist_shaded: bool,
    /// The main window is rolled up to its title bar.
    pub winamp_shaded: bool,
    /// Library sidebar rows show a name only, without covers.
    pub compact_library: bool,
    /// Track tables use one-line rows without covers.
    pub compact_tracks: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            device_name: "Oxidify".to_string(),
            bitrate: 320,
            normalisation: false,
            autoplay: true,
            gapless: true,
            audio_backend: None,
            audio_device: None,
            audio_cache: true,
            audio_cache_mb: 1024,
            theme: ThemeChoice::Dark,
            accent: Accent::Oxide,
            accent_from_art: true,
            volume: (u16::MAX as u32 * 70 / 100) as u16,
            sidebar_visible: true,
            sidebar_collapsed: false,
            sidebar_grid: false,
            sidebar_width: 280.0,
            lyrics_width: 360.0,
            queue_width: 360.0,
            now_playing_width: 340.0,
            search_history: Vec::new(),
            show_shortcut_hints: true,
            web_client_id: None,
            local_playlists: Vec::new(),
            proxy_mode: ProxyMode::System,
            proxy_host: String::new(),
            proxy_port: String::new(),
            proxy_username: String::new(),
            playback_authorized: false,
            keep_playing_in_background: true,
            check_for_updates: true,
            discord_presence: false,
            pinned_contexts: Vec::new(),
            playback_backend: PlaybackBackend::Spotify,
            alternate_playback_mode: AlternatePlaybackMode::default(),
            piped_api_base: String::new(),
            ytdlp_path: String::new(),
            alternate_min_score: default_alternate_min_score(),
            alternate_skip_on_miss: true,
            sidebar_order: Vec::new(),
            zoom: 1.0,
            winamp_window: false,
            skin: None,
            skin_scale: None,
            winamp_on_top: false,
            vis: VisMode::default(),
            playlist_open: false,
            playlist_height: 174,
            eq_open: false,
            eq_on: false,
            eq_preamp_db: 0.0,
            eq_bands_db: [0.0; 10],
            balance: 0.0,
            mono: false,
            playlist_shaded: false,
            winamp_shaded: false,
            compact_library: false,
            compact_tracks: false,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        let mut settings = match std::fs::read_to_string(path) {
            Ok(text) => {
                // Windows editors can prefix UTF-8 JSON with a byte order mark.
                let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
                serde_json::from_str(text).unwrap_or_else(|error| {
                    log::warn!("settings at {} are unreadable: {error}", path.display());
                    keep_unreadable_copy(path);
                    Self::salvage(text)
                })
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                log::warn!("settings at {} are unreadable: {error}", path.display());
                keep_unreadable_copy(path);
                Self::default()
            }
        };
        settings.sanitize();
        settings
    }

    fn salvage(text: &str) -> Self {
        let Ok(serde_json::Value::Object(found)) = serde_json::from_str(text) else {
            return Self::default();
        };
        let Ok(mut kept) = serde_json::to_value(Self::default()) else {
            return Self::default();
        };
        for (key, value) in found {
            let Some(fields) = kept.as_object_mut() else {
                break;
            };
            let previous = fields.insert(key.clone(), value);
            if Self::deserialize(&kept).is_ok() {
                continue;
            }
            log::warn!("settings field {key} had an unusable value; its default is used");
            if let Some(fields) = kept.as_object_mut() {
                match previous {
                    Some(previous) => fields.insert(key, previous),
                    None => fields.remove(&key),
                };
            }
        }
        Self::deserialize(&kept).unwrap_or_default()
    }

    fn sanitize(&mut self) {
        if !self.alternate_min_score.is_finite() {
            self.alternate_min_score = default_alternate_min_score();
        }
        self.alternate_min_score = self.alternate_min_score.clamp(0.2, 0.95);
        self.piped_api_base = self.piped_api_base.trim().to_string();
        self.ytdlp_path = self.ytdlp_path.trim().to_string();
    }

    pub fn save(&self, path: &Path) {
        if let Err(error) = self.try_save(path) {
            log::warn!("unable to save settings to {}: {error}", path.display());
        }
    }

    pub(crate) fn try_save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        replace_file(path, &text)
    }

    pub fn platform_backend(&self) -> Option<String> {
        self.audio_backend.clone().or_else(|| {
            if cfg!(target_os = "linux") {
                Some("pulseaudio".to_string())
            } else {
                None
            }
        })
    }

    pub fn remember_search(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.search_history.retain(|entry| entry != query);
        self.search_history.insert(0, query.to_string());
        self.search_history.truncate(12);
    }
}

#[cfg(test)]
mod tests {
    use super::Settings;

    #[test]
    fn older_settings_keep_the_sidebar_visible() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.sidebar_visible);
    }

    #[test]
    fn a_fresh_install_opens_the_full_window_not_the_mini_player() {
        // The Winamp mini player is opt-in: it appears only when the
        // settings explicitly say so, never by default or by migration.
        let fresh = Settings::default();
        assert!(!fresh.winamp_window);
        let legacy_without_the_field: Settings =
            serde_json::from_str(r#"{"device_name":"Desk"}"#).unwrap();
        assert!(!legacy_without_the_field.winamp_window);
    }

    #[test]
    fn older_settings_keep_the_winamp_window_closed_and_the_built_in_skin() {
        let settings: Settings = serde_json::from_str(r#"{"zoom": 1.2}"#).unwrap();
        assert!(!settings.winamp_window);
        assert_eq!(settings.skin, None);
        assert_eq!(settings.skin_scale, None);
        assert!(!settings.winamp_on_top);
        assert_eq!(settings.vis, super::VisMode::Bars);
        assert!(!settings.playlist_open);
        assert_eq!(settings.playlist_height, 174);
        assert!(!settings.eq_on);
        assert_eq!(settings.eq_bands_db, [0.0; 10]);
        assert_eq!(settings.balance, 0.0);
        assert!(!settings.mono);
        assert!(!settings.playlist_shaded);
        assert!(!settings.winamp_shaded);
        assert!(!settings.compact_library);
        assert!(!settings.compact_tracks);
    }

    #[test]
    fn compact_rows_round_trip() {
        let settings = Settings {
            compact_library: true,
            compact_tracks: true,
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert!(restored.compact_library);
        assert!(restored.compact_tracks);
    }

    #[test]
    fn the_visualiser_cycles_bars_scope_off() {
        use super::VisMode;
        assert_eq!(VisMode::Bars.next(), VisMode::Scope);
        assert_eq!(VisMode::Scope.next(), VisMode::Off);
        assert_eq!(VisMode::Off.next(), VisMode::Bars);
        let settings: Settings = serde_json::from_str(r#"{"vis": "scope"}"#).unwrap();
        assert_eq!(settings.vis, VisMode::Scope);
    }

    #[test]
    fn a_chosen_skin_round_trips() {
        let settings = Settings {
            winamp_window: true,
            skin: Some("Zaxon.wsz".into()),
            skin_scale: Some(3),
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, settings);
    }

    #[test]
    fn older_settings_keep_the_oxide_accent_and_green_stays_when_chosen() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.accent, super::Accent::Oxide);
        assert!(!settings.sidebar_grid);
        let green: Settings =
            serde_json::from_str(r#"{"accent": "green", "sidebar_grid": true}"#).unwrap();
        assert_eq!(green.accent, super::Accent::Green);
        assert!(green.sidebar_grid);
        let json = serde_json::to_string(&green).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.accent, super::Accent::Green);
    }

    #[test]
    fn older_settings_open_the_library_out_not_as_a_rail() {
        let settings: Settings = serde_json::from_str(r#"{"sidebar_width": 250.0}"#).unwrap();
        assert!(!settings.sidebar_collapsed);
        assert_eq!(settings.sidebar_width, 250.0);
        assert_eq!(settings.now_playing_width, 340.0);
        let collapsed = Settings {
            sidebar_collapsed: true,
            now_playing_width: 400.0,
            ..Settings::default()
        };
        let json = serde_json::to_string(&collapsed).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert!(restored.sidebar_collapsed);
        assert_eq!(restored.now_playing_width, 400.0);
    }

    #[test]
    fn hidden_sidebar_round_trips() {
        let settings = Settings {
            sidebar_visible: false,
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert!(!restored.sidebar_visible);
    }
}

/// Restorable UI session: what was open when the app last closed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    pub last_page: Option<String>,
    /// Context URIs most recently played, newest first.
    pub recent_contexts: Vec<String>,
    /// What was playing when the app closed, to resume from a cold start.
    pub last_context: Option<String>,
    pub last_track: Option<String>,
    pub last_position_ms: u32,
    /// Whether the listener had shuffle on, a mode that outlives contexts.
    pub shuffle_on: bool,
    pub repeat: String,
    /// Each table's chosen sort, by encoded page, restored at start.
    pub sorts: Vec<(String, crate::model::TableSort)>,
    /// Last window inner size, to restore on next launch.
    pub window_size: Option<[f32; 2]>,
    /// Last window outer position, to restore on next launch.
    pub window_pos: Option<[f32; 2]>,
    /// Whether the queue panel was open.
    pub queue_open: Option<bool>,
    /// Whether the Now Playing view was open.
    pub now_playing_open: Option<bool>,
    /// Last outer position of the Winamp window.
    pub winamp_pos: Option<[f32; 2]>,
}

impl SessionState {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(text) = serde_json::to_string(self)
            && let Err(error) = replace_file(path, &text)
        {
            log::warn!("unable to save the session to {}: {error}", path.display());
        }
    }
}

fn replace_file(path: &Path, text: &str) -> std::io::Result<()> {
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, path))
}

fn keep_unreadable_copy(path: &Path) {
    if let Err(error) = std::fs::copy(path, path.with_extension("json.bad")) {
        log::warn!("couldn't keep a copy of {}: {error}", path.display());
    }
}

#[cfg(test)]
mod alternate_settings_tests {
    use super::*;

    #[test]
    fn old_settings_json_defaults_to_spotify_connect() {
        let parsed: Settings =
            serde_json::from_str(r#"{"device_name":"Desk","bitrate":160}"#).unwrap();
        assert_eq!(parsed.playback_backend, PlaybackBackend::Spotify);
        assert!(parsed.piped_api_base.is_empty());
        assert!(parsed.ytdlp_path.is_empty());
        assert!((parsed.alternate_min_score - 0.55).abs() < f32::EPSILON);
        assert!(parsed.alternate_skip_on_miss);
        assert_eq!(parsed.device_name, "Desk");
        assert_eq!(parsed.bitrate, 160);
    }

    #[test]
    fn default_settings_are_spotify_connect() {
        let settings = Settings::default();
        assert_eq!(settings.playback_backend, PlaybackBackend::Spotify);
        assert!((settings.alternate_min_score - 0.55).abs() < f32::EPSILON);
        assert!(settings.alternate_skip_on_miss);
    }

    #[test]
    fn alternate_backend_round_trips() {
        let settings = Settings {
            playback_backend: PlaybackBackend::Alternate,
            piped_api_base: "https://piped.example".into(),
            alternate_min_score: 0.7,
            alternate_skip_on_miss: false,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        let parsed: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.playback_backend, PlaybackBackend::Alternate);
        assert_eq!(parsed.piped_api_base, "https://piped.example");
        assert!((parsed.alternate_min_score - 0.7).abs() < f32::EPSILON);
        assert!(!parsed.alternate_skip_on_miss);
    }
    #[test]
    fn bom_settings_preserve_preferences_on_load_and_save() {
        let dir = std::env::temp_dir().join(format!("oxidify-settings-bom-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            "\u{feff}{\"volume\":12345,\"device_name\":\"My speaker\"}",
        )
        .unwrap();
        let settings = Settings::load(&path);
        assert_eq!(settings.volume, 12345);
        assert_eq!(settings.device_name, "My speaker");
        settings.save(&path);
        assert_eq!(Settings::load(&path).volume, 12345);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::*;

    fn manual(mode: ProxyMode, host: &str, port: &str, user: &str) -> Settings {
        Settings {
            proxy_mode: mode,
            proxy_host: host.into(),
            proxy_port: port.into(),
            proxy_username: user.into(),
            ..Settings::default()
        }
    }

    #[test]
    fn a_manual_proxy_becomes_a_typed_address() {
        let settings = manual(ProxyMode::Http, "proxy.example.com", "3128", "");
        assert_eq!(
            manual_proxy_address(&settings).as_deref(),
            Ok("http://proxy.example.com:3128")
        );
        let socks = manual(ProxyMode::Socks5, "10.0.0.2", "1080", "");
        assert_eq!(
            manual_proxy_address(&socks).as_deref(),
            Ok("socks5://10.0.0.2:1080")
        );
    }

    #[test]
    fn a_manual_proxy_rejects_half_an_address() {
        for (host, port) in [("", "3128"), ("host", ""), ("host", "0"), ("host", "nope")] {
            let settings = manual(ProxyMode::Http, host, port, "");
            assert!(manual_proxy_address(&settings).is_err(), "{host}:{port}");
        }
        let sneaky = manual(ProxyMode::Http, "user@host", "3128", "");
        assert!(manual_proxy_address(&sneaky).is_err());
    }

    #[test]
    fn a_proxy_sign_in_rides_only_with_the_web_api_client() {
        let settings = manual(ProxyMode::Http, "proxy.example.com", "3128", "jane");
        match resolve_proxy(&settings, "s3cret").expect("resolved") {
            ProxySetting::Manual {
                address,
                username,
                password,
            } => {
                assert_eq!(address, "http://proxy.example.com:3128");
                assert_eq!(username, "jane");
                assert_eq!(password, "s3cret");
            }
            other => panic!("{other:?}"),
        }
        let anonymous = manual(ProxyMode::Http, "proxy.example.com", "3128", "");
        match resolve_proxy(&anonymous, "s3cret").expect("resolved") {
            ProxySetting::Manual { password, .. } => assert!(password.is_empty()),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn off_and_system_need_no_proxy_detail() {
        assert_eq!(
            resolve_proxy(&manual(ProxyMode::Off, "h", "1", ""), "x").expect("ok"),
            ProxySetting::Off
        );
        assert_eq!(
            resolve_proxy(&manual(ProxyMode::System, "h", "1", ""), "x").expect("ok"),
            ProxySetting::System
        );
    }

    #[test]
    fn older_settings_files_without_a_proxy_stay_on_system() {
        let settings: Settings = serde_json::from_str("{}").expect("parsed");
        assert_eq!(settings.proxy_mode, ProxyMode::System);
    }

    #[test]
    fn the_settings_file_never_carries_a_proxy_password() {
        let settings = manual(ProxyMode::Http, "proxy.example.com", "3128", "jane");
        let json = serde_json::to_string(&settings).expect("serialized");
        assert!(json.contains("jane"));
        assert!(!json.contains("s3cret"));
    }
}
