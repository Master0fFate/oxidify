pub mod sign_in;

use crate::api::models::{
    Album, ArtistRef, ExternalUrls, Image, Owner, Playlist, Track, TrackCount,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url, header};
use serde::Deserialize;
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{Semaphore, watch};

pub const LIKED_SONGS_ID: &str = "collection";

const OPEN: &str = "https://open.spotify.com/";
const ASSET_HOST: &str = "open.spotifycdn.com";
const ASSET_DIR: &str = "/cdn/build/web-player/";
const MAX_ASSETS: usize = 8;
const PARTNER: &str = "https://api-partner.spotify.com/pathfinder/v1/query";
const CLIENT_TOKEN: &str = "https://clienttoken.spotify.com/v1/clienttoken";
const WEB_API: &str = "https://api.spotify.com/v1";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(45);
const EXPIRY_MARGIN: Duration = Duration::from_secs(20);
const COOKIE_MAX: usize = 4096;
const JSON_MAX: usize = 8 * 1024 * 1024;
const PAGE: usize = 50;
const MAX_ROWS: usize = 20_000;
const MAX_UNVERSIONED_PAGES: usize = 128;
const UNVERSIONED_READ_TIMEOUT: Duration = Duration::from_secs(90);

pub struct ImportedPlaylist {
    pub name: String,
    pub tracks: Vec<Track>,
    pub skipped: usize,
}

#[derive(Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Copy, Debug, thiserror::Error)]
pub enum Error {
    #[error("Spotify web import is signed out. Sign in again to continue.")]
    SignedOut,
    #[error("Spotify denied access to this web import request.")]
    Denied,
    #[error("Spotify is rate limiting web import. Try again later.")]
    RateLimited,
    #[error("Spotify could not be reached for web import.")]
    Network,
    #[error("Spotify's web import interface is currently unavailable.")]
    Unavailable,
    #[error(
        "Spotify returned unavailable, incomplete, or inconsistent data. Nothing was imported. Try again or check Spotify."
    )]
    Incomplete,
    #[error("This playlist is too large to import in full.")]
    TooLarge,
    #[error("This is not a valid Spotify playlist ID.")]
    InvalidPlaylist,
}

#[derive(Clone, Copy)]
struct ImportStage {
    source: &'static str,
    phase: &'static str,
}

impl ImportStage {
    const fn new(source: &'static str, phase: &'static str) -> Self {
        Self { source, phase }
    }

    fn log(self, level: log::Level, reason: &'static str) {
        log::log!(
            level,
            "Spotify web import: stage={}/{} reason={reason}",
            self.source,
            self.phase
        );
    }

    fn info(self, reason: &'static str) {
        self.log(log::Level::Info, reason);
    }

    fn report(self, reason: &'static str) {
        self.log(log::Level::Warn, reason);
    }

    fn read_finished<T>(self, result: Result<T, Error>) -> Result<T, Error> {
        match &result {
            Ok(_) => self.info("fetched"),
            Err(error) => self.report(match error {
                Error::SignedOut => "signed_out",
                Error::Denied => "denied",
                Error::RateLimited => "rate_limited",
                Error::Network => "network",
                Error::Unavailable => "unavailable",
                Error::Incomplete => "incomplete",
                Error::TooLarge => "too_large",
                Error::InvalidPlaylist => "invalid_playlist",
            }),
        }
        result
    }

    fn incomplete(self, reason: &'static str) -> Error {
        self.report(reason);
        Error::Incomplete
    }

    fn report_incomplete(self, error: Error, reason: &'static str) -> Error {
        if matches!(error, Error::Incomplete) {
            self.report(reason);
        }
        error
    }
}

fn incomplete_at(stage: Option<ImportStage>, reason: &'static str) -> Error {
    stage.map_or(Error::Incomplete, |stage| stage.incomplete(reason))
}

pub struct Session {
    net: Network,
    verified: Profile,
    state: Mutex<SessionState>,
    renewal: tokio::sync::Mutex<()>,
    retired: watch::Sender<bool>,
}

struct SessionState {
    active: Option<(header::HeaderValue, Auth)>,
    rejected: bool,
    failed_renewal: Option<(Instant, Error)>,
}

impl SessionState {
    fn fresh(&self, auth: &Auth, now: Instant) -> bool {
        !self.rejected && auth.expires > now + EXPIRY_MARGIN
    }
}

#[derive(Clone)]
struct Auth {
    access: header::HeaderValue,
    client: Option<header::HeaderValue>,
    version: header::HeaderValue,
    queries: Arc<BTreeMap<&'static str, String>>,
    expires: Instant,
    generation: u64,
}

#[derive(Clone, Copy)]
enum Cooldown {
    Until(Instant),
    Indefinite,
}

struct Network {
    http: Client,
    pending: Semaphore,
    cooldown: Mutex<Cooldown>,
}

impl Network {
    fn new(http: Client) -> Self {
        Self {
            http,
            pending: Semaphore::new(4),
            cooldown: Mutex::new(Cooldown::Until(Instant::now())),
        }
    }

    async fn get(
        &self,
        url: &str,
        max_bytes: usize,
    ) -> Result<(header::HeaderMap, Vec<u8>), Error> {
        self.send(self.request(Method::GET, url), max_bytes).await
    }

    fn request(&self, method: Method, url: &str) -> RequestBuilder {
        self.http
            .request(method, url)
            .header(header::USER_AGENT, "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/133.0.0.0 Safari/537.36")
            .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .timeout(REQUEST_TIMEOUT)
    }

    async fn send(
        &self,
        builder: RequestBuilder,
        max_bytes: usize,
    ) -> Result<(header::HeaderMap, Vec<u8>), Error> {
        let _slot = self
            .pending
            .acquire()
            .await
            .map_err(|_| Error::Unavailable)?;
        match *self.cooldown.lock().map_err(|_| Error::Unavailable)? {
            Cooldown::Until(time) if time <= Instant::now() => {}
            _ => return Err(Error::RateLimited),
        }
        let request = builder.build().map_err(|_| Error::Unavailable)?;
        let expected = request.url().clone();
        let response = self
            .http
            .execute(request)
            .await
            .map_err(|_| Error::Network)?;
        if response.url() != &expected {
            return Err(Error::Unavailable);
        }
        match response.status() {
            StatusCode::TOO_MANY_REQUESTS => {
                let requested = retry_after(response.headers());
                let mut cooldown = self.cooldown.lock().map_err(|_| Error::Unavailable)?;
                *cooldown = match (*cooldown, Instant::now().checked_add(requested)) {
                    (Cooldown::Until(old), Some(new)) => Cooldown::Until(old.max(new)),
                    _ => Cooldown::Indefinite,
                };
                Err(Error::RateLimited)
            }
            StatusCode::UNAUTHORIZED => Err(Error::SignedOut),
            StatusCode::FORBIDDEN => Err(Error::Denied),
            StatusCode::NOT_FOUND
            | StatusCode::METHOD_NOT_ALLOWED
            | StatusCode::PRECONDITION_FAILED
            | StatusCode::NOT_IMPLEMENTED => Err(Error::Unavailable),
            status if status.is_success() => read_response(response, max_bytes).await,
            _ => Err(Error::Network),
        }
    }

    async fn json<T: serde::de::DeserializeOwned>(
        &self,
        request: RequestBuilder,
        stage: Option<ImportStage>,
    ) -> Result<T, Error> {
        let (_, bytes) = self.send(request, JSON_MAX).await.map_err(|error| {
            stage.map_or(error, |stage| {
                stage.report_incomplete(error, "response_body_exceeds_limit")
            })
        })?;
        serde_json::from_slice(&bytes).map_err(|_| incomplete_at(stage, "invalid_json"))
    }
}

async fn read_response(
    mut response: Response,
    limit: usize,
) -> Result<(header::HeaderMap, Vec<u8>), Error> {
    let mut body = Vec::new();
    if response
        .content_length()
        .is_some_and(|len| len > limit as u64)
    {
        return Err(Error::Incomplete);
    }
    while let Some(chunk) = response.chunk().await.map_err(|_| Error::Network)? {
        if chunk.len() > limit - body.len() {
            return Err(Error::Incomplete);
        }
        body.extend_from_slice(&chunk);
    }
    Ok((response.headers().clone(), body))
}

fn retry_after(headers: &header::HeaderMap) -> Duration {
    let raw = headers
        .get(header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok());
    if let Some(raw) = raw {
        if let Ok(seconds) = raw.parse::<u64>() {
            return Duration::from_secs(seconds.max(1));
        }
        let date = raw.strip_suffix(" GMT").map(|utc| format!("{utc} +0000"));
        if let Some(timestamp) = date
            .as_deref()
            .and_then(|date| jiff::fmt::rfc2822::parse(date).ok())
            .map(|date| date.timestamp().as_second())
        {
            let now = jiff::Timestamp::now().as_second();
            return Duration::from_secs(timestamp.saturating_sub(now).max(1) as u64);
        }
    }
    Duration::from_secs(60)
}

impl Session {
    pub async fn connect(http: Client, cookie: &str, _cache_dir: &Path) -> Result<Self, Error> {
        let cookie = cookie_header(cookie)?;
        let net = Network::new(http);
        let (auth, verified) = establish(&net, &cookie, 0).await?;
        Ok(Self {
            net,
            verified,
            state: Mutex::new(SessionState {
                active: Some((cookie, auth)),
                rejected: false,
                failed_renewal: None,
            }),
            renewal: tokio::sync::Mutex::new(()),
            retired: watch::channel(false).0,
        })
    }

