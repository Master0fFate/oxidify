//! An authenticated, rate-limited transport for the Spotify Web API.
//!
//! The client is deliberately small: a handful of typed calls over one
//! `request` helper that injects the bearer token, bounds concurrency,
//! honours `Retry-After`, and maps error bodies to messages a person can
//! read. The gateway supplies capability differences before dispatch.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::Semaphore;

use super::ApiSource;
use super::models::*;

const BASE_URL: &str = "https://api.spotify.com/v1";
const MAX_IN_FLIGHT: usize = 6;
const RATE_LIMIT_RETRIES: u32 = 3;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);
const QUOTA_COOLDOWN: Duration = Duration::from_secs(5 * 60);
const QUEUE_WRITE_RETRIES: u32 = 2;
const QUEUE_WRITE_RETRY_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, Error)]
pub enum ApiError {
    #[error("not signed in")]
    NotSignedIn,
    #[error("{message}")]
    Status { status: u16, message: String },
    #[error("Spotify is rate limiting requests; try again in a moment")]
    RateLimited,
    #[error("Spotify's Development Mode quota is exhausted; try again after the quota resets")]
    QuotaExhausted,
    #[error("your Spotify sign-in expired; please sign in again")]
    SignInExpired {
        api_source: ApiSource,
        generation: u64,
    },
    #[error("network error: {0}")]
    Network(String),
    #[error("unexpected response from Spotify: {0}")]
    Decode(String),
    #[error("This is not a valid Spotify playlist ID.")]
    InvalidPlaylistId,
    #[error("This playlist has more than {max} songs. Choose a smaller playlist.")]
    PlaylistImportTooLarge { max: usize },
    #[error("Spotify access changed while loading this playlist. Try importing it again.")]
    PlaylistImportInterrupted,
}

impl ApiError {
    pub fn status(&self) -> Option<u16> {
        match self {
            Self::Status { status, .. } => Some(*status),
            _ => None,
        }
    }
    /// Player endpoints answer this when the account cannot use Spotify Connect.
    pub fn is_premium_required(&self) -> bool {
        match self {
            Self::Status { status, message } if *status == 403 => {
                let lower = message.to_ascii_lowercase();
                lower.contains("premium")
            }
            _ => false,
        }
    }

    fn is_gone(&self) -> bool {
        matches!(self.status(), Some(404) | Some(410) | Some(405) | Some(400))
    }
}

impl From<reqwest::Error> for ApiError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_decode() {
            Self::Decode(error.to_string())
        } else {
            Self::Network(error.to_string())
        }
    }
}

pub type Result<T> = std::result::Result<T, ApiError>;

/// Whether an answer from the single library endpoint means the classic
/// endpoints should be used instead: it is refused, missing or unsupported
/// for this app or account, rather than rate limited or signed out.
fn prefers_classic_library(error: &ApiError) -> bool {
    matches!(
        error,
        ApiError::Status { status, .. } if matches!(status, 400 | 403 | 404 | 405 | 410 | 501)
    )
}

/// One classic library request: the ids of one kind for its endpoint, or a
/// playlist's own follow endpoint.
#[derive(Debug, PartialEq, Eq)]
enum ClassicTarget {
    Ids {
        path: &'static str,
        kind: Option<&'static str>,
        ids: Vec<String>,
    },
    PlaylistFollow(String),
}

/// The classic endpoint for a uri kind: its path and, for artists, the
/// `type` the following endpoint wants.
fn classic_library_path(kind: &str) -> Option<(&'static str, Option<&'static str>)> {
    match kind {
        "track" => Some(("/me/tracks", None)),
        "album" => Some(("/me/albums", None)),
        "show" => Some(("/me/shows", None)),
        "episode" => Some(("/me/episodes", None)),
        "artist" => Some(("/me/following", Some("artist"))),
        _ => None,
    }
}

/// Groups uris by the classic endpoint that writes them, in the order the
/// kinds first appear; a kind no classic endpoint takes is an error.
fn classic_library_targets(uris: &[String]) -> Result<Vec<ClassicTarget>> {
    let mut targets: Vec<ClassicTarget> = Vec::new();
    for uri in uris {
        let kind = crate::util::uri_kind(uri).unwrap_or_default();
        let id = crate::util::uri_id(uri).ok_or_else(|| ApiError::Status {
            status: 400,
            message: format!("not a Spotify uri: {uri}"),
        })?;
        if kind == "playlist" {
            targets.push(ClassicTarget::PlaylistFollow(id.to_string()));
            continue;
        }
        let (path, kind) = classic_library_path(kind).ok_or_else(|| ApiError::Status {
            status: 400,
            message: format!("nothing in the library takes {uri}"),
        })?;
        match targets
            .iter_mut()
            .find(|target| matches!(target, ClassicTarget::Ids { path: held, .. } if *held == path))
        {
            Some(ClassicTarget::Ids { ids, .. }) => ids.push(id.to_string()),
            _ => targets.push(ClassicTarget::Ids {
                path,
                kind,
                ids: vec![id.to_string()],
            }),
        }
    }
    Ok(targets)
}

/// Groups uris by the classic endpoint that checks them, with where each
/// answer goes in the list asked for. Playlists have no classic check an
/// app can make for its listener, so a batch of them is refused and the
/// library list stays the source of truth.
#[allow(clippy::type_complexity)]
fn classic_contains_groups(
    uris: &[String],
) -> Result<Vec<(&'static str, Option<&'static str>, Vec<usize>)>> {
    let mut groups: Vec<(&'static str, Option<&'static str>, Vec<usize>)> = Vec::new();
    for (index, uri) in uris.iter().enumerate() {
        let kind = crate::util::uri_kind(uri).unwrap_or_default();
        let (path, kind) = classic_library_path(kind).ok_or_else(|| ApiError::Status {
            status: 400,
            message: format!("nothing in the library can be checked for {uri}"),
        })?;
        let path: &'static str = match path {
            "/me/tracks" => "/me/tracks/contains",
            "/me/albums" => "/me/albums/contains",
            "/me/shows" => "/me/shows/contains",
            "/me/episodes" => "/me/episodes/contains",
            _ => "/me/following/contains",
        };
        match groups.iter_mut().find(|(held, _, _)| *held == path) {
            Some((_, _, indices)) => indices.push(index),
            None => groups.push((path, kind, vec![index])),
        }
    }
    Ok(groups)
}

fn is_quota_exhausted(body: &str) -> bool {
    serde_json::from_str::<ApiErrorBody>(body)
        .ok()
        .and_then(|body| body.error.reason)
        .is_some_and(|reason| reason == "QUOTA_EXCEEDED")
}

fn logged_path(path: &str) -> &str {
    let path = path.strip_prefix(BASE_URL).unwrap_or(path);
    path.split('?').next().unwrap_or_default()
}