    pub fn invalidate(&self) {
        if let Ok(mut state) = self.state.lock() {
            self.retire(&mut state);
        } else {
            self.retired.send_replace(true);
        }
    }

    fn retire(&self, state: &mut SessionState) {
        self.retired.send_replace(true);
        state.active = None;
        state.failed_renewal = None;
    }

    pub async fn profile(&self) -> Result<Profile, Error> {
        self.while_active(async {
            self.auth().await?;
            Ok(self.verified.clone())
        })
        .await
    }

    pub async fn library(&self) -> Result<Vec<Playlist>, Error> {
        let stage = ImportStage::new("library", "read");
        stage.info("started");
        let result = self
            .while_active(async {
                let partner = self.partner_library().await;
                match partner {
                    Ok(playlists) if !playlists.is_empty() => Ok(playlists),
                    Ok(_) => {
                        UnversionedSource::PartnerLibrary
                            .stage("read")
                            .info("fallback_empty");
                        self.api_library().await
                    }
                    Err(Error::Unavailable) => {
                        UnversionedSource::PartnerLibrary
                            .stage("read")
                            .info("fallback_unavailable");
                        self.api_library().await
                    }
                    Err(error) => Err(error),
                }
            })
            .await;
        stage.read_finished(result)
    }

    pub async fn playlist(&self, id: &str, max_tracks: usize) -> Result<ImportedPlaylist, Error> {
        let liked = id == LIKED_SONGS_ID;
        let stage = ImportStage::new(if liked { "liked" } else { "playlist" }, "read");
        stage.info("started");
        if !liked && !spotify_id(id) {
            return stage.read_finished(Err(Error::InvalidPlaylist));
        }
        let cap = max_tracks.min(MAX_ROWS);
        let result = self
            .while_active(async {
                if liked {
                    match self.partner_liked(cap).await {
                        Err(Error::Unavailable) => {
                            UnversionedSource::PartnerLiked
                                .stage("read")
                                .info("fallback_unavailable");
                            self.api_liked(cap).await
                        }
                        result => result,
                    }
                } else {
                    match self.partner_playlist(id, cap).await {
                        Err(Error::Unavailable) => {
                            ImportStage::new("partner_playlist", "read")
                                .info("fallback_unavailable");
                            self.api_playlist(id, cap).await
                        }
                        result => result,
                    }
                }
            })
            .await;
        stage.read_finished(result)
    }

    async fn while_active<T>(
        &self,
        operation: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let mut retired = self.retired.subscribe();
        if *retired.borrow() {
            return Err(Error::SignedOut);
        }
        let result = tokio::select! {
            biased;
            _ = retired.changed() => Err(Error::SignedOut),
            result = operation => result,
        };
        if *retired.borrow() {
            return Err(Error::SignedOut);
        }
        result
    }

    async fn auth(&self) -> Result<Auth, Error> {
        {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            let (_, auth) = state.active.as_ref().ok_or(Error::SignedOut)?;
            if state.fresh(auth, Instant::now()) {
                return Ok(auth.clone());
            }
        }
        self.renew_auth(None).await
    }

    async fn renew_auth(&self, rejected: Option<u64>) -> Result<Auth, Error> {
        if let Some(rejected) = rejected {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            let (_, auth) = state.active.as_ref().ok_or(Error::SignedOut)?;
            if auth.generation == rejected {
                state.rejected = true;
            }
        }
        let _renewal = self.renewal.lock().await;
        let (cookie, generation) = {
            let state = self.state.lock().map_err(|_| Error::Unavailable)?;
            let (cookie, auth) = state.active.as_ref().ok_or(Error::SignedOut)?;
            let now = Instant::now();
            if state.fresh(auth, now) {
                return Ok(auth.clone());
            }
            if rejected.is_some_and(|generation| generation != auth.generation) {
                return Err(Error::Network);
            }
            if let Some((retry, error)) = state.failed_renewal
                && retry > now
            {
                return Err(error);
            }
            (cookie.clone(), auth.generation + 1)
        };
        let renewed =
            establish(&self.net, &cookie, generation)
                .await
                .and_then(|(auth, profile)| {
                    if profile.id != self.verified.id {
                        Err(Error::SignedOut)
                    } else if auth.expires <= Instant::now() + EXPIRY_MARGIN {
                        Err(Error::Unavailable)
                    } else {
                        Ok(auth)
                    }
                });
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if state.active.is_none() {
            return Err(Error::SignedOut);
        }
        match renewed {
            Ok(auth) => {
                state.active = Some((cookie, auth.clone()));
                state.rejected = false;
                state.failed_renewal = None;
                Ok(auth)
            }
            Err(Error::SignedOut) => {
                self.retire(&mut state);
                Err(Error::SignedOut)
            }
            Err(error) => {
                state.failed_renewal = Some((Instant::now() + Duration::from_secs(15), error));
                Err(error)
            }
        }
    }

    async fn authorized(
        &self,
        request: SessionRequest<'_>,
        stage: ImportStage,
    ) -> Result<Value, Error> {
        let auth = self
            .auth()
            .await
            .map_err(|error| stage.report_incomplete(error, "incomplete_auth_renewal"))?;
        let result = request.send(&self.net, &auth, stage).await;
        if !matches!(result, Err(Error::SignedOut)) {
            return result;
        }
        let auth = self
            .renew_auth(Some(auth.generation))
            .await
            .map_err(|error| stage.report_incomplete(error, "incomplete_auth_renewal"))?;
        let result = request.send(&self.net, &auth, stage).await;
        if matches!(result, Err(Error::SignedOut)) {
            let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
            let (_, current) = state.active.as_ref().ok_or(Error::SignedOut)?;
            if current.generation != auth.generation {
                return Err(Error::Network);
            }
            self.retire(&mut state);
        }
        result
    }

    async fn partner(
        &self,
        name: &'static str,
        variables: Value,
        stage: ImportStage,
    ) -> Result<Value, Error> {
        self.authorized(SessionRequest::Partner(name, &variables), stage)
            .await
    }

    async fn api(
        &self,
        path: &str,
        page: Option<(usize, usize)>,
        stage: ImportStage,
    ) -> Result<Value, Error> {
        self.authorized(SessionRequest::Api(path, page), stage)
            .await
    }
}

enum SessionRequest<'a> {
    Partner(&'static str, &'a Value),
    Api(&'a str, Option<(usize, usize)>),
}