/// Where bearer tokens come from.
///
/// The Web API is driven by a registered application's PKCE grant, refreshed
/// on demand and persisted so the browser is needed once per machine. Tokens
/// minted for Spotify's own desktop client are throttled on the Web API, so
/// they are never used here. `Fixed` exists only for tests.
#[derive(Clone)]
pub enum TokenProvider {
    Web(std::sync::Arc<WebTokens>),
}

impl TokenProvider {
    pub(super) fn bind(
        self,
        generation: Arc<GrantGeneration>,
        mine: u64,
        epoch: Option<Arc<SessionEpoch>>,
    ) -> Self {
        let Self::Web(tokens) = self;
        Self::Web(Arc::new(WebTokens {
            http: tokens.http.clone(),
            token: Arc::clone(&tokens.token),
            persist_refresh: Arc::clone(&tokens.persist_refresh),
            path: tokens.path.clone(),
            source: tokens.source,
            generation,
            mine,
            epoch: epoch.map(|epoch| {
                let mine = epoch.current.load(Ordering::SeqCst);
                (epoch, mine)
            }),
        }))
    }

    fn ensure_current(&self) -> Result<()> {
        let Self::Web(tokens) = self;
        tokens.ensure_current()
    }

    async fn access_token(&self) -> Result<String> {
        match self {
            Self::Web(tokens) => tokens.access_token(None).await,
        }
    }

    async fn invalidate(&self, rejected: &str) -> Result<()> {
        let Self::Web(tokens) = self;
        tokens.access_token(Some(rejected)).await.map(|_| ())
    }
}

#[derive(Default)]
pub struct SessionEpoch {
    pub(crate) current: AtomicU64,
    pub(crate) publication: Mutex<()>,
}

#[derive(Default)]
pub struct GrantGeneration {
    pub(super) value: AtomicU64,
    pub(super) publication: Mutex<()>,
}

/// The Web API grant, refreshed and persisted as it ages.
pub struct WebTokens {
    http: reqwest::Client,
    token: Arc<tokio::sync::Mutex<crate::auth::StoredToken>>,
    persist_refresh: Arc<AtomicBool>,
    path: std::path::PathBuf,
    source: ApiSource,
    generation: Arc<GrantGeneration>,
    mine: u64,
    epoch: Option<(Arc<SessionEpoch>, u64)>,
}

impl WebTokens {
    pub fn new(
        http: reqwest::Client,
        token: crate::auth::StoredToken,
        path: std::path::PathBuf,
        source: ApiSource,
        generation: Arc<GrantGeneration>,
    ) -> std::sync::Arc<Self> {
        let mine = generation.value.load(Ordering::SeqCst);
        std::sync::Arc::new(Self {
            http,
            token: Arc::new(tokio::sync::Mutex::new(token)),
            persist_refresh: Arc::new(AtomicBool::new(true)),
            path,
            source,
            generation,
            mine,
            epoch: None,
        })
    }

    pub(crate) fn defer_persistence(&self) {
        self.persist_refresh.store(false, Ordering::Relaxed);
    }

    pub(crate) fn enable_persistence(&self) {
        self.persist_refresh.store(true, Ordering::Relaxed);
    }

    pub(crate) async fn verified_snapshot(&self, account: &str) -> crate::auth::StoredToken {
        let mut token = self.token.lock().await;
        if self.source == ApiSource::Personal && token.verified_account.is_none() {
            token.verified_account = Some(account.to_owned());
        }
        token.clone()
    }

    fn ensure_current(&self) -> Result<()> {
        if self.generation.value.load(Ordering::SeqCst) == self.mine
            && self
                .epoch
                .as_ref()
                .is_none_or(|(epoch, mine)| epoch.current.load(Ordering::SeqCst) == *mine)
        {
            Ok(())
        } else {
            Err(ApiError::NotSignedIn)
        }
    }

    /// A valid access token, refreshing first when it is close to expiry or
    /// when `rejected` is still the current token after a 401.
    async fn access_token(&self, rejected: Option<&str>) -> Result<String> {
        self.ensure_current()?;
        let mut guard = self.token.lock().await;
        self.ensure_current()?;
        let force = rejected.is_some_and(|rejected| guard.access_token == rejected);
        if force || guard.needs_refresh() {
            let client_id = guard.client_id.clone();
            let refresh_token = guard.refresh_token.clone();
            match crate::auth::refresh(&self.http, &client_id, &refresh_token).await {
                Ok(response) => match crate::auth::StoredToken::from_response(
                    &client_id,
                    response,
                    Some(&refresh_token),
                ) {
                    Ok(mut updated) => {
                        updated.verified_account.clone_from(&guard.verified_account);
                        if updated.scope.is_empty() {
                            updated.scope.clone_from(&guard.scope);
                        }
                        let _epoch_publication = self.epoch.as_ref().map(|(epoch, _)| {
                            epoch
                                .publication
                                .lock()
                                .unwrap_or_else(|lock| lock.into_inner())
                        });
                        let _publication = self
                            .generation
                            .publication
                            .lock()
                            .unwrap_or_else(|lock| lock.into_inner());
                        self.ensure_current()?;
                        if self.persist_refresh.load(Ordering::Relaxed)
                            && let Err(error) = updated.save(&self.path)
                        {
                            log::warn!("unable to save the refreshed Spotify sign-in: {error}");
                        }
                        *guard = updated;
                    }
                    Err(error) => {
                        log::warn!("token refresh returned an unusable response: {error}")
                    }
                },
                Err(crate::auth::TokenEndpointError::Rejected { .. }) => {
                    self.ensure_current()?;
                    return Err(ApiError::SignInExpired {
                        api_source: self.source,
                        generation: self.mine,
                    });
                }
                Err(crate::auth::TokenEndpointError::Unreachable(detail)) => {
                    if force || guard.expired() {
                        return Err(ApiError::Network(detail));
                    }
                    log::warn!("token refresh failed, using the current token: {detail}");
                }
            }
        }
        self.ensure_current()?;
        Ok(guard.access_token.clone())
    }
}

/// What to start playing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayRequest {
    pub context_uri: Option<String>,
    pub uris: Vec<String>,
    pub offset_uri: Option<String>,
    pub offset_position: Option<u32>,
    pub position_ms: u32,
}

impl PlayRequest {
    pub fn context(uri: impl Into<String>) -> Self {
        Self {
            context_uri: Some(uri.into()),
            ..Self::default()
        }
    }

    pub fn tracks(uris: Vec<String>) -> Self {
        Self {
            uris,
            ..Self::default()
        }
    }

    pub fn starting_at_uri(mut self, uri: impl Into<String>) -> Self {
        self.offset_uri = Some(uri.into());
        self
    }

    pub fn starting_at_index(mut self, index: u32) -> Self {
        self.offset_position = Some(index);
        self
    }