impl SessionRequest<'_> {
    async fn send(&self, net: &Network, auth: &Auth, stage: ImportStage) -> Result<Value, Error> {
        match *self {
            Self::Partner(name, variables) => {
                partner(net, auth, name, variables, Some(stage)).await
            }
            Self::Api(path, page) => api(net, auth, path, page, Some(stage)).await,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebConfig {
    client_version: String,
    server_time: u64,
    #[serde(default)]
    correlation_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WebToken {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    access_token_expiration_timestamp_ms: u64,
    is_anonymous: bool,
}

struct WebClient {
    config: WebConfig,
    seed: (u32, Vec<u8>),
    queries: BTreeMap<&'static str, String>,
    device: String,
    client_id: Option<String>,
}

async fn establish(
    net: &Network,
    cookie: &header::HeaderValue,
    generation: u64,
) -> Result<(Auth, Profile), Error> {
    tokio::time::timeout(BOOTSTRAP_TIMEOUT, async {
        let auth = bootstrap(net, cookie, generation).await?;
        let profile = fetch_profile(net, &auth).await?;
        Ok((auth, profile))
    })
    .await
    .map_err(|_| Error::Network)?
}

async fn bootstrap(
    net: &Network,
    cookie: &header::HeaderValue,
    generation: u64,
) -> Result<Auth, Error> {
    let request = net
        .request(Method::GET, OPEN)
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::COOKIE, cookie.clone());
    let opened = Instant::now();
    let (headers, page) = net.send(request, 2 * 1024 * 1024).await?;
    let player = discover(net, &headers, &page).await?;
    let (version, key) = player.seed;
    let request = net
        .request(Method::GET, "https://open.spotify.com/api/server-time")
        .header(header::CACHE_CONTROL, "no-cache")
        .timeout(Duration::from_secs(4));
    let server_now = match net.json::<Value>(request, None).await {
        Ok(data) => data
            .get("serverTime")
            .and_then(|time| time.as_u64().or_else(|| time.as_str()?.parse().ok()))
            .filter(|&time| (1_000_000_000..=10_000_000_000).contains(&time)),
        Err(Error::RateLimited) => return Err(Error::RateLimited),
        Err(_) => None,
    }
    .unwrap_or_else(|| {
        player
            .config
            .server_time
            .saturating_add(opened.elapsed().as_secs())
    });
    let local_now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?;
    let token_cookie = sensitive_header(format!(
        "{}; sp_t={}",
        cookie.to_str().map_err(|_| Error::SignedOut)?,
        player.device
    ))?;
    let query = [
        ("reason", "init".to_owned()),
        ("productType", "web-player".to_owned()),
        ("totp", totp(&key, local_now.as_secs())?),
        ("totpServer", totp(&key, server_now)?),
        ("totpVer", version.to_string()),
    ];
    let started = Instant::now();
    let token: WebToken = net
        .json(
            net.request(Method::GET, "https://open.spotify.com/api/token")
                .header(header::COOKIE, token_cookie)
                .header(header::REFERER, OPEN)
                .header(header::CACHE_CONTROL, "no-cache")
                .query(&query),
            None,
        )
        .await?;
    if token.is_anonymous {
        return Err(Error::SignedOut);
    }
    let client_id = if token.client_id.is_empty() {
        player.client_id.as_deref().ok_or(Error::Unavailable)?
    } else if valid_client_id(&token.client_id) {
        &token.client_id
    } else {
        return Err(Error::Incomplete);
    };
    if token.access_token.is_empty()
        || token.access_token.len() > 8192
        || !token.access_token.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(Error::Incomplete);
    }
    let lifetime = token
        .access_token_expiration_timestamp_ms
        .saturating_sub(server_now * 1000 + 1000);
    let mut expires = started
        .checked_add(Duration::from_millis(lifetime))
        .ok_or(Error::Unavailable)?;
    let access = sensitive_header(format!("Bearer {}", token.access_token))?;
    let device_id = if valid_device_id(&player.config.correlation_id) {
        &player.config.correlation_id
    } else {
        &player.device
    };
    let client = match client_access(net, client_id, &player.config.client_version, device_id).await
    {
        Ok((client, client_expiry)) => {
            expires = expires.min(client_expiry);
            Some(client)
        }
        Err(Error::Unavailable) => None,
        Err(error) => return Err(error),
    };
    if expires <= Instant::now() + EXPIRY_MARGIN {
        return Err(Error::Unavailable);
    }
    Ok(Auth {
        access,
        client,
        version: header::HeaderValue::try_from(player.config.client_version)
            .map_err(|_| Error::Incomplete)?,
        queries: Arc::new(player.queries),
        expires,
        generation,
    })
}

fn sensitive_header(value: String) -> Result<header::HeaderValue, Error> {
    let mut value = header::HeaderValue::try_from(value).map_err(|_| Error::Incomplete)?;
    value.set_sensitive(true);
    Ok(value)
}

fn totp(key: &[u8], epoch_seconds: u64) -> Result<String, Error> {
    let mut mac = <Hmac<Sha1> as KeyInit>::new_from_slice(key).map_err(|_| Error::Unavailable)?;
    mac.update(&(epoch_seconds / 30).to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[19] & 15);
    let code = u32::from_be_bytes(
        digest[offset..offset + 4]
            .try_into()
            .map_err(|_| Error::Unavailable)?,
    ) & 0x7fff_ffff;
    Ok(format!("{:06}", code % 1_000_000))
}

async fn client_access(
    net: &Network,
    id: &str,
    version: &str,
    device: &str,
) -> Result<(header::HeaderValue, Instant), Error> {
    let request = net
        .request(Method::POST, CLIENT_TOKEN)
        .header(header::ACCEPT, "application/json")
        .header(header::ORIGIN, "https://open.spotify.com")
        .header(header::REFERER, OPEN)
        .json(&json!({"client_data": {
            "client_version": version, "client_id": id,
            "js_sdk_data": {"device_brand":"unknown", "device_model":"unknown", "os":"windows",
                "os_version":"10", "device_id":device, "device_type":"computer"}
        }}));
    let started = Instant::now();
    let result: Value = net.json(request, None).await?;
    if result
        .get("challenges")
        .is_some_and(|value| !value.is_null())
        || result["response_type"].as_str() == Some("RESPONSE_CHALLENGES_RESPONSE")
    {
        return Err(Error::Denied);
    }
    let grant = result.get("granted_token").ok_or(Error::Incomplete)?;
    let token = grant
        .get("token")
        .and_then(nonempty)
        .filter(|token| token.len() <= 8192 && token.bytes().all(|b| b.is_ascii_graphic()))
        .ok_or(Error::Incomplete)?;
    let duration = grant
        .get("refresh_after_seconds")
        .and_then(Value::as_u64)
        .or_else(|| grant.get("expires_after_seconds").and_then(Value::as_u64))
        .ok_or(Error::Incomplete)?;
    let expires = started
        .checked_add(Duration::from_secs(duration))
        .ok_or(Error::Unavailable)?;
    Ok((sensitive_header(token.to_owned())?, expires))
}

const PROFILE_QUERY: &str = "profileAttributes";
const LIBRARY_QUERY: &str = "libraryV3";
const LIKED_QUERY: &str = "fetchLibraryTracks";
const PLAYLIST_QUERY: &str = "fetchPlaylist";
const QUERIES: [&str; 4] = [PROFILE_QUERY, LIBRARY_QUERY, LIKED_QUERY, PLAYLIST_QUERY];

async fn discover(
    net: &Network,
    headers: &header::HeaderMap,
    page: &[u8],
) -> Result<WebClient, Error> {
    let page = std::str::from_utf8(page).map_err(|_| Error::Unavailable)?;
    let config: WebConfig = inline_json(page, "appServerConfig").ok_or(Error::Unavailable)?;
    if config.server_time < 1_000_000_000
        || config.server_time > 10_000_000_000
        || config.client_version.is_empty()
        || config.client_version.len() > 80
    {
        return Err(Error::Unavailable);
    }
    let device = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|line| {
            let value = line
                .to_str()
                .ok()?
                .split(';')
                .next()?
                .strip_prefix("sp_t=")?;
            valid_device_id(value).then_some(value)
        })
        .next_back()
        .ok_or(Error::Unavailable)?
        .to_owned();
    let mut assets: Vec<_> = script_blocks(page)
        .filter_map(|(attrs, _)| {
            let url = asset_url(html_attribute(attrs, "src")?)?;
            let name = url.path().strip_prefix(ASSET_DIR)?;
            Some((asset_priority(name, 2), url))
        })
        .collect();
    let urls: BTreeMap<String, Value> = inline_json(page, "__CDN_FILE_URLS__").unwrap_or_default();
    assets.extend(urls.into_iter().filter_map(|(key, raw)| {
        let name = key.strip_prefix("build/web-player/")?;
        let url = asset_url(raw.as_str()?)?;
        Some((asset_priority(name, 3), url))
    }));
    assets.sort_by_key(|(priority, _)| *priority);
    let mut queries = BTreeMap::new();
    let mut seed = None;
    let mut client_id = None;
    let mut seen = HashSet::new();
    let mut large_assets = 0;
    for (priority, url) in assets
        .into_iter()
        .filter(|(_, url)| seen.insert(url.clone()))
        .take(MAX_ASSETS)
    {
        let cap = if priority == 0 && large_assets < 2 {
            large_assets += 1;
            10 * 1024 * 1024
        } else {
            3 * 1024 * 1024
        };
        let script = match net.get(url.as_str(), cap).await {
            Ok((_, bytes)) => bytes,
            Err(Error::RateLimited) => return Err(Error::RateLimited),
            Err(_) => continue,
        };
        let Ok(script) = std::str::from_utf8(&script) else {
            continue;
        };
        if seed.is_none() {
            seed = otp_seed(script);
        }
        if client_id.is_none() {
            client_id = script
                .match_indices("clientID:\"")
                .find_map(|(start, marker)| {
                    let value = script.get(start + marker.len()..)?.split_once('"')?.0;
                    valid_client_id(value).then(|| value.to_owned())
                });
        }
        for name in QUERIES {
            if !queries.contains_key(name)
                && let Some(hash) = query_hash(script, name)
            {
                queries.insert(name, hash.to_owned());
            }
        }
        if seed.is_some() && queries.len() == QUERIES.len() {
            break;
        }
    }
    Ok(WebClient {
        config,
        seed: seed.ok_or(Error::Unavailable)?,
        queries,
        device,
        client_id,
    })
}

fn valid_client_id(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn valid_device_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn script_blocks(mut html: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        loop {
            let (_, tail) = html.split_once("<script")?;
            html = tail;
            if !tail
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>')
            {
                continue;
            }
            let (attrs, rest) = tail.split_once('>')?;
            let (body, rest) = rest.split_once("</script>")?;
            html = rest;
            return Some((attrs, body));
        }
    })
}

fn html_attribute<'a>(mut attrs: &'a str, expected: &str) -> Option<&'a str> {
    loop {
        attrs = attrs.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if attrs.is_empty() {
            return None;
        }
        let end = attrs
            .find(|c: char| c.is_ascii_whitespace() || c == '=' || c == '/')
            .unwrap_or(attrs.len());
        let (name, tail) = attrs.split_at(end);
        attrs = tail.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let Some(tail) = attrs.strip_prefix('=') else {
            continue;
        };
        let tail = tail.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let (value, rest) = if let Some(quote @ ('"' | '\'')) = tail.chars().next() {
            tail[1..].split_once(quote)?
        } else {
            tail.split_at(
                tail.find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(tail.len()),
            )
        };
        if name.eq_ignore_ascii_case(expected) {
            return Some(value);
        }
        attrs = rest;
    }
}

fn inline_json<T: serde::de::DeserializeOwned>(html: &str, id: &str) -> Option<T> {
    let script = script_blocks(html)
        .find_map(|(attrs, body)| (html_attribute(attrs, "id") == Some(id)).then_some(body))?
        .trim();
    serde_json::from_str(script).ok().or_else(|| {
        let decoded = STANDARD.decode(script).ok()?;
        serde_json::from_slice(&decoded).ok()
    })
}

fn asset_priority(name: &str, other: u8) -> u8 {
    if name == "web-player.js" || name.starts_with("web-player.") {
        0
    } else if [
        "xpui-routes-your-library",
        "xpui-routes-collection",
        "xpui-routes-playlist",
        "xpui-routes-profile",
        "dwp-top-bar",
    ]
    .into_iter()
    .any(|prefix| name.starts_with(prefix))
    {
        1
    } else {
        other
    }
}

fn asset_url(raw: &str) -> Option<Url> {
    if raw.len() > 256 || !raw.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let url = if raw.starts_with("//") {
        Url::parse(&format!("https:{raw}"))
    } else if raw.starts_with(ASSET_DIR) {
        Url::parse(&format!("https://{ASSET_HOST}{raw}"))
    } else {
        Url::parse(raw)
    }
    .ok()?;
    let name = url.path().strip_prefix(ASSET_DIR)?;
    (is_https_host(&url, ASSET_HOST)
        && url.query().is_none()
        && name.ends_with(".js")
        && !name.is_empty()
        && name.len() <= 150
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'~' | b'-' | b'_' | b'.')))
    .then_some(url)
}

fn is_https_host(url: &Url, host: &str) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn query_hash<'a>(script: &'a str, operation: &str) -> Option<&'a str> {
    let marker = format!("\"{operation}\",\"query\",\"");
    script.match_indices(&marker).find_map(|(start, _)| {
        let hash = script.get(start + marker.len()..)?.split_once('"')?.0;
        (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
    })
}

fn otp_seed(script: &str) -> Option<(u32, Vec<u8>)> {
    let anchor = script.find("totpVer:String(")?;
    let raw = &script[script.floor_char_boundary(anchor.saturating_sub(8500))..anchor];
    if !raw.contains("%33+9") {
        return None;
    }
    raw.match_indices("[{secret:").find_map(|(start, marker)| {
        let (chars, rest) = js_string(&raw[start + marker.len()..])?;
        let version = rest
            .trim_start()
            .strip_prefix(",version:")?
            .split_once('}')?
            .0
            .parse::<u32>()
            .ok()?;
        let key = chars
            .iter()
            .enumerate()
            .fold(String::new(), |mut output, (i, c)| {
                use std::fmt::Write as _;
                let _ = write!(output, "{}", u32::from(*c) ^ (i as u32 % 33 + 9));
                output
            });
        (chars.len() >= 16).then(|| (version, key.into_bytes()))
    })
}

fn js_string(raw: &str) -> Option<(Vec<char>, &str)> {
    let quote = raw.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let mut chars = Vec::new();
    let mut tail = &raw[1..];
    while chars.len() < 128 {
        let mut c = tail.chars().next()?;
        tail = &tail[c.len_utf8()..];
        if c == quote {
            return Some((chars, tail));
        }
        if c == '\\' {
            let escape = tail.as_bytes().first().copied()?;
            tail = tail.get(1..)?;
            c = match escape {
                b'\\' | b'\'' | b'"' | b'/' => char::from(escape),
                b'x' | b'u' => {
                    let n = if escape == b'x' { 2 } else { 4 };
                    let value = u32::from_str_radix(tail.get(..n)?, 16).ok()?;
                    tail = &tail[n..];
                    char::from_u32(value)?
                }
                _ => return None,
            };
        }
        if !c.is_ascii() {
            return None;
        }
        chars.push(c);
    }
    None
}

async fn partner(
    net: &Network,
    auth: &Auth,
    operation: &'static str,
    variables: &Value,
    stage: Option<ImportStage>,
) -> Result<Value, Error> {
    let hash = auth.queries.get(operation).ok_or(Error::Unavailable)?;
    let client = auth.client.as_ref().ok_or(Error::Unavailable)?;
    let mut request = net
        .request(Method::POST, PARTNER)
        .header(header::AUTHORIZATION, auth.access.clone())
        .header("client-token", client.clone())
        .header("app-platform", "WebPlayer")
        .header("spotify-app-version", auth.version.clone())
        .header(header::ORIGIN, "https://open.spotify.com")
        .header(header::REFERER, OPEN)
        .json(&json!({"operationName": operation, "variables": variables,
            "extensions": {"persistedQuery": {"version": 1, "sha256Hash": hash}}}));
    if matches!(operation, LIBRARY_QUERY | LIKED_QUERY) {
        request = request.header(header::CACHE_CONTROL, "no-cache");
    }
    let mut response: Value = net.json(request, stage).await?;
    match response.get("errors") {
        None | Some(Value::Null) => {}
        Some(Value::Array(errors)) if errors.is_empty() => {}
        Some(Value::Array(errors))
            if response.get("data").is_none_or(Value::is_null)
                && errors.iter().all(|e| {
                    e.get("message").and_then(Value::as_str) == Some("PersistedQueryNotFound")
                }) =>
        {
            return Err(Error::Unavailable);
        }
        Some(Value::Array(_)) => return Err(incomplete_at(stage, "graphql_errors_present")),
        Some(_) => return Err(incomplete_at(stage, "invalid_graphql_errors_field")),
    }
    response
        .get_mut("data")
        .filter(|data| data.is_object())
        .map(Value::take)
        .ok_or_else(|| incomplete_at(stage, "missing_or_invalid_graphql_data"))
}

async fn api(
    net: &Network,
    auth: &Auth,
    path: &str,
    page: Option<(usize, usize)>,
    stage: Option<ImportStage>,
) -> Result<Value, Error> {
    let mut request = net
        .request(Method::GET, &format!("{WEB_API}{path}"))
        .header(header::AUTHORIZATION, auth.access.clone());
    if let Some((offset, limit)) = page {
        request = request.query(&[("offset", offset), ("limit", limit)]);
    }
    if matches!(path, "/me/playlists" | "/me/tracks") {
        request = request.header(header::CACHE_CONTROL, "no-cache");
    }
    net.json(request, stage).await
}

async fn fetch_profile(net: &Network, auth: &Auth) -> Result<Profile, Error> {
    match partner(net, auth, PROFILE_QUERY, &json!({}), None).await {
        Ok(data) => {
            let profile = data.pointer("/me/profile").ok_or(Error::Incomplete)?;
            if profile.is_null() {
                return Err(Error::SignedOut);
            }
            let id = profile
                .get("username")
                .and_then(nonempty)
                .ok_or(Error::Incomplete)?;
            if let Some(uri) = profile.get("uri").and_then(nonempty)
                && uri.strip_prefix("spotify:user:") != Some(id)
            {
                return Err(Error::Incomplete);
            }
            verified_profile(id, profile.get("name").and_then(nonempty))
        }
        Err(Error::Unavailable) => {
            let user = api(net, auth, "/me", None, None).await?;
            let id = user.get("id").and_then(nonempty).ok_or(Error::Incomplete)?;
            verified_profile(id, user.get("display_name").and_then(nonempty))
        }
        Err(error) => Err(error),
    }
}

fn verified_profile(id: &str, name: Option<&str>) -> Result<Profile, Error> {
    if id.len() > 128
        || id.trim() != id
        || id.chars().any(|c| c.is_control() || c == ':' || c == '/')
    {
        return Err(Error::Incomplete);
    }
    Ok(Profile {
        id: id.to_owned(),
        name: name.unwrap_or(id).to_owned(),
    })
}

impl Session {
    async fn partner_library_page(
        &self,
        offset: usize,
        stage: ImportStage,
    ) -> Result<Value, Error> {
        self.partner(
            LIBRARY_QUERY,
            json!({
                "filters": ["Playlists"], "order": null, "textFilter": null, "features": [],
                "offset": offset, "limit": PAGE, "flatten": true, "folderUri": null,
                "includeFoldersWhenFlattening": false
            }),
            stage,
        )
        .await
    }

    async fn partner_library(&self) -> Result<Vec<Playlist>, Error> {
        let mut playlists = Vec::new();
        let mut skipped = false;
        let source = UnversionedSource::PartnerLibrary;
        self.verified_unversioned_pages(source, MAX_ROWS, |rows, _| {
            for row in rows {
                match partner_library_item(row) {
                    Ok(Some(playlist)) => playlists.push(playlist),
                    Ok(None) => {}
                    Err(_) => skipped = true,
                }
            }
            Ok(())
        })
        .await?;
        if skipped {
            source
                .stage("library_rows")
                .report("unavailable_or_invalid_entries_skipped");
        }
        if !playlists.is_empty() {
            playlists.insert(0, liked_playlist());
        }
        Ok(playlists)
    }

    async fn api_library(&self) -> Result<Vec<Playlist>, Error> {
        let mut playlists = vec![liked_playlist()];
        let mut skipped = false;
        let source = UnversionedSource::ApiLibrary;
        self.verified_unversioned_pages(source, MAX_ROWS, |rows, _| {
            for row in rows {
                if let Some(playlist) = api_library_item(row) {
                    playlists.push(playlist);
                } else {
                    skipped = true;
                }
            }
            Ok(())
        })
        .await?;
        if skipped {
            source
                .stage("library_rows")
                .report("unavailable_or_invalid_entries_skipped");
        }
        Ok(playlists)
    }

    async fn partner_liked_page(&self, offset: usize, stage: ImportStage) -> Result<Value, Error> {
        self.partner(LIKED_QUERY, json!({"offset": offset, "limit": PAGE}), stage)
            .await
    }

    async fn partner_liked(&self, max_tracks: usize) -> Result<ImportedPlaylist, Error> {
        self.verified_liked(
            UnversionedSource::PartnerLiked,
            TrackRows::Liked,
            max_tracks,
        )
        .await
    }

    async fn api_liked(&self, max_tracks: usize) -> Result<ImportedPlaylist, Error> {
        self.verified_liked(UnversionedSource::ApiLiked, TrackRows::ApiLiked, max_tracks)
            .await
    }

    async fn verified_liked(
        &self,
        source: UnversionedSource,
        layout: TrackRows,
        cap: usize,
    ) -> Result<ImportedPlaylist, Error> {
        let mut collection = TrackCollection::default();
        self.verified_unversioned_pages(source, cap, |rows, stage| {
            collection.add_rows(rows, layout, stage)
        })
        .await?;
        Ok(collection.finish("Liked Songs".to_owned()))
    }