    fn body(&self) -> Value {
        let mut body = serde_json::Map::new();
        // The Web API plays a lone track or episode only as `uris`; as a
        // `context_uri` it answers 400 "Non supported context uri". (librespot
        // takes a track as a context, so local playback keeps that form.)
        let single_item = self
            .context_uri
            .as_deref()
            .filter(|uri| matches!(crate::util::uri_kind(uri), Some("track" | "episode")))
            // A resume can name a later song than the context's (autoplay moved
            // on): the named song is the one to play.
            .map(|context| self.offset_uri.as_deref().unwrap_or(context));
        if let Some(item) = single_item {
            body.insert("uris".into(), json!([item]));
        } else if let Some(context) = &self.context_uri {
            body.insert("context_uri".into(), json!(context));
        } else if !self.uris.is_empty() {
            body.insert("uris".into(), json!(self.uris));
        }
        // A single item is the start: an offset naming it adds nothing.
        let offset = single_item.is_none();
        if let Some(uri) = self.offset_uri.as_ref().filter(|_| offset) {
            body.insert("offset".into(), json!({ "uri": uri }));
        } else if let Some(position) = self.offset_position.filter(|_| offset) {
            body.insert("offset".into(), json!({ "position": position }));
        }
        if self.position_ms > 0 {
            body.insert("position_ms".into(), json!(self.position_ms));
        }
        Value::Object(body)
    }
}

/// Live view of the client's traffic, shared with the interface so it can
/// show that the app is talking to Spotify rather than being slow itself.
pub struct NetActivity {
    started_at: Instant,
    in_flight: AtomicUsize,
    /// Milliseconds since `started_at` when the oldest current burst began.
    busy_since_ms: AtomicU64,
}

impl Default for NetActivity {
    fn default() -> Self {
        Self {
            started_at: Instant::now(),
            in_flight: AtomicUsize::new(0),
            busy_since_ms: AtomicU64::new(0),
        }
    }
}

impl NetActivity {
    fn now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    fn begin(&self) {
        if self.in_flight.fetch_add(1, Ordering::SeqCst) == 0 {
            self.busy_since_ms.store(self.now_ms(), Ordering::SeqCst);
        }
    }

    fn end(&self) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    /// Requests have been in flight continuously for at least `for_at_least`.
    pub fn busy(&self, for_at_least: Duration) -> bool {
        self.in_flight.load(Ordering::SeqCst) > 0
            && self
                .now_ms()
                .saturating_sub(self.busy_since_ms.load(Ordering::SeqCst))
                >= for_at_least.as_millis() as u64
    }
}

/// Decrements the in-flight count even if the request future is dropped.
struct ActivityGuard<'a>(&'a NetActivity);

impl Drop for ActivityGuard<'_> {
    fn drop(&mut self) {
        self.0.end();
    }
}

pub struct ApiClient {
    http: reqwest::Client,
    tokens: Mutex<Option<TokenProvider>>,
    limiter: Semaphore,
    queue_writes: tokio::sync::Mutex<()>,
    cooldown_until: tokio::sync::Mutex<Instant>,
    quota_until: tokio::sync::Mutex<Instant>,
    search_limit: u32,
    artist_albums_limit: u32,
    source: ApiSource,
    activity: Arc<NetActivity>,
    /// The single library endpoint refused this app or account once, so
    /// library writes and checks go to the classic endpoint of each kind.
    classic_library: AtomicBool,
    base_url: Option<String>,
}

impl ApiClient {
    pub fn new(
        http: reqwest::Client,
        activity: Arc<NetActivity>,
        search_limit: u32,
        artist_albums_limit: u32,
        source: ApiSource,
    ) -> Self {
        Self {
            http,
            tokens: Mutex::new(None),
            limiter: Semaphore::new(MAX_IN_FLIGHT),
            queue_writes: tokio::sync::Mutex::new(()),
            cooldown_until: tokio::sync::Mutex::new(Instant::now()),
            quota_until: tokio::sync::Mutex::new(Instant::now()),
            classic_library: AtomicBool::new(false),
            search_limit,
            artist_albums_limit,
            source,
            activity,
            base_url: None,
        }
    }

    pub fn is_current(&self) -> bool {
        self.provider()
            .is_ok_and(|provider| provider.ensure_current().is_ok())
    }

    pub fn identity(&self) -> Option<(ApiSource, u64)> {
        let TokenProvider::Web(tokens) = self.provider().ok()?;
        Some((self.source, tokens.mine))
    }

    pub fn set_token_provider(&self, provider: Option<TokenProvider>) {
        *self.tokens.lock().unwrap_or_else(|p| p.into_inner()) = provider;
    }

    fn provider(&self) -> Result<TokenProvider> {
        self.tokens
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .ok_or(ApiError::NotSignedIn)
    }

    async fn wait_for_cooldown(&self) -> Result<()> {
        loop {
            let until = *self.cooldown_until.lock().await;
            let Some(wait) = until.checked_duration_since(Instant::now()) else {
                return Ok(());
            };
            if wait > MAX_RETRY_AFTER {
                return Err(if *self.quota_until.lock().await > Instant::now() {
                    ApiError::QuotaExhausted
                } else {
                    ApiError::RateLimited
                });
            }
            tokio::time::sleep(wait).await;
        }
    }

    async fn cooling_down(&self) -> bool {
        *self.cooldown_until.lock().await > Instant::now()
    }

    async fn extend_cooldown(&self, wait: Duration) {
        let mut until = self.cooldown_until.lock().await;
        *until = (*until).max(Instant::now() + wait);
    }

    // ---- transport -------------------------------------------------------