    async fn verified_unversioned_pages(
        &self,
        source: UnversionedSource,
        cap: usize,
        mut add: impl FnMut(&[Value], ImportStage) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let cap = cap.min(MAX_UNVERSIONED_PAGES * PAGE);
        tokio::time::timeout(UNVERSIONED_READ_TIMEOUT, async {
            let mut offset = 0;
            let mut total = None;
            let mut pages = Vec::new();
            let mut unknown_order = false;
            loop {
                let stage = source.stage(page_phase(offset));
                if pages.len() == MAX_UNVERSIONED_PAGES {
                    stage.report("page_budget_exhausted");
                    return Err(Error::TooLarge);
                }
                let response =
                    require_page(source.fetch(self, offset, stage).await, offset != 0, stage)?;
                let (data, kind) = source.data(&response, stage)?;
                let rows = page_rows(data, offset, PAGE, &mut total, cap, kind, stage)?;
                let identity = source.page_identity(rows, stage)?;
                unknown_order |= identity.has_unknown_rows;
                add(rows, stage)?;
                let end = offset + rows.len();
                pages.push((offset, identity));
                if total == Some(end) {
                    break;
                }
                offset = end;
            }
            let stage = source.stage("verification_page");
            for (offset, expected) in pages {
                let response = require_page(source.fetch(self, offset, stage).await, true, stage)?;
                let (data, kind) = source.data(&response, stage)?;
                let rows = page_rows(data, offset, PAGE, &mut total, cap, kind, stage)?;
                if source.page_identity(rows, stage)? != expected {
                    return Err(stage.incomplete("ordered_page_identity_changed"));
                }
            }
            if unknown_order {
                source
                    .stage("library_rows")
                    .report("library_order_unverified");
            }
            Ok(())
        })
        .await
        .map_err(|_| {
            source.stage("read").report("paging_timeout");
            Error::Network
        })?
    }

    async fn partner_playlist(
        &self,
        id: &str,
        max_tracks: usize,
    ) -> Result<ImportedPlaylist, Error> {
        let uri = format!("spotify:playlist:{id}");
        let mut collection = TrackCollection::default();
        let mut metadata = None;
        loop {
            let stage = ImportStage::new("partner_playlist", page_phase(collection.offset));
            let result = self
                .partner(
                    PLAYLIST_QUERY,
                    json!({
                        "uri": uri, "offset": collection.offset, "limit": PAGE,
                        "enableWatchFeedEntrypoint": false, "includeEpisodeContentRatingsV2": false
                    }),
                    stage,
                )
                .await;
            let result = require_page(result, collection.offset != 0, stage)?;
            let playlist = typed(result.get("playlistV2"), "Playlist")
                .map_err(|error| stage.report_incomplete(error, "invalid_playlist_shape"))?;
            if playlist.get("uri").and_then(nonempty) != Some(uri.as_str()) {
                return Err(stage.incomplete("playlist_identity_mismatch"));
            }
            if playlist
                .pointer("/currentUserCapabilities/canView")
                .and_then(Value::as_bool)
                == Some(false)
            {
                return Err(Error::Denied);
            }
            let name = playlist
                .get("name")
                .and_then(nonempty)
                .ok_or_else(|| stage.incomplete("invalid_playlist_name"))?;
            let revision = playlist
                .get("revisionId")
                .filter(|revision| nonempty(revision).is_some() || revision.is_number())
                .ok_or_else(|| stage.incomplete("invalid_playlist_revision"))?;
            if let Some((original_name, original_revision)) = &metadata {
                if original_revision != revision {
                    return Err(stage.incomplete("playlist_revision_changed"));
                }
                if original_name != name {
                    return Err(stage.incomplete("playlist_name_changed"));
                }
            } else {
                metadata = Some((name.to_owned(), revision.clone()));
            }
            let contents =
                typed(playlist.get("content"), "PlaylistItemsPage").map_err(|error| {
                    stage.report_incomplete(error, "invalid_playlist_content_shape")
                })?;
            if collection.add(
                contents,
                max_tracks,
                PageKind::Partner,
                TrackRows::Playlist,
                stage,
            )? {
                return Ok(collection.finish(name.to_owned()));
            }
        }
    }

    async fn api_playlist(&self, id: &str, max_tracks: usize) -> Result<ImportedPlaylist, Error> {
        let path = format!("/playlists/{id}");
        let current = format!("{path}/items");
        let classic = format!("{path}/tracks");
        let mut source = current.as_str();
        let initial = ImportStage::new("api_playlist", "initial_metadata");
        let before = self.api(&path, None, initial).await?;
        let snapshot = snapshot(&before, id, initial)?;
        let count = api_total(&before, initial)?;
        if count > max_tracks {
            initial.report("row_cap_exceeded");
            return Err(Error::TooLarge);
        }
        let mut collection = TrackCollection {
            total: Some(count),
            ..Default::default()
        };
        loop {
            let stage = ImportStage::new("api_playlist", page_phase(collection.offset));
            let page = Some((collection.offset, PAGE));
            let data = match self.api(source, page, stage).await {
                Err(Error::Unavailable) if collection.offset == 0 && source == current => {
                    stage.info("fallback_legacy_items");
                    source = &classic;
                    self.api(source, page, stage).await?
                }
                other => require_page(other, collection.offset != 0, stage)?,
            };
            if collection.add(
                &data,
                max_tracks,
                PageKind::Api,
                TrackRows::ApiPlaylist,
                stage,
            )? {
                break;
            }
        }
        let verify = ImportStage::new("api_playlist", "verification_metadata");
        let after = require_page(self.api(&path, None, verify).await, true, verify)?;
        let name = before
            .get("name")
            .and_then(nonempty)
            .ok_or_else(|| initial.incomplete("invalid_playlist_name"))?;
        if self::snapshot(&after, id, verify)? != snapshot {
            return Err(verify.incomplete("playlist_snapshot_changed"));
        }
        if api_total(&after, verify)? != count {
            return Err(verify.incomplete("playlist_total_changed"));
        }
        if after.get("name").and_then(nonempty) != Some(name) {
            return Err(verify.incomplete("playlist_name_changed"));
        }
        Ok(collection.finish(name.to_owned()))
    }
}

#[derive(Clone, Copy)]
enum UnversionedSource {
    PartnerLibrary,
    ApiLibrary,
    PartnerLiked,
    ApiLiked,
}

impl UnversionedSource {
    fn is_library(self) -> bool {
        matches!(self, Self::PartnerLibrary | Self::ApiLibrary)
    }

    fn stage(self, phase: &'static str) -> ImportStage {
        let source = match self {
            Self::PartnerLibrary => "partner_library",
            Self::ApiLibrary => "api_library",
            Self::PartnerLiked => "partner_liked",
            Self::ApiLiked => "api_liked",
        };
        ImportStage::new(source, phase)
    }

    async fn fetch(
        self,
        session: &Session,
        offset: usize,
        stage: ImportStage,
    ) -> Result<Value, Error> {
        match self {
            Self::PartnerLibrary => session.partner_library_page(offset, stage).await,
            Self::ApiLibrary => {
                session
                    .api("/me/playlists", Some((offset, PAGE)), stage)
                    .await
            }
            Self::PartnerLiked => session.partner_liked_page(offset, stage).await,
            Self::ApiLiked => session.api("/me/tracks", Some((offset, PAGE)), stage).await,
        }
    }

    fn data(self, response: &Value, stage: ImportStage) -> Result<(&Value, PageKind), Error> {
        let (path, kind) = match self {
            Self::PartnerLibrary => ("/me/libraryV3", "LibraryPage"),
            Self::PartnerLiked => ("/me/library/tracks", "UserLibraryTrackPage"),
            Self::ApiLibrary | Self::ApiLiked => {
                if !response.is_object() {
                    return Err(stage.incomplete("invalid_page_object"));
                }
                return Ok((response, PageKind::Api));
            }
        };
        let entry = response
            .pointer(path)
            .filter(|entry| entry.is_object())
            .ok_or_else(|| stage.incomplete("missing_or_invalid_partner_page_object"))?;
        let data = typed(Some(entry), kind)
            .map_err(|error| stage.report_incomplete(error, "unexpected_partner_page_type"))?;
        Ok((data, PageKind::Partner))
    }

    fn page_identity(
        self,
        rows: &[Value],
        stage: ImportStage,
    ) -> Result<OrderedPageIdentity, Error> {
        let mut hash = Sha256::new();
        let mut has_unknown_rows = false;
        for row in rows {
            let identity = match self {
                Self::PartnerLibrary => partner_library_identity(row),
                Self::ApiLibrary => api_library_identity(row),
                Self::PartnerLiked => {
                    partner_liked_identity(row).map_err(|error| error.incomplete(stage))?
                }
                Self::ApiLiked => {
                    api_liked_identity(row).map_err(|error| error.incomplete(stage))?
                }
            };
            match identity {
                Some(RowIdentity::Imported(id)) => {
                    hash.update([0]);
                    hash_identity_field(&mut hash, id);
                }
                Some(RowIdentity::Unsupported(kind, id)) => {
                    hash.update([1]);
                    hash_identity_field(&mut hash, kind);
                    hash_identity_field(&mut hash, id);
                }
                None if self.is_library() => {
                    has_unknown_rows = true;
                    hash.update([2]);
                }
                None => return Err(stage.incomplete("stable_track_identity_missing")),
            }
        }
        Ok(OrderedPageIdentity {
            digest: hash.finalize().into(),
            has_unknown_rows,
        })
    }
}

fn page_phase(offset: usize) -> &'static str {
    if offset == 0 {
        "first_page"
    } else {
        "next_page"
    }
}

#[derive(PartialEq, Eq)]
struct OrderedPageIdentity {
    digest: [u8; 32],
    has_unknown_rows: bool,
}

enum RowIdentity<'a> {
    Imported(&'a str),
    Unsupported(&'a str, &'a str),
}

fn hash_identity_field(hash: &mut Sha256, value: &str) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value.as_bytes());
}

fn spotify_uri_identity(uri: &str) -> Option<(&str, &str)> {
    let (kind, id) = uri.strip_prefix("spotify:")?.split_once(':')?;
    if id.is_empty() || id.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let valid = match kind {
        "playlist" | "track" | "episode" | "chapter" | "show" | "audiobook" => spotify_id(id),
        "collection" | "folder" => true,
        "local" => {
            let mut fields = id.split(':');
            matches!(
                (fields.next(), fields.next(), fields.next(), fields.next(), fields.next()),
                (Some(_), Some(_), Some(title), Some(duration), None)
                    if !title.is_empty() && duration.parse::<u32>().is_ok()
            )
        }
        "user" => {
            let (user, resource) = id.split_once(':')?;
            !user.is_empty()
                && (resource == "collection"
                    || resource
                        .strip_prefix("folder:")
                        .is_some_and(|id| !id.is_empty()))
        }
        _ => false,
    };
    valid.then_some((kind, id))
}

fn unsupported_uri_identity(uri: &str) -> Option<RowIdentity<'_>> {
    let (kind, id) = spotify_uri_identity(uri)?;
    Some(RowIdentity::Unsupported(kind, id))
}

fn unsupported_media_identity(uri: &str) -> Option<RowIdentity<'_>> {
    let (kind, id) = spotify_uri_identity(uri)?;
    matches!(kind, "episode" | "chapter" | "show" | "audiobook" | "local")
        .then_some(RowIdentity::Unsupported(kind, id))
}

fn partner_library_identity(row: &Value) -> Option<RowIdentity<'_>> {
    let item = row.get("item")?;
    let uri = item.pointer("/data/uri").and_then(nonempty);
    if item.get("__typename").and_then(Value::as_str) == Some("PlaylistResponseWrapper")
        && item.pointer("/data/__typename").and_then(Value::as_str) == Some("Playlist")
        && let Some(id) = uri.and_then(|uri| uri_id(uri, "spotify:playlist:"))
    {
        return Some(RowIdentity::Imported(id));
    }
    uri.and_then(unsupported_uri_identity).or_else(|| {
        item.get("_uri")
            .and_then(nonempty)
            .and_then(unsupported_uri_identity)
    })
}

fn api_library_identity(row: &Value) -> Option<RowIdentity<'_>> {
    let uri = row.get("uri").and_then(nonempty);
    if row
        .get("type")
        .is_some_and(|kind| kind.as_str() != Some("playlist"))
    {
        return uri.and_then(unsupported_uri_identity);
    }
    let id = row.get("id").and_then(nonempty).filter(|id| spotify_id(id));
    match (id, uri) {
        (Some(id), None) => Some(RowIdentity::Imported(id)),
        (id, Some(uri)) => {
            let uri = uri_id(uri, "spotify:playlist:")?;
            id.is_none_or(|id| id == uri)
                .then_some(RowIdentity::Imported(uri))
        }
        (None, None) => None,
    }
}

fn partner_liked_identity(row: &Value) -> Result<Option<RowIdentity<'_>>, TrackRowError> {
    if let Some((track, wrapper_uri)) = partner_track_data(row, "track")? {
        let (_, id) =
            graph_track_identity(track, wrapper_uri).ok_or(TrackRowError::IdentityInvalid)?;
        return Ok(Some(RowIdentity::Imported(id)));
    }
    let identity = row
        .pointer("/track/data/uri")
        .and_then(nonempty)
        .and_then(unsupported_media_identity)
        .or_else(|| {
            row.pointer("/track/_uri")
                .and_then(nonempty)
                .and_then(unsupported_media_identity)
        });
    Ok(identity)
}

fn api_liked_identity(row: &Value) -> Result<Option<RowIdentity<'_>>, TrackRowError> {
    if let Some(track) = api_track_data(row)? {
        let id = track
            .get("id")
            .and_then(nonempty)
            .ok_or(TrackRowError::IdentityInvalid)?;
        let uri = track
            .get("uri")
            .and_then(nonempty)
            .ok_or(TrackRowError::IdentityInvalid)?;
        if uri_id(uri, "spotify:track:") != Some(id) {
            return Err(TrackRowError::IdentityInvalid);
        }
        return Ok(Some(RowIdentity::Imported(id)));
    }
    Ok(api_row_item(row).and_then(|item| {
        if let Some(uri) = item.get("uri").and_then(nonempty) {
            return unsupported_media_identity(uri);
        }
        let kind = item.get("type").and_then(nonempty)?;
        let id = item
            .get("id")
            .and_then(nonempty)
            .filter(|id| spotify_id(id))?;
        matches!(kind, "episode" | "chapter" | "audiobook")
            .then_some(RowIdentity::Unsupported(kind, id))
    }))
}

fn require_page(
    result: Result<Value, Error>,
    started: bool,
    stage: ImportStage,
) -> Result<Value, Error> {
    match result {
        Err(Error::Unavailable) if started => {
            Err(stage.incomplete("unavailable_after_read_started"))
        }
        result => result,
    }
}

fn snapshot<'a>(playlist: &'a Value, id: &str, stage: ImportStage) -> Result<&'a str, Error> {
    if playlist.get("id").and_then(nonempty) != Some(id) {
        return Err(stage.incomplete("playlist_identity_mismatch"));
    }
    playlist
        .get("snapshot_id")
        .and_then(nonempty)
        .ok_or_else(|| stage.incomplete("invalid_playlist_snapshot"))
}

fn api_total(playlist: &Value, stage: ImportStage) -> Result<usize, Error> {
    let total = playlist
        .pointer("/items/total")
        .or_else(|| playlist.pointer("/tracks/total"));
    integer(total).map_err(|_| stage.incomplete("invalid_playlist_total"))
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn integer(value: Option<&Value>) -> Result<usize, Error> {
    value
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(Error::Incomplete)
}

fn typed<'a>(entry: Option<&'a Value>, kind: &str) -> Result<&'a Value, Error> {
    let entry = entry.ok_or(Error::Incomplete)?;
    match entry.get("__typename").and_then(Value::as_str) {
        Some(actual) if actual == kind => Ok(entry),
        Some("RestrictedContent" | "Forbidden" | "NotFound") => Err(Error::Denied),
        _ => Err(Error::Incomplete),
    }
}

#[derive(Clone, Copy)]
enum PageKind {
    Partner,
    Api,
}

fn page_rows<'a>(
    data: &'a Value,
    offset: usize,
    limit: usize,
    known: &mut Option<usize>,
    cap: usize,
    kind: PageKind,
    stage: ImportStage,
) -> Result<&'a [Value], Error> {
    let (page, total_key) = match kind {
        PageKind::Partner => (
            data.get("pagingInfo")
                .ok_or_else(|| stage.incomplete("missing_paging_info"))?,
            "totalCount",
        ),
        PageKind::Api => (data, "total"),
    };
    let total = integer(data.get(total_key)).map_err(|_| stage.incomplete("invalid_page_total"))?;
    if known.is_some_and(|known| known != total) {
        return Err(stage.incomplete("page_total_changed"));
    }
    if total > cap {
        stage.report("row_cap_exceeded");
        return Err(Error::TooLarge);
    }
    if matches!(kind, PageKind::Partner) && !page.is_object() {
        return Err(stage.incomplete("invalid_paging_info"));
    }
    let reported_offset =
        integer(page.get("offset")).map_err(|_| stage.incomplete("invalid_page_offset"))?;
    if reported_offset != offset {
        return Err(stage.incomplete("page_offset_mismatch"));
    }
    if offset > total {
        return Err(stage.incomplete("page_offset_exceeds_total"));
    }
    let reported_limit =
        integer(page.get("limit")).map_err(|_| stage.incomplete("invalid_page_limit"))?;
    if reported_limit > limit {
        return Err(stage.incomplete("page_limit_exceeds_request"));
    }
    if reported_limit == 0 && total > offset {
        return Err(stage.incomplete("zero_page_limit_before_end"));
    }
    if total - offset > reported_limit && reported_limit < limit / 2 {
        return Err(stage.incomplete("page_limit_below_minimum_before_end"));
    }
    let items = data
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| stage.incomplete("invalid_page_items"))?;
    if items.len() != reported_limit.min(total - offset) {
        return Err(stage.incomplete("page_item_count_mismatch"));
    }
    let end = offset + items.len();
    if let PageKind::Api = kind {
        match (data.get("next"), end < total) {
            (Some(Value::Null), false) => {}
            (Some(Value::String(next)), true) => validate_next(next, end, stage)?,
            (_, true) => return Err(stage.incomplete("missing_or_invalid_next_link")),
            _ => return Err(stage.incomplete("next_link_not_null_at_end")),
        }
    }
    *known = Some(total);
    Ok(items)
}