    async fn send(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<String> {
        let url = if path.starts_with("http") {
            path.to_string()
        } else {
            let base = self.base_url.as_deref().unwrap_or(BASE_URL);
            format!("{base}{path}")
        };
        let provider = self.provider()?;
        let started = Instant::now();

        let mut attempt = 0;
        loop {
            attempt += 1;
            let permit = loop {
                self.wait_for_cooldown().await?;
                let permit = self
                    .limiter
                    .acquire()
                    .await
                    .map_err(|_| ApiError::NotSignedIn)?;
                if !self.cooling_down().await {
                    break permit;
                }
            };
            self.activity.begin();
            let activity = ActivityGuard(&self.activity);
            let token = provider.access_token().await?;
            let mut request = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(&token)
                .query(query);
            if let Some(body) = body {
                request = request.json(body);
            } else if matches!(method, Method::PUT | Method::POST | Method::DELETE) {
                request = request.header(reqwest::header::CONTENT_LENGTH, "0");
            }
            provider.ensure_current()?;
            let response = request.send().await?;
            let status = response.status();

            if status == StatusCode::UNAUTHORIZED && attempt == 1 {
                drop(activity);
                drop(permit);
                provider.invalidate(&token).await?;
                continue;
            }
            if status == StatusCode::TOO_MANY_REQUESTS {
                let retry_after = response
                    .headers()
                    .get(reqwest::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| value.parse::<u64>().ok())
                    .map(Duration::from_secs);
                let text = response.text().await.unwrap_or_default();
                let quota = is_quota_exhausted(&text);
                let wait = match (retry_after, quota) {
                    (Some(wait), _) => wait,
                    (None, true) => QUOTA_COOLDOWN,
                    (None, false) => Duration::from_secs(1),
                };
                log::warn!("Spotify rate limit source={} wait={wait:?}", self.source);
                log::info!(
                    "Spotify cooldown source={} duration_ms={}",
                    self.source,
                    wait.as_millis()
                );
                if quota {
                    let mut until = self.quota_until.lock().await;
                    *until = (*until).max(Instant::now() + wait);
                }
                self.extend_cooldown(wait).await;
                drop(activity);
                drop(permit);
                if quota {
                    return Err(ApiError::QuotaExhausted);
                }
                if attempt > RATE_LIMIT_RETRIES || wait > MAX_RETRY_AFTER {
                    return Err(ApiError::RateLimited);
                }
                continue;
            }
            if status.is_server_error() && method == Method::GET && attempt == 1 {
                drop(activity);
                drop(permit);
                tokio::time::sleep(Duration::from_millis(800)).await;
                continue;
            }
            let text = response.text().await?;
            log::debug!(
                "Spotify request source={} method={} path={} status={} duration_ms={}",
                self.source,
                method,
                logged_path(path),
                status.as_u16(),
                started.elapsed().as_millis()
            );
            if status.is_success() {
                return Ok(text);
            }
            let message = serde_json::from_str::<ApiErrorBody>(&text)
                .ok()
                .map(|body| body.error.message)
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| {
                    status
                        .canonical_reason()
                        .unwrap_or("request failed")
                        .to_string()
                });
            return Err(ApiError::Status {
                status: status.as_u16(),
                message,
            });
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> Result<T> {
        let text = self.send(Method::GET, path, query, None).await?;
        if text.trim().is_empty() {
            return serde_json::from_value(Value::Null)
                .map_err(|error| ApiError::Decode(error.to_string()));
        }
        serde_json::from_str(&text).map_err(|error| ApiError::Decode(error.to_string()))
    }

    async fn get_optional<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Option<T>> {
        // Spotify answers 204 with no body when nothing is playing.
        let text = self.send(Method::GET, path, query, None).await?;
        if text.trim().is_empty() || text.trim() == "null" {
            return Ok(None);
        }
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    /// Performs a change. The status decides success; the body is only
    /// consulted where a caller needs something from it, because Spotify's
    /// replies to player commands are not reliably JSON and contain nothing
    /// this client uses. Treating an unparseable body as failure told people
    /// their music had not started while it was already playing.
    async fn write(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Option<Value>> {
        let text = self.send(method, path, query, body).await?;
        if text.trim().is_empty() {
            return Ok(None);
        }
        match serde_json::from_str(&text) {
            Ok(value) => Ok(Some(value)),
            Err(error) => {
                log::debug!(
                    "Spotify write source={} returned a non-JSON success body: {error}",
                    self.source
                );
                Ok(None)
            }
        }
    }

    // ---- identity and player ---------------------------------------------

    pub async fn me(&self) -> Result<User> {
        self.get("/me", &[]).await
    }

    pub async fn devices(&self) -> Result<Vec<Device>> {
        let list: DeviceList = self.get("/me/player/devices", &[]).await?;
        Ok(list.devices)
    }

    pub async fn playback_state(&self) -> Result<Option<PlaybackState>> {
        self.get_optional(
            "/me/player",
            &[("additional_types", "track,episode".to_string())],
        )
        .await
    }

    pub async fn queue(&self) -> Result<Queue> {
        self.get("/me/player/queue", &[]).await
    }

    pub async fn recently_played(&self, limit: u32) -> Result<CursorPage<PlayHistory>> {
        self.get(
            "/me/player/recently-played",
            &[("limit", limit.to_string())],
        )
        .await
    }

    fn device_query(device_id: Option<&str>) -> Vec<(&'static str, String)> {
        device_id
            .map(|id| vec![("device_id", id.to_string())])
            .unwrap_or_default()
    }

    pub async fn play(&self, device_id: Option<&str>, request: Option<&PlayRequest>) -> Result<()> {
        let body = request.map(PlayRequest::body);
        self.write(
            Method::PUT,
            "/me/player/play",
            &Self::device_query(device_id),
            body.as_ref(),
        )
        .await?;
        Ok(())
    }

    pub async fn pause(&self, device_id: Option<&str>) -> Result<()> {
        self.write(
            Method::PUT,
            "/me/player/pause",
            &Self::device_query(device_id),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn next(&self, device_id: Option<&str>) -> Result<()> {
        self.write(
            Method::POST,
            "/me/player/next",
            &Self::device_query(device_id),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn previous(&self, device_id: Option<&str>) -> Result<()> {
        self.write(
            Method::POST,
            "/me/player/previous",
            &Self::device_query(device_id),
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn seek(&self, position_ms: u32, device_id: Option<&str>) -> Result<()> {
        let mut query = Self::device_query(device_id);
        query.push(("position_ms", position_ms.to_string()));
        self.write(Method::PUT, "/me/player/seek", &query, None)
            .await?;
        Ok(())
    }

    pub async fn set_volume(&self, percent: u8, device_id: Option<&str>) -> Result<()> {
        let mut query = Self::device_query(device_id);
        query.push(("volume_percent", percent.min(100).to_string()));
        self.write(Method::PUT, "/me/player/volume", &query, None)
            .await?;
        Ok(())
    }

    pub async fn set_shuffle(&self, state: bool, device_id: Option<&str>) -> Result<()> {
        let mut query = Self::device_query(device_id);
        query.push(("state", state.to_string()));
        self.write(Method::PUT, "/me/player/shuffle", &query, None)
            .await?;
        Ok(())
    }

    /// `state` is `off`, `context`, or `track`.
    pub async fn set_repeat(&self, state: &str, device_id: Option<&str>) -> Result<()> {
        let mut query = Self::device_query(device_id);
        query.push(("state", state.to_string()));
        self.write(Method::PUT, "/me/player/repeat", &query, None)
            .await?;
        Ok(())
    }

    pub async fn transfer(&self, device_id: &str, play: bool) -> Result<()> {
        let body = json!({ "device_ids": [device_id], "play": play });
        self.write(Method::PUT, "/me/player", &[], Some(&body))
            .await?;
        Ok(())
    }

    pub async fn add_to_queue(&self, uri: &str, device_id: Option<&str>) -> Result<()> {
        let _write = self.queue_writes.lock().await;
        self.append_to_queue(uri, device_id).await
    }

    pub async fn add_many_to_queue(&self, uris: &[String], device_id: Option<&str>) -> Result<()> {
        let _write = self.queue_writes.lock().await;
        for uri in uris {
            let mut waits = 0;
            loop {
                match self.append_to_queue(uri, device_id).await {
                    Ok(()) => break,
                    Err(ApiError::RateLimited) if waits < QUEUE_WRITE_RETRIES => {
                        waits += 1;
                        tokio::time::sleep(QUEUE_WRITE_RETRY_WAIT).await;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }

    async fn append_to_queue(&self, uri: &str, device_id: Option<&str>) -> Result<()> {
        let mut query = Self::device_query(device_id);
        query.push(("uri", uri.to_string()));
        self.write(Method::POST, "/me/player/queue", &query, None)
            .await?;
        Ok(())
    }

    // ---- playlists ---------------------------------------------------------

    pub async fn my_playlists(&self, offset: u32, limit: u32) -> Result<Page<Playlist>> {
        self.get(
            "/me/playlists",
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn playlist(&self, id: &str) -> Result<Playlist> {
        // Without `fields` the answer carries the first hundred songs too,
        // which the items pages fetch anyway: a long download for nothing.
        self.get(
            &format!("/playlists/{id}"),
            &[(
                "fields",
                "id,name,uri,description,images,owner,public,collaborative,snapshot_id,\
                 external_urls,tracks.total,items.total"
                    .to_string(),
            )],
        )
        .await
    }

    pub async fn playlist_items(
        &self,
        id: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Page<PlaylistItem>> {
        self.playlist_items_page(&format!("/playlists/{id}/items"), offset, limit)
            .await
    }

    async fn playlist_items_page<T: DeserializeOwned>(
        &self,
        path: &str,
        offset: u32,
        limit: u32,
    ) -> Result<T> {
        self.get(
            path,
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("additional_types", "track,episode".to_string()),
            ],
        )
        .await
    }

    pub async fn playlist_import_tracks(
        &self,
        id: &str,
        page_size: u32,
        max_tracks: usize,
    ) -> Result<Vec<Track>> {
        self.playlist_import_rows(
            &format!("/playlists/{id}/items"),
            page_size,
            max_tracks,
            None,
            false,
        )
        .await
        .map(|(tracks, _)| tracks)
    }

    pub async fn playlist_import_by_id(
        &self,
        id: &str,
        page_size: u32,
        max_tracks: usize,
        require_track_rows: bool,
    ) -> Result<ImportedPlaylist> {
        if !crate::local_playlists::valid_spotify_id(id) {
            return Err(ApiError::InvalidPlaylistId);
        }
        let before = self.playlist_import_metadata(id).await?;
        let contents = before.contents().ok_or_else(|| {
            if self.source == ApiSource::Personal {
                ApiError::Status {
                    status: 403,
                    message: "Spotify only lets personal apps read tracks in playlists you own or collaborate on.".into(),
                }
            } else {
                ApiError::Decode("Spotify did not return this playlist's track count.".into())
            }
        })?;
        let (endpoint, total) = contents;
        if total as usize > max_tracks {
            return Err(ApiError::PlaylistImportTooLarge { max: max_tracks });
        }
        let (tracks, skipped) = self
            .playlist_import_rows(
                &format!("/playlists/{id}/{endpoint}"),
                page_size,
                max_tracks,
                Some(total),
                require_track_rows,
            )
            .await?;
        let after = self.playlist_import_metadata(id).await?;
        if after.snapshot_id != before.snapshot_id
            || after.name != before.name
            || after.contents() != Some(contents)
        {
            return Err(ApiError::Decode(
                "the playlist changed while loading. Try again.".into(),
            ));
        }
        let cover_url = spotify_playlist_cover_from_api(&after.images);
        Ok(ImportedPlaylist {
            name: after.name,
            tracks,
            skipped,
            cover_url,
        })
    }

    async fn playlist_import_metadata(&self, id: &str) -> Result<PlaylistImportMetadata> {
        let metadata: PlaylistImportMetadata = self
            .get(
                &format!("/playlists/{id}"),
                &[(
                    "fields",
                    "id,name,snapshot_id,images,items.total,tracks.total".into(),
                )],
            )
            .await?;
        if metadata.id != id
            || metadata.name.trim().is_empty()
            || metadata.snapshot_id.trim().is_empty()
        {
            return Err(ApiError::Decode("invalid playlist metadata".into()));
        }
        Ok(metadata)
    }

    async fn playlist_import_rows(
        &self,
        path: &str,
        page_size: u32,
        max_tracks: usize,
        expected_total: Option<u32>,
        require_track_rows: bool,
    ) -> Result<(Vec<Track>, usize)> {
        let mut offset = 0;
        let mut tracks = Vec::new();
        let mut total = expected_total;
        loop {
            let page: PlaylistImportPage =
                self.playlist_items_page(path, offset, page_size).await?;
            if total.is_some_and(|total| total != page.total) {
                return Err(ApiError::Decode(
                    "the playlist changed while loading. Try again.".into(),
                ));
            }
            total = Some(page.total);
            let count = page.items.len() as u32;
            let remaining = page.total.saturating_sub(offset);
            let has_more = page.next.is_some();
            if page.offset != offset
                || page.limit == 0
                || (expected_total.is_some() && page.limit > page_size)
                || count != remaining.min(page.limit)
                || has_more != (count < remaining)
            {
                return Err(ApiError::Decode(
                    "the playlist could not be loaded completely. Try again.".into(),
                ));
            }
            for row in page.items {
                let playable = match row {
                    Some(row) if row.is_local => continue,
                    Some(row) => row.item.or(row.track),
                    None => None,
                };
                let track = match playable {
                    Some(PlayableItem::Track(track)) if !track.is_local => track,
                    Some(_) => continue,
                    None if require_track_rows => return Err(invalid_playlist_import_row()),
                    None => continue,
                };
                if require_track_rows && !valid_playlist_import_track(&track) {
                    return Err(invalid_playlist_import_row());
                }
                if track.name.trim().is_empty() {
                    continue;
                }
                if tracks.len() == max_tracks {
                    return Err(ApiError::PlaylistImportTooLarge { max: max_tracks });
                }
                tracks.push(track);
            }
            if !has_more {
                let skipped = page.total as usize - tracks.len();
                return Ok((tracks, skipped));
            }
            offset += count;
        }
    }

    pub async fn create_playlist(
        &self,
        name: &str,
        public: bool,
        description: &str,
    ) -> Result<Playlist> {
        let body = json!({ "name": name, "public": public, "description": description });
        let value = self
            .write(Method::POST, "/me/playlists", &[], Some(&body))
            .await?
            .unwrap_or(Value::Null);
        serde_json::from_value(value).map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub async fn update_playlist(
        &self,
        id: &str,
        name: Option<&str>,
        description: Option<&str>,
        public: Option<bool>,
    ) -> Result<()> {
        let mut body = serde_json::Map::new();
        if let Some(name) = name {
            body.insert("name".into(), json!(name));
        }
        if let Some(description) = description {
            body.insert("description".into(), json!(description));
        }
        if let Some(public) = public {
            body.insert("public".into(), json!(public));
        }
        self.write(
            Method::PUT,
            &format!("/playlists/{id}"),
            &[],
            Some(&Value::Object(body)),
        )
        .await?;
        Ok(())
    }

    pub async fn add_playlist_items(
        &self,
        id: &str,
        uris: &[String],
        position: Option<u32>,
    ) -> Result<Option<String>> {
        let mut body = json!({ "uris": uris });
        if let Some(position) = position {
            body["position"] = json!(position);
        }
        let value = self
            .write(
                Method::POST,
                &format!("/playlists/{id}/items"),
                &[],
                Some(&body),
            )
            .await?;
        Ok(Self::snapshot(value))
    }

    pub async fn remove_playlist_items(
        &self,
        id: &str,
        uris: &[String],
        snapshot_id: Option<&str>,
    ) -> Result<Option<String>> {
        let entries: Vec<Value> = uris.iter().map(|uri| json!({ "uri": uri })).collect();
        let mut body = json!({ "items": entries });
        if let Some(snapshot) = snapshot_id {
            body["snapshot_id"] = json!(snapshot);
        }
        let value = self
            .write(
                Method::DELETE,
                &format!("/playlists/{id}/items"),
                &[],
                Some(&body),
            )
            .await?;
        Ok(Self::snapshot(value))
    }

    pub async fn reorder_playlist(
        &self,
        id: &str,
        range_start: u32,
        insert_before: u32,
        snapshot_id: Option<&str>,
    ) -> Result<Option<String>> {
        let mut body = json!({
            "range_start": range_start,
            "insert_before": insert_before,
            "range_length": 1,
        });
        if let Some(snapshot) = snapshot_id {
            body["snapshot_id"] = json!(snapshot);
        }
        let value = self
            .write(
                Method::PUT,
                &format!("/playlists/{id}/items"),
                &[],
                Some(&body),
            )
            .await?;
        Ok(Self::snapshot(value))
    }

    fn snapshot(value: Option<Value>) -> Option<String> {
        value
            .and_then(|value| serde_json::from_value::<SnapshotId>(value).ok())
            .and_then(|snapshot| snapshot.snapshot_id)
    }

    pub async fn follow_playlist(&self, id: &str) -> Result<()> {
        self.write(
            Method::PUT,
            "/me/library",
            &[("uris", format!("spotify:playlist:{id}"))],
            None,
        )
        .await?;
        Ok(())
    }

    pub async fn unfollow_playlist(&self, id: &str) -> Result<()> {
        self.write(
            Method::DELETE,
            "/me/library",
            &[("uris", format!("spotify:playlist:{id}"))],
            None,
        )
        .await?;
        Ok(())
    }

    // ---- library -----------------------------------------------------------

    pub async fn saved_tracks(&self, offset: u32, limit: u32) -> Result<Page<SavedTrack>> {
        self.get(
            "/me/tracks",
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn saved_albums(&self, offset: u32, limit: u32) -> Result<Page<SavedAlbum>> {
        self.get(
            "/me/albums",
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn followed_artists(
        &self,
        after: Option<&str>,
        limit: u32,
    ) -> Result<CursorPage<Artist>> {
        let mut query = vec![("type", "artist".to_string()), ("limit", limit.to_string())];
        if let Some(after) = after {
            query.push(("after", after.to_string()));
        }
        let followed: FollowedArtists = self.get("/me/following", &query).await?;
        Ok(followed.artists)
    }

    pub async fn saved_shows(&self, offset: u32, limit: u32) -> Result<Page<SavedShow>> {
        self.get(
            "/me/shows",
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn saved_episodes(&self, offset: u32, limit: u32) -> Result<Page<SavedEpisode>> {
        self.get(
            "/me/episodes",
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn top_tracks(
        &self,
        time_range: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Page<Track>> {
        self.get(
            "/me/top/tracks",
            &[
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
                ("time_range", time_range.to_string()),
            ],
        )
        .await
    }

    pub async fn top_artists(&self, time_range: &str, limit: u32) -> Result<Page<Artist>> {
        self.get(
            "/me/top/artists",
            &[
                ("limit", limit.to_string()),
                ("time_range", time_range.to_string()),
            ],
        )
        .await
    }

    /// Library writes go to the single library endpoint; an app or account
    /// it refuses falls back to the classic endpoint of each kind, which
    /// is what made a like or a follow silently fail for some accounts,
    /// and the client goes there first from then on.
    async fn library_write(&self, method: Method, uris: &[String]) -> Result<()> {
        if !self.classic_library.load(Ordering::Relaxed) {
            match self
                .write(
                    method.clone(),
                    "/me/library",
                    &[("uris", uris.join(","))],
                    None,
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(error) if prefers_classic_library(&error) => {
                    log::info!(
                        "the library endpoint answered {error}; using the classic endpoints"
                    );
                    self.classic_library.store(true, Ordering::Relaxed);
                }
                Err(error) => return Err(error),
            }
        }
        for target in classic_library_targets(uris)? {
            match target {
                ClassicTarget::Ids { path, kind, ids } => {
                    let mut query = vec![("ids", ids.join(","))];
                    if let Some(kind) = kind {
                        query.push(("type", kind.to_string()));
                    }
                    self.write(method.clone(), path, &query, None).await?;
                }
                ClassicTarget::PlaylistFollow(id) => {
                    self.write(
                        method.clone(),
                        &format!("/playlists/{id}/followers"),
                        &[],
                        None,
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }

    /// Saves tracks, albums, artists, shows, episodes, or playlists.
    pub async fn save(&self, uris: &[String]) -> Result<()> {
        self.library_write(Method::PUT, uris).await
    }

    pub async fn unsave(&self, uris: &[String]) -> Result<()> {
        self.library_write(Method::DELETE, uris).await
    }

    /// Whether each URI is in the library, in the same order as `uris`.
    pub async fn contains(&self, uris: &[String]) -> Result<Vec<bool>> {
        if !self.classic_library.load(Ordering::Relaxed) {
            match self
                .get::<Vec<bool>>("/me/library/contains", &[("uris", uris.join(","))])
                .await
            {
                Ok(flags) => return Ok(flags),
                Err(error) if prefers_classic_library(&error) => {
                    log::info!(
                        "the library endpoint answered {error}; using the classic endpoints"
                    );
                    self.classic_library.store(true, Ordering::Relaxed);
                }
                Err(error) => return Err(error),
            }
        }
        let mut answers: Vec<Option<bool>> = vec![None; uris.len()];
        for (path, kind, indices) in classic_contains_groups(uris)? {
            let ids: Vec<String> = indices
                .iter()
                .filter_map(|index| crate::util::uri_id(&uris[*index]))
                .map(str::to_string)
                .collect();
            let mut query = vec![("ids", ids.join(","))];
            if let Some(kind) = kind {
                query.push(("type", kind.to_string()));
            }
            let flags: Vec<bool> = self.get(path, &query).await?;
            for (position, index) in indices.iter().enumerate() {
                answers[*index] = flags.get(position).copied();
            }
        }
        answers
            .into_iter()
            .map(|answer| {
                answer.ok_or_else(|| ApiError::Decode("a library check answered short".into()))
            })
            .collect()
    }

    // ---- catalog -----------------------------------------------------------

    pub async fn search(&self, query: &str, types: &[&str]) -> Result<SearchResults> {
        self.get(
            "/search",
            &[
                ("q", query.to_string()),
                ("type", types.join(",")),
                ("limit", self.search_limit.to_string()),
            ],
        )
        .await
    }

    pub async fn artist(&self, id: &str) -> Result<Artist> {
        self.get(&format!("/artists/{id}"), &[]).await
    }

    pub async fn artist_top_tracks(&self, id: &str) -> Result<Vec<Track>> {
        if self.source == ApiSource::Shared {
            match self
                .get::<TopTracks>(&format!("/artists/{id}/top-tracks"), &[])
                .await
            {
                Ok(top) => return Ok(top.tracks),
                // Free accounts are refused here; search the artist instead.
                Err(error) if error.is_gone() || error.status() == Some(403) => {}
                Err(error) => return Err(error),
            }
        }
        let name = self.artist(id).await?.name;
        let results = self
            .search(&format!("artist:\"{name}\""), &["track"])
            .await?;
        let mut tracks = results.tracks.map(|page| page.items).unwrap_or_default();
        tracks.retain(|track| {
            track
                .artists
                .iter()
                .any(|artist| artist.id.as_deref() == Some(id))
        });
        tracks.sort_by_key(|track| std::cmp::Reverse(track.popularity));
        Ok(tracks)
    }

    pub async fn artist_albums(
        &self,
        id: &str,
        include_groups: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Page<Album>> {
        let limit = limit.min(self.artist_albums_limit);
        self.get(
            &format!("/artists/{id}/albums"),
            &[
                ("include_groups", include_groups.to_string()),
                ("limit", limit.to_string()),
                ("offset", offset.to_string()),
            ],
        )
        .await
    }

    pub async fn related_artists(&self, id: &str) -> Result<Vec<Artist>> {
        let related: RelatedArtists = self
            .get(&format!("/artists/{id}/related-artists"), &[])
            .await?;
        Ok(related.artists)
    }

    pub async fn album(&self, id: &str) -> Result<Album> {
        self.get(&format!("/albums/{id}"), &[]).await
    }

    pub async fn album_tracks(&self, id: &str, offset: u32, limit: u32) -> Result<Page<Track>> {
        self.get(
            &format!("/albums/{id}/tracks"),
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn show(&self, id: &str) -> Result<Show> {
        self.get(&format!("/shows/{id}"), &[]).await
    }

    pub async fn show_episodes(&self, id: &str, offset: u32, limit: u32) -> Result<Page<Episode>> {
        self.get(
            &format!("/shows/{id}/episodes"),
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
        )
        .await
    }

    pub async fn track(&self, id: &str) -> Result<Track> {
        self.get(&format!("/tracks/{id}"), &[]).await
    }

    pub async fn tracks(&self, ids: &[String]) -> Result<Vec<Track>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(50) {
            if chunk.is_empty() {
                continue;
            }
            let several: SeveralTracks = self.get("/tracks", &[("ids", chunk.join(","))]).await?;
            out.extend(several.tracks.into_iter().flatten());
        }
        Ok(out)
    }

    pub async fn recommendations(
        &self,
        seed_tracks: &[String],
        seed_artists: &[String],
        limit: u32,
    ) -> Result<Vec<Track>> {
        let mut query = vec![("limit", limit.to_string())];
        if !seed_tracks.is_empty() {
            query.push(("seed_tracks", seed_tracks.join(",")));
        }
        if !seed_artists.is_empty() {
            query.push(("seed_artists", seed_artists.join(",")));
        }
        let recommendations: Recommendations = self.get("/recommendations", &query).await?;
        Ok(recommendations.tracks)
    }
}

fn valid_playlist_import_track(track: &Track) -> bool {
    !track.name.trim().is_empty()
        && track.id.as_deref().is_some_and(|id| {
            crate::local_playlists::valid_spotify_id(id)
                && track.uri.strip_prefix("spotify:track:") == Some(id)
        })
        && !track.artists.is_empty()
        && track
            .artists
            .iter()
            .all(|artist| !artist.name.trim().is_empty())
}

fn invalid_playlist_import_row() -> ApiError {
    ApiError::Decode(
        "the playlist contains an unavailable or incomplete song. Nothing was imported.".into(),
    )
}

#[derive(Deserialize)]
struct PlaylistImportMetadata {
    id: String,
    name: String,
    snapshot_id: String,
    #[serde(default)]
    images: Value,
    items: Option<PlaylistImportTotal>,
    tracks: Option<PlaylistImportTotal>,
}

impl PlaylistImportMetadata {
    fn contents(&self) -> Option<(&'static str, u32)> {
        self.items
            .as_ref()
            .map(|items| ("items", items.total))
            .or_else(|| self.tracks.as_ref().map(|tracks| ("tracks", tracks.total)))
    }
}

#[derive(Deserialize)]
struct PlaylistImportTotal {
    total: u32,
}

#[derive(Deserialize)]
struct PlaylistImportPage {
    items: Vec<Option<PlaylistItem>>,
    offset: u32,
    limit: u32,
    total: u32,
    next: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SeveralTracks {
    #[serde(default)]
    tracks: Vec<Option<Track>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The classic endpoints take ids of one kind each: a mixed batch is
    /// split in the order the kinds appear, artists name their type, a
    /// playlist goes to its own follow endpoint, and a check puts each
    /// answer back where its uri was asked. Only an endpoint that refuses
    /// the single library call switches the client over.
    #[test]
    fn classic_library_endpoints_take_each_kind_separately() {
        let uris: Vec<String> = [
            "spotify:track:t1",
            "spotify:album:a1",
            "spotify:track:t2",
            "spotify:artist:r1",
            "spotify:playlist:p1",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            classic_library_targets(&uris).unwrap(),
            vec![
                ClassicTarget::Ids {
                    path: "/me/tracks",
                    kind: None,
                    ids: vec!["t1".into(), "t2".into()],
                },
                ClassicTarget::Ids {
                    path: "/me/albums",
                    kind: None,
                    ids: vec!["a1".into()],
                },
                ClassicTarget::Ids {
                    path: "/me/following",
                    kind: Some("artist"),
                    ids: vec!["r1".into()],
                },
                ClassicTarget::PlaylistFollow("p1".into()),
            ]
        );
        assert!(classic_library_targets(&["spotify:user:x".to_string()]).is_err());
        let groups = classic_contains_groups(&uris[..4]).unwrap();
        assert_eq!(groups[0], ("/me/tracks/contains", None, vec![0, 2]));
        assert_eq!(groups[1], ("/me/albums/contains", None, vec![1]));
        assert_eq!(
            groups[2],
            ("/me/following/contains", Some("artist"), vec![3])
        );
        assert!(classic_contains_groups(&uris[4..]).is_err());
        assert!(prefers_classic_library(&ApiError::Status {
            status: 403,
            message: "forbidden".into()
        }));
        assert!(!prefers_classic_library(&ApiError::RateLimited));
        assert!(!prefers_classic_library(&ApiError::Status {
            status: 500,
            message: "down".into()
        }));
    }

    #[test]
    fn play_request_body_shapes() {
        let context = PlayRequest::context("spotify:album:x").starting_at_uri("spotify:track:y");
        assert_eq!(
            context.body(),
            json!({ "context_uri": "spotify:album:x", "offset": { "uri": "spotify:track:y" } })
        );
        let tracks = PlayRequest::tracks(vec!["spotify:track:a".into()]).starting_at_index(0);
        assert_eq!(
            tracks.body(),
            json!({ "uris": ["spotify:track:a"], "offset": { "position": 0 } })
        );
    }

    #[test]
    fn quota_exhaustion_is_distinct_from_an_ordinary_rate_limit() {
        assert!(is_quota_exhausted(
            r#"{"error":{"status":429,"reason":"QUOTA_EXCEEDED"}}"#
        ));
        assert!(!is_quota_exhausted(
            r#"{"error":{"status":429,"message":"Too many requests"}}"#
        ));
    }

    #[tokio::test]
    async fn cooldown_state_is_owned_by_one_session() {
        let activity = Arc::new(NetActivity::default());
        let shared = ApiClient::new(
            reqwest::Client::new(),
            activity.clone(),
            20,
            50,
            ApiSource::Shared,
        );
        let personal = ApiClient::new(
            reqwest::Client::new(),
            activity,
            10,
            10,
            ApiSource::Personal,
        );
        shared.extend_cooldown(Duration::from_secs(10)).await;
        assert!(*shared.cooldown_until.lock().await > Instant::now());
        assert!(*personal.cooldown_until.lock().await <= Instant::now());
    }

    #[test]
    fn premium_required_is_detected_from_player_errors() {
        assert!(
            ApiError::Status {
                status: 403,
                message: "Player command failed: Premium required".into(),
            }
            .is_premium_required()
        );
        assert!(
            ApiError::Status {
                status: 403,
                message: "PREMIUM_REQUIRED".into(),
            }
            .is_premium_required()
        );
        assert!(
            !ApiError::Status {
                status: 403,
                message: "Forbidden".into(),
            }
            .is_premium_required()
        );
        assert!(
            !ApiError::Status {
                status: 404,
                message: "Premium required".into(),
            }
            .is_premium_required()
        );
        assert!(!ApiError::RateLimited.is_premium_required());
    }
    #[test]
    fn lone_contexts_use_remote_uris_and_preserve_resume_position() {
        let mut song =
            PlayRequest::context("spotify:track:first").starting_at_uri("spotify:track:resumed");
        song.position_ms = 42_000;
        assert_eq!(
            song.body(),
            json!({"uris": ["spotify:track:resumed"], "position_ms": 42_000})
        );
        assert_eq!(
            PlayRequest::context("spotify:episode:episode")
                .starting_at_index(9)
                .body(),
            json!({"uris": ["spotify:episode:episode"]})
        );
        assert_eq!(
            PlayRequest::context("spotify:track:first").body(),
            json!({"uris": ["spotify:track:first"]})
        );
        // Serializing for the Web API must not mutate librespot's request.
        assert_eq!(song.context_uri.as_deref(), Some("spotify:track:first"));
        assert_eq!(song.offset_uri.as_deref(), Some("spotify:track:resumed"));
    }

    #[tokio::test]
    async fn queue_batch_keeps_order_and_stops_on_the_first_failure() {
        use std::sync::Arc as StdArc;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut uris: Vec<String> = Vec::new();
            for expected in 0..6 {
                let request = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    read_request(&listener),
                )
                .await
                .expect("a request should arrive");
                let mut request = request.expect("the request should read");
                let line = request.1.lines().next().unwrap().to_string();
                let uri = line
                    .split("uri=")
                    .nth(1)
                    .and_then(|rest| rest.split(' ').next())
                    .unwrap_or("")
                    .to_string();
                uris.push(uri);
                let status = if expected == 3 { 500 } else { 204 };
                let reply = format!(
                    "HTTP/1.1 {status} NO CONTENT\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
                use tokio::io::AsyncWriteExt;
                request.0.write_all(reply.as_bytes()).await.unwrap();
            }
            uris
        });
        let mut client = ApiClient::new(
            reqwest::Client::new(),
            StdArc::new(NetActivity::default()),
            20,
            20,
            ApiSource::Shared,
        );
        client.base_url = Some(format!("http://{address}"));
        client.set_token_provider(Some(TokenProvider::Web(
            crate::api::client::WebTokens::new(
                reqwest::Client::new(),
                crate::auth::StoredToken {
                    client_id: "client".into(),
                    access_token: "test".into(),
                    refresh_token: "refresh".into(),
                    expires_at: u64::MAX / 2,
                    scope: String::new(),
                    verified_account: None,
                },
                std::path::PathBuf::from("unused"),
                ApiSource::Shared,
                Arc::default(),
            ),
        )));
        let batch = ["a", "b", "c", "d"].map(String::from);
        assert!(client.add_many_to_queue(&batch, None).await.is_err());
        let batch = ["e", "f"].map(String::from);
        assert!(client.add_many_to_queue(&batch, None).await.is_ok());
        let uris = server.await.unwrap();
        assert_eq!(uris, vec!["a", "b", "c", "d", "e", "f"]);
    }

    async fn read_request(
        listener: &tokio::net::TcpListener,
    ) -> std::io::Result<(tokio::net::TcpStream, String)> {
        use tokio::io::AsyncReadExt;
        let (mut socket, _) = listener.accept().await?;
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8; 1];
            let read = socket.read(&mut byte).await?;
            if read == 0 {
                break;
            }
            request.push(byte[0]);
            assert!(request.len() < 8192, "runaway test request");
        }
        let text = String::from_utf8(request)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        Ok((socket, text))
    }
}