fn validate_next(raw: &str, offset: usize, stage: ImportStage) -> Result<(), Error> {
    let url = Url::parse(raw).map_err(|_| stage.incomplete("invalid_next_link_url"))?;
    if !is_https_host(&url, "api.spotify.com") {
        return Err(stage.incomplete("unexpected_next_link_origin"));
    }
    let mut offsets = url
        .query_pairs()
        .filter_map(|(key, value)| (key == "offset").then(|| value.parse::<usize>().ok()));
    if offsets.next() != Some(Some(offset)) || offsets.next().is_some() {
        return Err(stage.incomplete("next_link_offset_mismatch"));
    }
    Ok(())
}

#[derive(Default)]
struct TrackCollection {
    offset: usize,
    total: Option<usize>,
    tracks: Vec<Track>,
    skipped: usize,
    seen_uids: HashSet<String>,
}

#[derive(Clone, Copy)]
enum TrackRows {
    Liked,
    Playlist,
    ApiLiked,
    ApiPlaylist,
}

enum TrackRowError {
    ItemMissing,
    TypeUnrecognized,
    Unavailable,
    RestrictionPresent,
    IdentityInvalid,
    NameInvalid,
    DurationInvalid,
    ArtistsInvalid,
    SchemaInvalid,
    SkippedTypeConflict,
}

impl TrackRowError {
    fn incomplete(self, stage: ImportStage) -> Error {
        stage.incomplete(match self {
            Self::ItemMissing => "track_item_missing",
            Self::TypeUnrecognized => "track_type_unrecognized",
            Self::Unavailable => "track_unavailable",
            Self::RestrictionPresent => "track_restriction_present",
            Self::IdentityInvalid => "track_identity_invalid",
            Self::NameInvalid => "track_name_invalid",
            Self::DurationInvalid => "track_duration_invalid",
            Self::ArtistsInvalid => "track_artists_invalid",
            Self::SchemaInvalid => "track_schema_invalid",
            Self::SkippedTypeConflict => "track_skipped_type_conflict",
        })
    }
}

impl TrackCollection {
    fn add(
        &mut self,
        data: &Value,
        cap: usize,
        page: PageKind,
        layout: TrackRows,
        stage: ImportStage,
    ) -> Result<bool, Error> {
        let rows = page_rows(data, self.offset, PAGE, &mut self.total, cap, page, stage)?;
        self.add_rows(rows, layout, stage)?;
        self.offset += rows.len();
        Ok(self.total == Some(self.offset))
    }

    fn add_rows(
        &mut self,
        rows: &[Value],
        layout: TrackRows,
        stage: ImportStage,
    ) -> Result<(), Error> {
        for row in rows {
            let track = match layout {
                TrackRows::Liked => partner_item(row, "track"),
                TrackRows::Playlist => partner_item(row, "itemV2"),
                TrackRows::ApiLiked | TrackRows::ApiPlaylist => api_item(row),
            }
            .map_err(|error| error.incomplete(stage))?;
            if matches!(layout, TrackRows::Playlist)
                && let Some(uid) = row.get("uid").and_then(nonempty)
                && !self.seen_uids.insert(uid.to_owned())
            {
                return Err(stage.incomplete("duplicate_playlist_occurrence"));
            }
            if let Some(track) = track {
                self.tracks.push(track);
            } else {
                self.skipped += 1;
            }
        }
        Ok(())
    }

    fn finish(self, name: String) -> ImportedPlaylist {
        ImportedPlaylist {
            name,
            tracks: self.tracks,
            skipped: self.skipped,
        }
    }
}

fn spotify_id(id: &str) -> bool {
    id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn uri_id<'a>(uri: &'a str, stem: &str) -> Option<&'a str> {
    uri.strip_prefix(stem).filter(|id| spotify_id(id))
}

fn skipped_type(kind: &str) -> bool {
    matches!(
        kind,
        "LocalTrack" | "Episode" | "Chapter" | "Podcast" | "Audiobook"
    )
}

fn partner_item(row: &Value, field: &str) -> Result<Option<Track>, TrackRowError> {
    partner_track_data(row, field)?
        .map(|(track, wrapper_uri)| graph_track(track, wrapper_uri))
        .transpose()
}

fn partner_track_data<'a>(
    row: &'a Value,
    field: &str,
) -> Result<Option<(&'a Value, Option<&'a str>)>, TrackRowError> {
    let wrapper = row.get(field).ok_or(TrackRowError::ItemMissing)?;
    match wrapper.get("__typename").and_then(Value::as_str) {
        Some("TrackResponseWrapper") | None => {}
        Some(
            "LocalTrackResponseWrapper"
            | "EpisodeOrChapterResponseWrapper"
            | "PodcastOrAudiobookResponseWrapper",
        ) => return skip_partner_wrapper(wrapper),
        Some(kind) if skipped_type(kind) => return skip_partner_wrapper(wrapper),
        _ => return Err(TrackRowError::TypeUnrecognized),
    }
    let track = wrapper.get("data").ok_or(TrackRowError::ItemMissing)?;
    match track.get("__typename").and_then(Value::as_str) {
        Some("Track") => {
            if track
                .pointer("/playability/playable")
                .and_then(Value::as_bool)
                == Some(false)
            {
                return Err(TrackRowError::Unavailable);
            }
            if track
                .get("restrictions")
                .is_some_and(|value| !value.is_null())
            {
                return Err(TrackRowError::RestrictionPresent);
            }
            Ok(Some((track, wrapper.get("_uri").and_then(nonempty))))
        }
        Some(kind) if skipped_type(kind) => skip_partner_wrapper(wrapper),
        _ => Err(TrackRowError::TypeUnrecognized),
    }
}

fn skip_partner_wrapper(wrapper: &Value) -> Result<Option<(&Value, Option<&str>)>, TrackRowError> {
    if wrapper
        .get("_uri")
        .and_then(Value::as_str)
        .is_some_and(|uri| uri.starts_with("spotify:track:"))
        || wrapper
            .get("uri")
            .and_then(Value::as_str)
            .is_some_and(|uri| uri.starts_with("spotify:track:"))
        || wrapper.get("data").is_some_and(|data| {
            !data
                .get("__typename")
                .and_then(Value::as_str)
                .is_some_and(skipped_type)
                || data
                    .get("uri")
                    .and_then(Value::as_str)
                    .is_some_and(|uri| uri.starts_with("spotify:track:"))
        })
    {
        return Err(TrackRowError::SkippedTypeConflict);
    }
    Ok(None)
}

fn graph_track_identity<'a>(
    track: &'a Value,
    wrapper_uri: Option<&'a str>,
) -> Option<(&'a str, &'a str)> {
    let track_uri = track.get("uri").and_then(nonempty);
    if track_uri.zip(wrapper_uri).is_some_and(|(a, b)| a != b) {
        return None;
    }
    let uri = track_uri.or(wrapper_uri)?;
    Some((uri, uri_id(uri, "spotify:track:")?))
}

fn graph_track(track: &Value, wrapper_uri: Option<&str>) -> Result<Track, TrackRowError> {
    let (uri, id) =
        graph_track_identity(track, wrapper_uri).ok_or(TrackRowError::IdentityInvalid)?;
    let name = track
        .get("name")
        .and_then(nonempty)
        .ok_or(TrackRowError::NameInvalid)?;
    let ms = track
        .pointer("/trackDuration/totalMilliseconds")
        .or_else(|| track.pointer("/duration/totalMilliseconds"));
    let ms = integer(ms).map_err(|_| TrackRowError::DurationInvalid)?;
    let duration_ms = u32::try_from(ms).map_err(|_| TrackRowError::DurationInvalid)?;
    let artists = track
        .pointer("/artists/items")
        .and_then(Value::as_array)
        .ok_or(TrackRowError::ArtistsInvalid)?
        .iter()
        .map(graph_artist)
        .collect::<Result<Vec<_>, _>>()?;
    if artists.is_empty() {
        return Err(TrackRowError::ArtistsInvalid);
    }
    let album = track
        .get("albumOfTrack")
        .filter(|album| album.is_object())
        .map(|album| {
            let uri = album.get("uri").and_then(nonempty).unwrap_or_default();
            Album {
                id: uri_id(uri, "spotify:album:").unwrap_or_default().to_owned(),
                uri: uri.to_owned(),
                name: album
                    .get("name")
                    .and_then(nonempty)
                    .unwrap_or_default()
                    .to_owned(),
                images: graph_images(album.pointer("/coverArt/sources")),
                release_date: album
                    .pointer("/date/isoString")
                    .and_then(nonempty)
                    .filter(|date| {
                        date.as_bytes()
                            .get(..4)
                            .is_some_and(|year| year.iter().all(u8::is_ascii_digit))
                    })
                    .map(str::to_owned),
                ..Default::default()
            }
        });
    Ok(Track {
        id: Some(id.to_owned()),
        name: name.to_owned(),
        uri: uri.to_owned(),
        duration_ms,
        explicit: track
            .pointer("/contentRating/label")
            .and_then(Value::as_str)
            == Some("EXPLICIT"),
        artists,
        album,
        is_playable: track
            .pointer("/playability/playable")
            .and_then(Value::as_bool),
        track_number: number(track.get("trackNumber")),
        disc_number: number(track.get("discNumber")),
        external_urls: ExternalUrls {
            spotify: Some(format!("{OPEN}track/{id}")),
        },
        ..Default::default()
    })
}

fn graph_artist(artist: &Value) -> Result<ArtistRef, TrackRowError> {
    let uri = artist.get("uri").and_then(nonempty);
    let name = artist
        .pointer("/profile/name")
        .and_then(nonempty)
        .ok_or(TrackRowError::ArtistsInvalid)?;
    Ok(ArtistRef {
        id: uri
            .and_then(|uri| uri_id(uri, "spotify:artist:"))
            .map(str::to_owned),
        uri: uri.map(str::to_owned),
        name: name.to_owned(),
    })
}

fn number(value: Option<&Value>) -> Option<u32> {
    u32::try_from(value?.as_u64()?).ok()
}

fn api_row_item(row: &Value) -> Option<&Value> {
    row.get("item").or_else(|| row.get("track"))
}

fn api_track_data(row: &Value) -> Result<Option<&Value>, TrackRowError> {
    let track = api_row_item(row)
        .filter(|track| track.is_object())
        .ok_or(TrackRowError::ItemMissing)?;
    if row.get("is_local").and_then(Value::as_bool) == Some(true)
        || track.get("is_local").and_then(Value::as_bool) == Some(true)
    {
        if track
            .get("uri")
            .and_then(Value::as_str)
            .is_some_and(|uri| uri.starts_with("spotify:track:"))
        {
            return Err(TrackRowError::SkippedTypeConflict);
        }
        return Ok(None);
    }
    match track.get("type").and_then(Value::as_str) {
        Some("episode" | "chapter" | "audiobook") => {
            if track
                .get("uri")
                .and_then(Value::as_str)
                .is_some_and(|uri| uri.starts_with("spotify:track:"))
            {
                return Err(TrackRowError::SkippedTypeConflict);
            }
            Ok(None)
        }
        Some("track") => {
            if track.get("is_playable").and_then(Value::as_bool) == Some(false) {
                return Err(TrackRowError::Unavailable);
            }
            if track
                .get("restrictions")
                .is_some_and(|value| !value.is_null())
            {
                return Err(TrackRowError::RestrictionPresent);
            }
            Ok(Some(track))
        }
        _ => Err(TrackRowError::TypeUnrecognized),
    }
}

fn api_item(row: &Value) -> Result<Option<Track>, TrackRowError> {
    let Some(track) = api_track_data(row)? else {
        return Ok(None);
    };
    if number(track.get("duration_ms")).is_none() {
        return Err(TrackRowError::DurationInvalid);
    }
    let mut track: Track =
        serde_json::from_value(track.clone()).map_err(|_| TrackRowError::SchemaInvalid)?;
    if track
        .id
        .as_deref()
        .is_none_or(|id| uri_id(&track.uri, "spotify:track:") != Some(id))
    {
        return Err(TrackRowError::IdentityInvalid);
    }
    if track.name.trim().is_empty() {
        return Err(TrackRowError::NameInvalid);
    }
    if track.artists.is_empty()
        || track
            .artists
            .iter()
            .any(|artist| artist.name.trim().is_empty())
    {
        return Err(TrackRowError::ArtistsInvalid);
    }
    if let Some(album) = &mut track.album {
        album.images.retain(|image| spotify_cover(&image.url));
        if album
            .release_date
            .as_deref()
            .is_some_and(|date| !date.is_ascii())
        {
            album.release_date = None;
        }
    }
    Ok(Some(track))
}

fn liked_playlist() -> Playlist {
    Playlist {
        id: LIKED_SONGS_ID.to_owned(),
        name: "Liked Songs".to_owned(),
        uri: "spotify:collection:tracks".to_owned(),
        ..Default::default()
    }
}

fn api_library_item(row: &Value) -> Option<Playlist> {
    if row
        .get("type")
        .is_some_and(|kind| kind.as_str() != Some("playlist"))
    {
        return None;
    }
    let mut playlist = Playlist::deserialize(row).ok()?;
    if !spotify_id(&playlist.id) || playlist.name.trim().is_empty() {
        return None;
    }
    let uri = format!("spotify:playlist:{}", playlist.id);
    if !playlist.uri.is_empty() && playlist.uri != uri {
        return None;
    }
    playlist.uri = uri;
    playlist.images.retain(|image| spotify_cover(&image.url));
    Some(playlist)
}

fn partner_library_item(row: &Value) -> Result<Option<Playlist>, Error> {
    let wrapper = row.get("item").ok_or(Error::Incomplete)?;
    match wrapper.get("__typename").and_then(Value::as_str) {
        Some("PlaylistResponseWrapper") => {}
        Some("LibraryPseudoPlaylistResponseWrapper" | "LibraryFolderResponseWrapper") => {
            return Ok(None);
        }
        _ => return Err(Error::Incomplete),
    }
    let data = typed(wrapper.get("data"), "Playlist")?;
    if data
        .pointer("/currentUserCapabilities/canView")
        .and_then(Value::as_bool)
        == Some(false)
    {
        return Err(Error::Denied);
    }
    let uri = data
        .get("uri")
        .and_then(nonempty)
        .ok_or(Error::Incomplete)?;
    let id = uri_id(uri, "spotify:playlist:").ok_or(Error::Incomplete)?;
    let name = data
        .get("name")
        .and_then(nonempty)
        .ok_or(Error::Incomplete)?;
    let owner = data
        .pointer("/ownerV2/data")
        .map(|owner| Owner {
            id: owner.get("username").and_then(nonempty).map(str::to_owned),
            display_name: owner.get("name").and_then(nonempty).map(str::to_owned),
            uri: owner.get("uri").and_then(nonempty).map(str::to_owned),
        })
        .unwrap_or_default();
    let cover_groups = data.pointer("/images/items").and_then(Value::as_array);
    let images = cover_groups
        .into_iter()
        .flatten()
        .flat_map(|group| graph_images(group.get("sources")))
        .collect();
    Ok(Some(Playlist {
        id: id.to_owned(),
        name: name.to_owned(),
        uri: uri.to_owned(),
        owner,
        images,
        description: data
            .get("description")
            .and_then(nonempty)
            .map(str::to_owned),
        items_count: number(
            data.pointer("/content/totalCount")
                .or_else(|| data.get("totalCount")),
        )
        .map(|total| TrackCount { total }),
        external_urls: ExternalUrls {
            spotify: Some(format!("{OPEN}playlist/{id}")),
        },
        ..Default::default()
    }))
}

fn graph_images(value: Option<&Value>) -> Vec<Image> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|source| {
            let url = source.get("url").and_then(nonempty)?;
            spotify_cover(url).then(|| Image {
                url: url.to_owned(),
                width: number(source.get("width").or_else(|| source.get("maxWidth"))),
                height: number(source.get("height").or_else(|| source.get("maxHeight"))),
            })
        })
        .collect()
}

fn spotify_cover(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
            is_https_host(&url, host)
                && (host.ends_with(".scdn.co")
                    || host.ends_with(".spotifycdn.com")
                    || host.ends_with(".spotifycdn.net"))
        })
    })
}

fn cookie_value(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let value = trimmed.strip_prefix("sp_dc=").unwrap_or(trimmed);
    (!value.is_empty()
        && value.len() <= COOKIE_MAX
        && value
            .bytes()
            .all(|b| matches!(b, 0x21 | 0x23..=0x2b | 0x2d..=0x3a | 0x3c..=0x5b | 0x5d..=0x7e)))
    .then_some(value)
}

fn cookie_header(raw: &str) -> Result<header::HeaderValue, Error> {
    let value = cookie_value(raw).ok_or(Error::SignedOut)?;
    sensitive_header(format!("sp_dc={value}"))
}

pub fn load_cookie(path: &Path) -> Option<String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        options.custom_flags(0x0020_0000);
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(16 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 16 * 1024 {
        return None;
    }
    #[cfg(windows)]
    if let Some(protected) = bytes.strip_prefix(b"oxdp1:") {
        bytes = dpapi(protected, false).ok()?;
    }
    cookie_value(std::str::from_utf8(&bytes).ok()?).map(str::to_owned)
}

pub fn save_cookie(path: &Path, cookie: &str) -> io::Result<()> {
    let value = cookie_value(cookie).ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".spotify-session-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(fs::Permissions::from_mode(0o600));
    }
    let mut temp = builder.tempfile_in(dir)?;
    #[cfg(windows)]
    {
        temp.write_all(b"oxdp1:")?;
        temp.write_all(&dpapi(value.as_bytes(), true)?)?;
    }
    #[cfg(not(windows))]
    temp.write_all(value.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn remove_cookie(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(windows)]
fn dpapi(input: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    use std::{ffi::c_void, ptr};

    #[repr(C)]
    struct Blob {
        size: u32,
        data: *mut u8,
    }

    #[link(name = "crypt32")]
    unsafe extern "system" {
        fn CryptProtectData(
            input: *const Blob,
            description: *const u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            input: *const Blob,
            description: *mut *mut u16,
            entropy: *const Blob,
            reserved: *mut c_void,
            prompt: *mut c_void,
            flags: u32,
            output: *mut Blob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LocalFree(handle: *mut c_void) -> *mut c_void;
    }

    let source = Blob {
        size: input.len() as u32,
        data: input.as_ptr().cast_mut(),
    };
    let mut result = Blob {
        size: 0,
        data: ptr::null_mut(),
    };
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &source,
                ptr::null(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                1,
                &mut result,
            )
        } else {
            CryptUnprotectData(
                &source,
                ptr::null_mut(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                1,
                &mut result,
            )
        }
    };
    if ok == 0 || result.data.is_null() {
        return Err(io::Error::from(io::ErrorKind::PermissionDenied));
    }
    let output = unsafe {
        let output = std::slice::from_raw_parts(result.data, result.size as usize).to_vec();
        LocalFree(result.data.cast());
        output
    };
    Ok(output)
}
