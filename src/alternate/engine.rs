//! Alternate local engine: resolve, fetch, decode, and drive the session.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use tokio::sync::{Notify as FormatNotify, mpsc, watch};
use tokio::task::JoinHandle;

use super::AlternateConfig;
use super::audio::{AudioOutput, OutputStatus, RodioOutput, volume_f32};
use super::buffer::SharedAudio;
use super::decode::{DecodeHandle, FormatHint, PcmProbe, PcmSource, spawn_decoder};
use super::fetch::{self, FetchErr, FetchPolicy};
use super::hydrate::{
    MAX_TRACKS, autoplay_tracks, expand_load, known_queue, offset_index, seed_queue,
};
use super::matching::{TrackQuery, rank_candidates};
use super::provider::{MediaLookup, Resolver, StreamLookup};
use super::session::{Advance, Session};
use super::streams::{AudioStream, performance_streams};
use crate::api::ApiClient;
use crate::player::{
    EngineEvent, LoadSpec, LocalTrack, Notify, Playback, PlayerCommand, RepeatMode,
};
use crate::util::uri_kind;

const TICK: Duration = Duration::from_millis(50);
const MAX_MISS_SKIPS: u32 = 16;
const STARTUP_FORMATS_PER_LOOKUP: usize = 4;
const STARTUP_FAILOVER_AFTER: Duration = Duration::from_secs(2);
const SEEK_MATERIAL_MS: u32 = 50;
const DEVICE_BACKOFF_INITIAL: Duration = Duration::from_millis(200);
const DEVICE_BACKOFF_CAP: Duration = Duration::from_secs(8);
const PODCASTS_UNSUPPORTED: &str = "Podcasts are not supported in alternate playback.";

enum Internal {
    Command(PlayerCommand),
    Job(Job),
    Shutdown,
    #[cfg(test)]
    TestLoad {
        tracks: Vec<LocalTrack>,
        play: bool,
        /// Behave as a seeded play: the list is a single clicked track
        /// and the rest of the context arrives with `TestHydrate`.
        seeded: bool,
    },
    #[cfg(test)]
    TestHydrate {
        tracks: Vec<LocalTrack>,
    },
}

enum Job {
    Hydrated {
        token: u64,
        spec: LoadSpec,
        result: Result<Vec<LocalTrack>, String>,
    },
    Canned {
        token: u64,
        uri: String,
        bytes: Vec<u8>,
        label: String,
        video_id: String,
    },
    MatchFailed {
        token: u64,
        uri: String,
        error: String,
    },
    Ready {
        token: u64,
        uri: String,
        buffer: SharedAudio,
        label: String,
        video_id: String,
        hint: FormatHint,
    },
    TransportFailed {
        token: u64,
        uri: String,
        error: String,
    },
    Autoplay {
        seed: String,
        result: Result<Vec<LocalTrack>, String>,
    },
}

struct PendingPlay {
    pcm: Option<PcmSource>,
    decode: Option<DecodeHandle>,
    label: String,
    resolved_video_id: Option<String>,
    start_ms: u32,
    reattach: bool,
    paused: bool,
    outgoing_hint: Option<FormatHint>,
}

struct CachedMatch {
    video_id: String,
    occurrence: (u64, usize),
}

#[derive(Clone)]
struct Prefetched {
    uri: String,
    occurrence: Option<(u64, usize)>,
    token: u64,
    buffer: SharedAudio,
    hint: FormatHint,
    label: String,
    video_id: String,
}

/// A background task and the track it resolves, so one can be aborted or
/// kept on its own.
struct Spawned {
    uri: Option<String>,
    token: u64,
    handle: JoinHandle<()>,
}

struct RecentAudio {
    media: Prefetched,
    job: Option<JoinHandle<()>>,
}

const RECENT_AUDIO_LIMIT: usize = 2;

pub struct AlternateHandle {
    tx: mpsc::UnboundedSender<Internal>,
    cancel: watch::Sender<bool>,
    join: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl AlternateHandle {
    pub fn command(&self, command: PlayerCommand) -> Result<()> {
        self.tx
            .send(Internal::Command(command))
            .map_err(|_| anyhow!("alternate engine is not running"))
    }

    pub async fn shutdown(&self) {
        let _ = self.cancel.send(true);
        let _ = self.tx.send(Internal::Shutdown);
        let join = self.join.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(join) = join {
            join.abort();
            let _ = join.await;
        }
    }

    #[cfg(test)]
    fn test_load(&self, tracks: Vec<LocalTrack>, play: bool) {
        let _ = self.tx.send(Internal::TestLoad {
            tracks,
            play,
            seeded: false,
        });
    }

    #[cfg(test)]
    fn test_load_seeded(&self, tracks: Vec<LocalTrack>, play: bool) {
        let _ = self.tx.send(Internal::TestLoad {
            tracks,
            play,
            seeded: true,
        });
    }

    #[cfg(test)]
    fn test_hydrate(&self, tracks: Vec<LocalTrack>) {
        let _ = self.tx.send(Internal::TestHydrate { tracks });
    }
}

pub fn spawn(
    config: AlternateConfig,
    api: Arc<ApiClient>,
    http: reqwest::Client,
    notify: Notify,
    lookup: Arc<Resolver>,
    eq: crate::eq::SharedEq,
) -> Result<AlternateHandle, String> {
    config.validate()?;
    let lookup: Arc<dyn MediaLookup> = lookup;
    let output = Box::new(RodioOutput::open(eq).map_err(|error| error.to_string())?);
    Ok(spawn_inner(config, api, http, notify, output, lookup))
}

fn spawn_inner(
    config: AlternateConfig,
    api: Arc<ApiClient>,
    http: reqwest::Client,
    notify: Notify,
    output: Box<dyn AudioOutput + Send>,
    lookup: Arc<dyn MediaLookup>,
) -> AlternateHandle {
    let media_http = http;
    let (tx, rx) = mpsc::unbounded_channel();
    let (cancel, cancel_rx) = watch::channel(false);
    let join = tokio::spawn(run(
        config,
        api,
        media_http,
        notify,
        output,
        lookup,
        tx.clone(),
        rx,
        cancel_rx,
    ));
    AlternateHandle {
        tx,
        cancel,
        join: std::sync::Mutex::new(Some(join)),
    }
}

struct Engine {
    config: AlternateConfig,
    api: Arc<ApiClient>,
    media_http: reqwest::Client,
    notify: Notify,
    output: Box<dyn AudioOutput + Send>,
    lookup: Arc<dyn MediaLookup>,
    tx: mpsc::UnboundedSender<Internal>,
    cancel_rx: watch::Receiver<bool>,
    session: Session,
    matches: HashMap<String, CachedMatch>,
    play_generation: u64,
    jobs: Vec<Spawned>,
    /// A job started under an earlier generation that is still wanted:
    /// the prefetch adopted by a Next press, as (its token, its uri).
    adopted: Option<(u64, String)>,
    active_buffer: Option<SharedAudio>,
    active_hint: Option<FormatHint>,
    active_media: Option<Prefetched>,
    outgoing_media: Option<Prefetched>,
    recent_audio: VecDeque<RecentAudio>,
    pending: Option<PendingPlay>,
    active_pcm: Option<PcmProbe>,
    pcm_started: bool,
    overlap_uri: Option<String>,
    overlap_forward: bool,
    overlap_paused: bool,
    prefetch: Option<Prefetched>,
    /// The next track's resolve while it runs, before its `Ready` lands.
    prefetch_inflight: Option<String>,
    prefetch_key: Option<(u64, usize)>,
    unplayable: HashMap<String, ((u64, usize), String)>,
    outgoing: Option<SharedAudio>,
    miss_skips: u32,
    seeded_play: bool,
    hydrating: bool,
    load_token: u64,
    hydrate_job: Option<JoinHandle<()>>,
    truncated: bool,
    autoplay_for: Option<String>,
    device_retry_at: Option<Instant>,
    device_backoff: Duration,
}

#[allow(clippy::too_many_arguments)]
async fn run(
    config: AlternateConfig,
    api: Arc<ApiClient>,
    media_http: reqwest::Client,
    notify: Notify,
    output: Box<dyn AudioOutput + Send>,
    lookup: Arc<dyn MediaLookup>,
    tx: mpsc::UnboundedSender<Internal>,
    mut commands: mpsc::UnboundedReceiver<Internal>,
    cancel_rx: watch::Receiver<bool>,
) {
    let volume = config.volume;
    let mut engine = Engine {
        config,
        api,
        media_http,
        notify,
        output,
        lookup,
        tx,
        cancel_rx: cancel_rx.clone(),
        session: Session::new(volume),
        matches: HashMap::new(),
        play_generation: 0,
        jobs: Vec::new(),
        adopted: None,
        active_buffer: None,
        active_hint: None,
        active_media: None,
        outgoing_media: None,
        recent_audio: VecDeque::new(),
        pending: None,
        active_pcm: None,
        pcm_started: false,
        overlap_uri: None,
        overlap_forward: false,
        overlap_paused: false,
        prefetch: None,
        prefetch_inflight: None,
        prefetch_key: None,
        unplayable: HashMap::new(),
        outgoing: None,
        miss_skips: 0,
        seeded_play: false,
        hydrating: false,
        load_token: 0,
        hydrate_job: None,
        truncated: false,
        autoplay_for: None,
        device_retry_at: None,
        device_backoff: DEVICE_BACKOFF_INITIAL,
    };
    engine.output.set_volume(volume_f32(volume));
    engine.emit();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut cancel_rx = cancel_rx;

    loop {
        // While a start is pending, the decoder's own signal that it has
        // read the headers starts the output at once instead of on the
        // next 50 ms tick.
        let format_ready = engine.pending_format_ready();
        tokio::select! {
            _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                    break;
                }
            }
            command = commands.recv() => {
                match command {
                    None | Some(Internal::Shutdown) => break,
                    Some(Internal::Command(command)) => engine.handle_command(command),
                    Some(Internal::Job(job)) => engine.handle_job(job),
                    #[cfg(test)]
                    Some(Internal::TestLoad { tracks, play, seeded }) => {
                        engine.test_load(tracks, play, seeded)
                    }
                    #[cfg(test)]
                    Some(Internal::TestHydrate { tracks }) => engine.test_hydrate(tracks),
                }
            }
            _ = wait_format_ready(format_ready) => {
                engine.try_start_pending();
            }
            _ = tick.tick() => {
                engine.try_start_pending();
                engine.poll_output();
            }
        }
        if *cancel_rx.borrow() {
            break;
        }
    }
    engine.abort_jobs();
    for recent in engine.recent_audio.drain(..) {
        recent.media.buffer.cancel();
        if let Some(job) = recent.job {
            job.abort();
        }
    }
    engine.cancel_hydrate();
    engine.output.stop();
}

impl Engine {
    fn cancelled(&self) -> bool {
        *self.cancel_rx.borrow()
    }

    fn emit(&self) {
        self.emit_with_loading(false);
    }

    fn emit_with_loading(&self, loading: bool) {
        if self.cancelled() {
            return;
        }
        let mut state = self.session.snapshot();
        state.loading = loading;
        state.alternate_pcm_started = state.playback == Playback::Playing && self.pcm_started;
        (self.notify)(EngineEvent::State(state));
    }

    fn abort_jobs(&mut self) {
        for job in self.jobs.drain(..) {
            job.handle.abort();
        }
        self.adopted = None;
        self.prefetch_inflight = None;
        self.autoplay_for = None;
    }

    fn cancel_hydrate(&mut self) {
        if let Some(job) = self.hydrate_job.take() {
            job.abort();
        }
        self.hydrating = false;
        self.seeded_play = false;
        self.load_token = self.load_token.wrapping_add(1);
    }

    /// Aborts every job but the playing track's and the one resolving
    /// `keep`, whose token stays accepted through `adopted` after the
    /// generation moves on.
    fn abort_jobs_except(&mut self, keep: &str) {
        let playing = self.playing_uri();
        let mut kept = Vec::new();
        for job in self.jobs.drain(..) {
            if job.uri.as_deref() == Some(keep) || (job.uri.is_some() && job.uri == playing) {
                kept.push(job);
            } else {
                job.handle.abort();
            }
        }
        self.jobs = kept;
        self.adopted = Some((self.play_generation, keep.to_string()));
        self.autoplay_for = None;
    }

    fn abort_job(&mut self, uri: &str) {
        let mut kept = Vec::new();
        for job in self.jobs.drain(..) {
            if job.uri.as_deref() == Some(uri) {
                job.handle.abort();
            } else {
                kept.push(job);
            }
        }
        self.jobs = kept;
    }

    fn spawn_job(&mut self, uri: Option<String>, handle: JoinHandle<()>) {
        self.jobs.retain(|job| !job.handle.is_finished());
        self.jobs.push(Spawned {
            uri,
            token: self.play_generation,
            handle,
        });
    }

    fn pending_format_ready(&self) -> Option<Arc<FormatNotify>> {
        self.pending
            .as_ref()
            .and_then(|pending| pending.decode.as_ref())
            .map(DecodeHandle::format_ready)
    }

    fn bump(&mut self) -> u64 {
        self.abort_jobs();
        self.active_media = None;
        self.outgoing_media = None;
        self.active_hint = None;
        self.active_pcm = None;
        self.pcm_started = false;
        self.overlap_uri = None;
        self.overlap_paused = false;
        if let Some(prefetch) = self.prefetch.take() {
            prefetch.buffer.cancel();
        }
        if let Some(outgoing) = self.outgoing.take() {
            outgoing.cancel();
        }
        self.device_retry_at = None;
        self.device_backoff = DEVICE_BACKOFF_INITIAL;
        if let Some(buffer) = self.active_buffer.take() {
            buffer.cancel();
        }
        if let Some(pending) = self.pending.take()
            && let Some(decode) = pending.decode
        {
            decode.stop();
        }
        self.play_generation = self.play_generation.wrapping_add(1);
        self.play_generation
    }

    fn bump_jobs(&mut self) -> u64 {
        let playing = self.playing_uri();
        let mut kept = Vec::new();
        for job in self.jobs.drain(..) {
            if job.uri.is_some() && job.uri == playing {
                kept.push(job);
            } else {
                job.handle.abort();
            }
        }
        self.jobs = kept;
        self.adopted = None;
        self.prefetch_inflight = None;
        self.autoplay_for = None;
        self.play_generation = self.play_generation.wrapping_add(1);
        self.play_generation
    }

    fn keep_prefetch_job(&mut self, uri: &str) {
        let playing = self.active_media.as_ref().map(|media| media.uri.as_str());
        let mut kept = Vec::new();
        for job in self.jobs.drain(..) {
            if job.uri.as_deref() == Some(uri) || job.uri.as_deref() == playing {
                kept.push(job);
            } else {
                job.handle.abort();
            }
        }
        self.jobs = kept;
        self.adopted = Some((self.play_generation, uri.to_owned()));
        self.prefetch_inflight = None;
        self.autoplay_for = None;
        self.play_generation = self.play_generation.wrapping_add(1);
    }

    fn playing_uri(&self) -> Option<String> {
        if matches!(
            self.session.playback(),
            Playback::Playing | Playback::Paused
        ) {
            self.session.current().map(|track| track.uri.clone())
        } else {
            None
        }
    }

    fn handle_command(&mut self, command: PlayerCommand) {
        if self.hydrating
            && !self.seeded_play
            && matches!(command, PlayerCommand::Next | PlayerCommand::Previous)
        {
            self.cancel_hydrate();
        }
        match command {
            PlayerCommand::Toggle if self.hydrating && !self.seeded_play => {
                if self.session.playback() == Playback::Loading {
                    self.session.set_paused();
                } else {
                    self.session.set_loading();
                }
                self.emit();
            }
            PlayerCommand::Toggle => match self.session.toggle() {
                Advance::Stay => {
                    match self.session.playback() {
                        Playback::Paused => self.output.pause(),
                        Playback::Playing => self.output.resume(),
                        _ => {}
                    }
                    if self.overlap_uri.is_some() {
                        self.overlap_paused = self.session.playback() == Playback::Paused;
                    }
                    self.emit();
                }
                Advance::CancelLoad => {
                    self.bump();
                    self.output.stop();
                    self.emit();
                }
                other => self.follow(other),
            },
            PlayerCommand::RetryFailedAlternate {
                revision,
                uri,
                error,
            } => {
                if (!self.hydrating || self.seeded_play)
                    && self.session.retry_failed(revision, &uri, &error)
                {
                    self.bump();
                    self.output.stop();
                    self.miss_skips = 0;
                    self.unplayable.remove(&uri);
                    self.start_resolve();
                }
            }
            PlayerCommand::Next => self.skip_keep_audio(true),
            PlayerCommand::Previous => {
                if self.overlap_uri.is_none() && self.session.position_now() > 3_000 {
                    self.session.seek(0);
                    self.seek_output(0);
                    self.emit();
                    return;
                }
                self.skip_keep_audio(false);
            }
            PlayerCommand::Seek(position_ms) => {
                self.session.seek(position_ms);
                self.seek_output(self.session.position_now());
                self.emit();
            }
            PlayerCommand::Volume(volume) | PlayerCommand::VolumePreview(volume) => {
                self.session.set_volume(volume);
                self.output.set_volume(volume_f32(volume));
                self.emit();
            }
            PlayerCommand::Shuffle(enabled) => {
                self.session.set_shuffle(enabled);
                self.emit();
                self.sync_prefetch();
            }
            PlayerCommand::Repeat(mode) => {
                self.session.set_repeat(mode);
                self.emit();
                self.sync_prefetch();
            }
            PlayerCommand::Activate => self.emit(),
            PlayerCommand::Stop => {
                for recent in &self.recent_audio {
                    if recent.media.buffer.is_open() {
                        recent.media.buffer.cancel();
                        if let Some(job) = &recent.job {
                            job.abort();
                        }
                    }
                }
                self.bump();
                self.cancel_hydrate();
                self.session.stop();
                self.output.stop();
                self.emit();
            }
            PlayerCommand::AddToQueue(track) => {
                if track.is_episode || uri_kind(&track.uri) == Some("episode") {
                    self.session
                        .set_nonterminal_error(PODCASTS_UNSUPPORTED.into());
                    self.emit();
                    return;
                }
                self.session.add_to_queue(track);
                self.emit();
                self.sync_prefetch();
            }
            PlayerCommand::AddManyToQueue(tracks) => {
                self.session.add_many_to_queue(tracks);
                self.emit();
                self.sync_prefetch();
            }
            PlayerCommand::MoveQueueRowNext {
                revision,
                index,
                uri,
            } => {
                if self.session.move_queue_row_next(revision, index, &uri) {
                    self.cancel_overlap();
                    self.emit();
                    self.sync_prefetch();
                }
            }
            PlayerCommand::RemoveQueueRow {
                revision,
                index,
                uri,
            } => {
                if self.session.remove_queue_row(revision, index, &uri) {
                    self.cancel_overlap();
                    self.emit();
                    self.sync_prefetch();
                }
            }
            PlayerCommand::PlayQueueRow {
                revision,
                index,
                uri,
            } => {
                if self.session.select_queue_row(revision, index, &uri) {
                    self.seeded_play |= self.hydrating;
                    self.retain_active();
                    self.bump();
                    self.output.stop();
                    self.miss_skips = 0;
                    self.unplayable.remove(&uri);
                    self.start_resolve();
                }
            }
            PlayerCommand::Load(spec) => self.start_hydrate(spec),
        }
    }

    fn seek_output(&mut self, ms: u32) {
        if self.session.playback() == Playback::Stopped {
            return;
        }
        if let Some(pending) = &mut self.pending {
            pending.start_ms = ms;
            if let Some(decode) = &pending.decode {
                decode.seek(ms);
            }
            return;
        }
        if !self.session.can_seek_audio() {
            return;
        }
        let seek_failed = self.output.seek(ms).is_err();
        if (seek_failed || self.output.status() == OutputStatus::Ended)
            && self.active_buffer.is_some()
            && self.active_hint.is_some()
            && let Err(error) = self.reattach_pcm()
        {
            self.fail_transport(error);
        }
    }

    fn follow(&mut self, advance: Advance) {
        match advance {
            Advance::Stay => self.emit(),
            Advance::SeekZero => {
                self.seek_output(0);
                self.emit();
            }
            Advance::Stop => {
                self.output.stop();
                self.emit();
            }
            Advance::PlayCurrent => {
                let current = self.session.current().map(|track| track.uri.clone());
                if !self.current_is_unplayable()
                    && let Some(prefetch) = self.prefetch.take()
                {
                    if current.as_deref() == Some(prefetch.uri.as_str())
                        && self
                            .session
                            .current()
                            .and_then(|track| self.session.occurrence_key(track))
                            == self.prefetch_key
                    {
                        self.play_ready(prefetch, false);
                        return;
                    }
                    prefetch.buffer.cancel();
                }
                if self.prefetch_inflight.is_some()
                    && self.prefetch_inflight == current
                    && self
                        .session
                        .current()
                        .and_then(|track| self.session.occurrence_key(track))
                        == self.prefetch_key
                {
                    // The track ended while its successor's resolve was
                    // still running: wait for that one instead of
                    // starting a second.
                    self.prefetch_inflight = None;
                    self.session.set_loading();
                    self.emit();
                    return;
                }
                if let Some(stale) = self.prefetch_inflight.take() {
                    self.abort_job(&stale);
                    self.bump_jobs();
                    self.prefetch_key = None;
                }
                if let Some(target) = self.overlap_uri.take() {
                    self.overlap_paused = false;
                    if current.as_deref() == Some(target.as_str())
                        || self.session.select_uri(&target, self.overlap_forward)
                    {
                        self.session.set_loading();
                        self.emit();
                        return;
                    }
                    self.abort_job(&target);
                }
                self.start_resolve();
            }
            Advance::CancelLoad => {
                self.bump();
                self.output.stop();
                self.emit();
            }
        }
    }

    fn start_hydrate(&mut self, spec: LoadSpec) {
        self.retain_active();
        self.bump();
        self.cancel_hydrate();
        let token = self.load_token;
        self.unplayable.clear();
        self.truncated = spec.truncated;
        let seed = seed_queue(&spec);
        if seed.is_empty() {
            self.output.stop();
            self.session.load(seed, 0, false, spec.shuffle, 0);
            self.session.seek(spec.position_ms);
            if spec.play {
                self.session.set_loading();
            } else {
                self.session.set_paused();
            }
            self.emit();
        } else {
            let offset = offset_index(&spec, &seed);
            self.session
                .load(seed, offset, spec.play, spec.shuffle, spec.position_ms);
            self.seeded_play = true;
            if spec.play {
                self.start_resolve();
            } else {
                self.output.stop();
                self.emit();
            }
        }
        self.hydrating = true;
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let mut cancel_rx = self.cancel_rx.clone();
        let job = tokio::spawn(async move {
            let result = tokio::select! {
                _ = wait_cancel(&mut cancel_rx) => return,
                result = expand_load(&api, &spec) => result,
            };
            let _ = tx.send(Internal::Job(Job::Hydrated {
                token,
                spec,
                result: result.map_err(|error| error.to_string()),
            }));
        });
        self.hydrate_job = Some(job);
    }

    fn skip_keep_audio(&mut self, forward: bool) {
        let next = match &self.overlap_uri {
            Some(target) => match self
                .session
                .peek_beyond(target, self.overlap_forward, forward)
            {
                Some(track) => Some(track.clone()),
                None => return,
            },
            None if forward => self.session.peek_next().cloned(),
            None => self.session.peek_previous().cloned(),
        };
        if let Some(track) = &next
            && self.is_current(&track.uri)
            && !self.session.uri_is_ambiguous(&track.uri)
            && let Some(target) = self.overlap_uri.take()
        {
            self.overlap_paused = false;
            self.abort_job(&target);
            self.note_job_done(&target);
            self.emit();
            return;
        }
        let Some(track) = next else {
            let advance = if forward {
                self.session.skip_forward()
            } else {
                self.session.previous()
            };
            if advance != Advance::SeekZero {
                self.bump();
            }
            self.follow(advance);
            return;
        };
        if track.selected_direct
            || self.session.uri_is_ambiguous(&track.uri)
            || self.session.playback() != Playback::Playing
            || !self.session.can_seek_audio()
            || self.pending.is_some()
        {
            if let Some(target) = self.overlap_uri.clone() {
                let _ = self.session.select_uri(&target, self.overlap_forward);
            }
            let advance = if forward {
                self.session.skip_forward()
            } else {
                self.session.previous()
            };
            self.bump();
            self.output.stop();
            self.follow(advance);
            return;
        }
        if let Some(pending) = self.pending.take_if(|pending| !pending.reattach) {
            if let Some(decode) = pending.decode {
                decode.stop();
            }
            if let Some(buffer) = self.active_buffer.take() {
                buffer.cancel();
            }
            self.active_buffer = self.outgoing.take();
            self.active_hint = pending.outgoing_hint;
            self.active_media = self.outgoing_media.take();
        }
        let prefetch_matches = self.next_playable().is_some_and(|candidate| {
            !self.session.uri_is_ambiguous(&candidate.uri)
                && self.session.occurrence_key(candidate) == self.prefetch_key
        });
        if let Some(prefetch) = self.prefetch.take() {
            let reached = prefetch_matches && prefetch.uri == track.uri;
            if reached {
                self.keep_prefetch_job(&prefetch.uri);
                let _ = self.session.select_uri(&prefetch.uri, forward);
                self.play_ready(prefetch, false);
                return;
            }
            prefetch.buffer.cancel();
        }
        if let Some(inflight) = self.prefetch_inflight.clone()
            && prefetch_matches
            && inflight == track.uri
        {
            // Its resolve is already running: keep it as the transition
            // instead of aborting it and starting from the search again.
            self.prefetch_inflight = None;
            self.abort_jobs_except(&inflight);
            self.play_generation = self.play_generation.wrapping_add(1);
            self.overlap_forward = forward;
            self.overlap_uri = Some(inflight);
            return;
        }
        self.bump_jobs();
        self.overlap_forward = forward;
        self.overlap_uri = Some(track.uri.clone());
        if let Some(message) = self.unplayable_reason(&track).map(str::to_owned) {
            self.overlap_missed(message);
        } else {
            self.start_resolve_track(track, false);
        }
    }

    fn start_resolve(&mut self) {
        let Some(track) = self.session.current().cloned() else {
            self.session.stop();
            self.output.stop();
            self.emit();
            return;
        };
        if let Some(message) = self.unplayable_reason(&track).map(str::to_owned) {
            self.skip_unplayable(message);
            return;
        }
        self.start_resolve_track(track, true);
    }

    fn start_resolve_track(&mut self, track: LocalTrack, loading: bool) {
        let token = self.play_generation;
        if loading {
            self.session.set_loading();
            self.emit();
        }
        if let Some(media) = self.take_recent(&track) {
            log::debug!("alternate completed audio reused from memory");
            if self.overlap_uri.as_deref() == Some(track.uri.as_str()) {
                let paused = std::mem::take(&mut self.overlap_paused);
                let _ = self.session.select_uri(&track.uri, self.overlap_forward);
                self.overlap_uri = None;
                self.play_ready(media, paused);
            } else if loading {
                self.play_ready(media, false);
            } else {
                self.prefetch_inflight = None;
                self.prefetch = Some(media);
            }
            return;
        }
        let lookup = Arc::clone(&self.lookup);
        let http = self.media_http.clone();
        let config = self.config.clone();
        let occurrence = self.session.occurrence_for_uri(&track.uri);
        let cached = self.matches.get(&track.uri).and_then(|entry| {
            (Some(entry.occurrence) == occurrence).then(|| entry.video_id.clone())
        });
        let tx = self.tx.clone();
        let mut cancel_rx = self.cancel_rx.clone();
        let uri = track.uri.clone();
        let job = tokio::spawn(async move {
            tokio::select! {
                _ = wait_cancel(&mut cancel_rx) => {}
                _ = resolve_and_stream(
                    &config,
                    lookup.as_ref(),
                    &http,
                    cached,
                    &track,
                    token,
                    &tx,
                ) => {}
            }
        });
        self.spawn_job(Some(uri), job);
    }

    fn handle_job(&mut self, job: Job) {
        if self.cancelled() {
            return;
        }
        match job {
            Job::Hydrated {
                token,
                spec,
                result,
            } => {
                if token != self.load_token {
                    return;
                }
                self.on_hydrated(spec, result);
            }
            Job::Canned {
                token,
                uri,
                bytes,
                label,
                video_id,
            } => {
                if !self.job_accepts(token, &uri) {
                    return;
                }
                if self.overlap_uri.as_deref() == Some(uri.as_str()) {
                    let _ = self.session.select_uri(&uri, self.overlap_forward);
                    self.overlap_uri = None;
                } else if !self.is_current(&uri) {
                    self.prefetch_inflight = None;
                    return;
                }
                self.cache_match(uri, video_id.clone());
                let start = self.session.position_now();
                match self.output.play_bytes(bytes, start) {
                    Ok(info) => {
                        self.miss_skips = 0;
                        self.session.set_resolved_video(video_id);
                        self.session.set_playing(Some(label));
                        if let Some(ms) = info.duration_ms {
                            self.session.set_current_duration(ms);
                        }
                        self.emit();
                    }
                    Err(error) => self.fail_transport(format!("Couldn't decode audio: {error}")),
                }
            }
            Job::MatchFailed { token, uri, error } => {
                if !self.job_accepts(token, &uri) {
                    return;
                }
                self.matches.remove(&uri);
                self.note_job_done(&uri);
                if let Some(occurrence) = self.session.occurrence_for_uri(&uri) {
                    self.unplayable
                        .insert(uri.clone(), (occurrence, error.clone()));
                }
                if self.drop_failed_prefetch(&uri, &error) {
                    self.sync_prefetch();
                    return;
                }
                if self.overlap_uri.as_deref() == Some(uri.as_str()) {
                    self.overlap_missed(error);
                } else if self.is_current(&uri) {
                    self.fail_or_skip(error);
                }
            }
            Job::Ready {
                token,
                uri,
                buffer,
                label,
                video_id,
                hint,
            } => {
                if !self.job_accepts(token, &uri) {
                    buffer.cancel();
                    return;
                }
                self.note_job_done(&uri);
                if self.prefetch_inflight.as_deref() == Some(uri.as_str()) {
                    self.prefetch_inflight = None;
                }
                let overlapping = self.overlap_uri.as_deref() == Some(uri.as_str());
                let prefetching = !overlapping
                    && self.session.current().map(|track| track.uri.as_str()) != Some(uri.as_str())
                    && self.config.gapless
                    && self.next_playable().is_some_and(|track| track.uri == uri);
                if prefetching {
                    self.cache_match(uri.clone(), video_id.clone());
                    self.prefetch = Some(Prefetched {
                        occurrence: self.session.occurrence_for_uri(&uri),
                        uri,
                        token,
                        buffer,
                        hint,
                        label,
                        video_id,
                    });
                    return;
                }
                let paused = overlapping && std::mem::take(&mut self.overlap_paused);
                if overlapping {
                    if !self.session.select_uri(&uri, self.overlap_forward) {
                        self.session.seek(0);
                        self.session.set_loading();
                    }
                    self.overlap_uri = None;
                }
                self.play_ready(
                    Prefetched {
                        occurrence: self.session.occurrence_for_uri(&uri),
                        uri,
                        token,
                        buffer,
                        hint,
                        label,
                        video_id,
                    },
                    paused,
                );
            }
            Job::TransportFailed { token, uri, error } => {
                if !self.job_accepts(token, &uri) {
                    return;
                }
                self.matches.remove(&uri);
                self.note_job_done(&uri);
                if self.drop_failed_prefetch(&uri, &error) {
                    return;
                }
                if self.overlap_uri.as_deref() == Some(uri.as_str()) {
                    let _ = self.session.select_uri(&uri, self.overlap_forward);
                    self.fail_transport(error);
                } else if self.is_current(&uri) {
                    self.fail_transport(error);
                }
            }
            Job::Autoplay { seed, result } => {
                if self.autoplay_for.as_deref() != Some(seed.as_str()) {
                    return;
                }
                let tracks = match result {
                    Ok(tracks) => tracks,
                    Err(error) => {
                        log::warn!("alternate autoplay found nothing to add: {error}");
                        return;
                    }
                };
                if self.session.append(tracks) == 0 {
                    return;
                }
                if self.session.playback() == Playback::Stopped && self.is_current(&seed) {
                    let advance = self.session.skip_forward();
                    self.follow(advance);
                } else {
                    self.emit();
                    self.extend_queue();
                }
            }
        }
    }

    fn on_hydrated(&mut self, spec: LoadSpec, result: Result<Vec<LocalTrack>, String>) {
        self.hydrating = false;
        self.hydrate_job = None;
        let tracks = match result {
            Ok(tracks) => tracks,
            Err(error) if self.seeded_play => {
                log::warn!("alternate playback kept the known queue: {error}");
                known_queue(&spec)
            }
            Err(error) => {
                self.session.set_error(error);
                self.emit();
                return;
            }
        };
        self.miss_skips = 0;
        self.truncated = spec.truncated
            || if spec.uris.is_empty() {
                tracks.len() >= MAX_TRACKS
            } else {
                spec.uris.len() > MAX_TRACKS
            };
        let offset = offset_index(&spec, &tracks);
        if self.seeded_play {
            let prev = self.session.current().map(|track| track.uri.clone());
            let indexed = spec.offset_uri.is_none()
                && !spec.uris.is_empty()
                && tracks.len() == spec.uris.len().min(MAX_TRACKS)
                && tracks
                    .iter()
                    .zip(&spec.uris)
                    .all(|(track, uri)| &track.uri == uri);
            self.session.adopt_tracks(tracks, offset, indexed);
            let now = self.session.current().map(|track| track.uri.clone());
            if now != prev {
                self.retain_active();
                let play = matches!(
                    self.session.playback(),
                    Playback::Playing | Playback::Loading
                );
                self.bump();
                self.output.stop();
                if play {
                    self.start_resolve();
                } else {
                    self.emit();
                }
            } else {
                self.emit();
                // The clicked track may already be playing with
                // nothing after it; now that the rest of the
                // context is known, its successor can be fetched.
                self.extend_queue();
            }
        } else {
            self.session.finish_load(tracks, offset);
            if self.session.playback() == Playback::Loading {
                self.start_resolve();
            } else {
                self.output.stop();
                self.emit();
            }
        }
    }

    /// A job finished for `uri`; an adopted token is spent with it.
    fn note_job_done(&mut self, uri: &str) {
        if self.adopted.as_ref().is_some_and(|(_, kept)| kept == uri) {
            self.adopted = None;
        }
    }

    /// A failure that belongs to the next track's prefetch costs only the
    /// prefetch; the track that is playing is not touched. It is resolved
    /// again, and its miss handled, when it becomes current.
    fn drop_failed_prefetch(&mut self, uri: &str, error: &str) -> bool {
        if self.overlap_uri.as_deref() == Some(uri)
            || self.session.current().map(|track| track.uri.as_str()) == Some(uri)
        {
            return false;
        }
        let inflight = self.prefetch_inflight.as_deref() == Some(uri);
        let ready = self.prefetch.as_ref().is_some_and(|media| media.uri == uri);
        if !inflight && !ready {
            return false;
        }
        log::info!("alternate prefetch dropped: {error}");
        self.prefetch_inflight = None;
        if ready && let Some(media) = self.prefetch.take() {
            media.buffer.cancel();
        }
        self.abort_job(uri);
        true
    }

    fn job_accepts(&self, token: u64, uri: &str) -> bool {
        let adopted = self
            .adopted
            .as_ref()
            .is_some_and(|(kept_token, kept)| *kept_token == token && kept == uri);
        if token != self.play_generation && !adopted {
            return false;
        }
        if self.session.current().map(|track| track.uri.as_str()) == Some(uri) {
            return true;
        }
        if self.overlap_uri.as_deref() == Some(uri) {
            return true;
        }
        self.config.gapless
            && self.next_playable().is_some_and(|track| {
                track.uri == uri
                    && !self.session.uri_is_ambiguous(uri)
                    && self.session.occurrence_key(track) == self.prefetch_key
                    && (self.prefetch_inflight.as_deref() == Some(uri)
                        || self
                            .prefetch
                            .as_ref()
                            .is_some_and(|media| media.uri == uri && media.token == token))
            })
    }

    fn play_ready(&mut self, ready: Prefetched, paused: bool) {
        self.cache_match(ready.uri.clone(), ready.video_id.clone());
        self.outgoing_media = self.active_media.replace(ready.clone());
        self.outgoing = self.active_buffer.replace(ready.buffer.clone());
        let outgoing_hint = self.active_hint.replace(ready.hint.clone());
        let start_ms = self.session.position_now();
        match spawn_decoder(ready.buffer, ready.hint, start_ms) {
            Ok((pcm, decode)) => {
                self.pending = Some(PendingPlay {
                    pcm: Some(pcm),
                    decode: Some(decode),
                    label: ready.label,
                    resolved_video_id: Some(ready.video_id),
                    start_ms,
                    reattach: false,
                    paused,
                    outgoing_hint,
                });
                self.try_start_pending();
            }
            Err(error) => {
                if let Some(previous) = self.outgoing.take() {
                    self.active_buffer = Some(previous);
                }
                self.active_media = self.outgoing_media.take();
                self.fail_transport(format!("Couldn't decode audio: {error}"));
            }
        }
    }

    fn extend_queue(&mut self) {
        if self.session.playback() == Playback::Playing {
            self.maybe_autoplay();
        }
        self.sync_prefetch();
    }

    fn maybe_autoplay(&mut self) {
        if !self.config.autoplay
            || self.hydrating
            || self.truncated
            || self.session.repeat() != RepeatMode::Off
            || self.session.peek_next().is_some()
        {
            return;
        }
        let Some(seed) = self.session.current().cloned() else {
            return;
        };
        if self.autoplay_for.as_deref() == Some(seed.uri.as_str()) {
            return;
        }
        self.autoplay_for = Some(seed.uri.clone());
        let api = Arc::clone(&self.api);
        let tx = self.tx.clone();
        let mut cancel_rx = self.cancel_rx.clone();
        let job = tokio::spawn(async move {
            let result = tokio::select! {
                _ = wait_cancel(&mut cancel_rx) => return,
                result = autoplay_tracks(&api, &seed) => result,
            };
            let _ = tx.send(Internal::Job(Job::Autoplay {
                seed: seed.uri,
                result: result.map_err(|error| error.to_string()),
            }));
        });
        self.spawn_job(None, job);
    }

    fn maybe_prefetch_next(&mut self) {
        if !self.config.gapless
            || self.overlap_uri.is_some()
            || self.prefetch.is_some()
            || self.prefetch_inflight.is_some()
        {
            return;
        }
        let Some(next) = self.next_playable().cloned() else {
            return;
        };
        if self.is_current(&next.uri) || self.session.uri_is_ambiguous(&next.uri) {
            return;
        }
        self.prefetch_key = self
            .next_playable()
            .and_then(|track| self.session.occurrence_key(track));
        self.prefetch_inflight = Some(next.uri.clone());
        self.start_resolve_track(next, false);
    }

    /// Points the prefetch at whatever follows the current track now:
    /// after the queue, shuffle or repeat changed, or the context arrived.
    /// A prefetch for a track that no longer comes next is dropped; one is
    /// started when the current track is already going and none is held.
    fn sync_prefetch(&mut self) {
        if self
            .overlap_uri
            .as_deref()
            .is_some_and(|uri| self.session.uri_is_ambiguous(uri))
        {
            self.cancel_overlap();
        }
        if !self.config.gapless {
            return;
        }
        let next = self.next_playable().and_then(|track| {
            (!self.session.uri_is_ambiguous(&track.uri))
                .then(|| (track.uri.clone(), self.session.occurrence_key(track)))
        });
        let next_uri = next.as_ref().map(|(uri, _)| uri.as_str());
        let next_key = next.as_ref().and_then(|(_, key)| *key);
        let stale_ready = self.prefetch.as_ref().is_some_and(|ready| {
            Some(ready.uri.as_str()) != next_uri || self.prefetch_key != next_key
        });
        let stale_inflight = self.prefetch_inflight.as_ref().is_some_and(|inflight| {
            Some(inflight.as_str()) != next_uri || self.prefetch_key != next_key
        });
        if stale_ready && let Some(stale) = self.prefetch.take() {
            stale.buffer.cancel();
            self.retire_queue_job(&stale.uri);
        }
        if stale_inflight && let Some(inflight) = self.prefetch_inflight.take() {
            self.retire_queue_job(&inflight);
        }
        if self.pending.is_none()
            && self.active_buffer.is_some()
            && self.session.playback() != Playback::Loading
        {
            self.maybe_prefetch_next();
        }
    }

    fn cancel_overlap(&mut self) {
        if let Some(uri) = self.overlap_uri.take() {
            self.retire_queue_job(&uri);
            self.overlap_paused = false;
            if self.session.playback() == Playback::Loading && self.is_current(&uri) {
                self.start_resolve();
            }
        }
    }

    fn retire_queue_job(&mut self, uri: &str) {
        self.abort_job(uri);
        self.note_job_done(uri);
        if self.adopted.is_none()
            && let Some(current) = self.session.current()
            && current.uri != uri
        {
            self.adopted = Some((self.play_generation, current.uri.clone()));
        }
        self.play_generation = self.play_generation.wrapping_add(1);
    }

    fn retain_active(&mut self) {
        if let Some(media) = self.active_media.take() {
            self.retain_media(media);
        }
        if let Some(media) = self.outgoing_media.take() {
            self.retain_media(media);
        }
        self.active_buffer = None;
        self.outgoing = None;
    }

    fn retain_media(&mut self, media: Prefetched) {
        if media.buffer.filled_bytes() == 0 || !media.buffer.is_open() && !media.buffer.is_closed()
        {
            return;
        }
        let job = self
            .jobs
            .iter()
            .position(|job| job.uri.as_deref() == Some(&media.uri) && job.token == media.token)
            .map(|index| self.jobs.swap_remove(index).handle);
        if media.buffer.is_open() && job.is_none() {
            media.buffer.cancel();
            return;
        }
        let mut kept = VecDeque::new();
        for recent in self.recent_audio.drain(..) {
            if recent.media.uri == media.uri {
                recent.media.buffer.cancel();
                if let Some(job) = recent.job {
                    job.abort();
                }
            } else {
                kept.push_back(recent);
            }
        }
        self.recent_audio = kept;
        self.recent_audio.push_front(RecentAudio { media, job });
        while self.recent_audio.len() > RECENT_AUDIO_LIMIT {
            if let Some(old) = self.recent_audio.pop_back() {
                old.media.buffer.cancel();
                if let Some(job) = old.job {
                    job.abort();
                }
            }
        }
    }

    fn take_recent(&mut self, track: &LocalTrack) -> Option<Prefetched> {
        self.recent_audio
            .retain(|recent| recent.media.buffer.is_open() || recent.media.buffer.is_closed());
        let index = self.recent_audio.iter().position(|recent| {
            recent.media.uri == track.uri
                && recent.media.occurrence.is_some()
                && recent.media.occurrence == self.session.occurrence_for_uri(&track.uri)
                && recent.media.buffer.is_closed()
                && track
                    .video_id
                    .as_ref()
                    .is_none_or(|id| id == &recent.media.video_id)
        })?;
        self.recent_audio.remove(index).map(|recent| recent.media)
    }

    fn cache_match(&mut self, uri: String, video_id: String) {
        if !video_id.is_empty()
            && let Some(occurrence) = self.session.occurrence_for_uri(&uri)
        {
            self.matches.insert(
                uri,
                CachedMatch {
                    video_id,
                    occurrence,
                },
            );
        }
    }

    fn try_start_pending(&mut self) {
        let decode_error = self
            .pending
            .as_ref()
            .and_then(|pending| pending.decode.as_ref())
            .and_then(DecodeHandle::error);
        if let Some(message) = decode_error {
            self.pending = None;
            self.fail_transport(format!("Couldn't decode audio: {message}"));
            return;
        }
        if matches!(self.output.status(), OutputStatus::DeviceLost) {
            return;
        }
        let ready = self
            .pending
            .as_ref()
            .and_then(|pending| pending.decode.as_ref())
            .is_some_and(|decode| decode.format().is_some());
        if !ready {
            return;
        }
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        let (Some(pcm), Some(decode)) = (pending.pcm.take(), pending.decode.take()) else {
            return;
        };
        let now = self.session.position_now();
        if now.abs_diff(pending.start_ms) >= SEEK_MATERIAL_MS {
            decode.seek(now);
        }
        let probe = pcm.probe();
        let paused = if pending.reattach {
            self.session.playback() == Playback::Paused
        } else {
            pending.paused
        };
        match self.output.play_pcm(pcm, decode, paused) {
            Ok(_) if pending.reattach => {
                self.active_pcm = Some(probe);
                match self.session.playback() {
                    Playback::Paused => self.output.pause(),
                    Playback::Playing => {
                        self.session.resume_clock();
                        self.emit();
                    }
                    _ => {}
                }
            }
            Ok(info) => {
                self.miss_skips = 0;
                if let Some(previous) = self.outgoing.take() {
                    if let Some(media) = self.outgoing_media.take() {
                        self.retain_media(media);
                    } else {
                        previous.cancel();
                    }
                }
                if let Some(id) = pending.resolved_video_id {
                    self.session.set_resolved_video(id);
                }
                self.session.set_playing(Some(pending.label));
                if pending.paused {
                    self.output.pause();
                    self.session.set_paused();
                }
                self.active_pcm = Some(probe);
                self.pcm_started = false;
                if let Some(ms) = info.duration_ms {
                    self.session.set_current_duration(ms);
                }
                self.adopt_media_duration();
                self.emit();
                self.extend_queue();
            }
            Err(error) => self.fail_transport(format!("Couldn't start audio: {error}")),
        }
    }

    fn fail_or_skip(&mut self, message: String) {
        self.output.stop();
        let skipping = self.config.skip_on_miss
            && self
                .session
                .current()
                .is_some_and(|track| !track.selected_direct)
            && self.miss_skips < MAX_MISS_SKIPS
            && self.session.peek_ahead(1).is_some();
        if skipping {
            self.miss_skips = self.miss_skips.saturating_add(1);
            let advance = self.session.fail_next();
            self.follow(advance);
        } else {
            self.session.set_error(message);
            self.emit();
        }
    }

    fn is_current(&self, uri: &str) -> bool {
        self.session.current().is_some_and(|track| track.uri == uri)
    }

    fn unplayable_reason(&self, track: &LocalTrack) -> Option<&str> {
        if track.is_episode {
            Some(PODCASTS_UNSUPPORTED)
        } else if track.selected_direct || self.session.uri_is_ambiguous(&track.uri) {
            None
        } else {
            self.unplayable
                .get(&track.uri)
                .and_then(|(occurrence, message)| {
                    (Some(*occurrence) == self.session.occurrence_for_uri(&track.uri))
                        .then_some(message.as_str())
                })
        }
    }

    fn current_is_unplayable(&self) -> bool {
        self.session
            .current()
            .is_some_and(|track| self.unplayable_reason(track).is_some())
    }

    fn playable_ahead(&self) -> Option<&LocalTrack> {
        (1..)
            .map_while(|steps| self.session.peek_ahead(steps))
            .find(|track| self.unplayable_reason(track).is_none())
    }

    fn next_playable(&self) -> Option<&LocalTrack> {
        self.session
            .peek_next()
            .filter(|track| self.unplayable_reason(track).is_none())
            .or_else(|| self.playable_ahead())
    }

    fn skip_unplayable(&mut self, message: String) {
        if !self.config.skip_on_miss {
            self.fail_or_skip(message);
            return;
        }
        self.output.stop();
        match self.session.fail_next() {
            Advance::PlayCurrent => self.follow(Advance::PlayCurrent),
            _ => {
                self.session.set_error(message);
                self.emit();
            }
        }
    }

    fn overlap_missed(&mut self, message: String) {
        if let Some(uri) = self.overlap_uri.take() {
            let _ = self.session.select_uri(&uri, self.overlap_forward);
        }
        self.overlap_paused = false;
        if self.overlap_forward {
            self.fail_or_skip(message);
        } else {
            self.output.stop();
            self.session.set_error(message);
            self.emit();
        }
    }

    fn fail_transport(&mut self, message: String) {
        self.bump();
        self.output.stop();
        self.session.set_error(message);
        self.emit();
    }

    /// The matched audio's own length, once the decoder has read its
    /// headers. Spotify's duration belongs to a different recording; the
    /// bar, and seeks on it, follow what is actually playing.
    fn adopt_media_duration(&mut self) {
        let Some(ms) = self
            .active_pcm
            .as_ref()
            .and_then(|probe| probe.duration_ms())
        else {
            return;
        };
        if self.session.set_current_duration(ms) {
            self.emit();
        }
    }

    fn poll_output(&mut self) {
        self.adopt_media_duration();
        match self.output.status() {
            OutputStatus::DeviceLost => self.handle_device_lost(),
            _ if self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.reattach) => {}
            OutputStatus::Buffering if self.session.playback() == Playback::Playing => {
                self.freeze_output_clock();
            }
            OutputStatus::Playing if self.session.playback() == Playback::Playing => {
                let started =
                    !self.pcm_started && self.active_pcm.as_ref().is_some_and(PcmProbe::started);
                self.pcm_started |= started;
                let resume = !self.session.clock_running();
                if resume {
                    self.session.resume_clock();
                }
                if started || resume {
                    self.emit();
                }
            }
            OutputStatus::Ended if self.session.playback() == Playback::Playing => {
                let advance = self.session.on_ended();
                if self.session.repeat() == RepeatMode::Track && self.replay_active() {
                    return;
                }
                self.follow(advance);
            }
            OutputStatus::Failed(message) if self.session.playback() == Playback::Playing => {
                self.fail_transport(message);
            }
            OutputStatus::Playing
            | OutputStatus::Buffering
            | OutputStatus::Ended
            | OutputStatus::Failed(_) => {}
        }
    }

    fn replay_active(&mut self) -> bool {
        if self.pending.is_some() || self.overlap_uri.is_some() {
            return false;
        }
        let (Some(buffer), Some(hint)) = (self.active_buffer.clone(), self.active_hint.clone())
        else {
            return false;
        };
        let Ok((pcm, decode)) = spawn_decoder(buffer, hint, 0) else {
            return false;
        };
        self.pending = Some(PendingPlay {
            pcm: Some(pcm),
            decode: Some(decode),
            label: self.session.source_label().unwrap_or_default().to_string(),
            resolved_video_id: None,
            start_ms: 0,
            reattach: false,
            paused: false,
            outgoing_hint: None,
        });
        self.emit();
        self.try_start_pending();
        true
    }

    fn freeze_output_clock(&mut self) {
        if self.session.clock_running() {
            self.session.freeze_clock();
            self.emit();
        }
    }

    fn handle_device_lost(&mut self) {
        let was_started = std::mem::take(&mut self.pcm_started);
        if self.session.clock_running() {
            self.freeze_output_clock();
        } else if was_started && self.session.playback() == Playback::Playing {
            self.emit();
        }
        if let Some(at) = self.device_retry_at
            && Instant::now() < at
        {
            return;
        }
        match self.output.recover() {
            Ok(()) => {
                self.device_retry_at = None;
                self.device_backoff = DEVICE_BACKOFF_INITIAL;
                if self.active_buffer.is_some()
                    && self.pending.is_none()
                    && let Err(error) = self.reattach_pcm()
                {
                    self.fail_transport(error);
                }
            }
            Err(_) => {
                self.device_retry_at = Some(Instant::now() + self.device_backoff);
                self.device_backoff = self
                    .device_backoff
                    .saturating_mul(2)
                    .min(DEVICE_BACKOFF_CAP);
            }
        }
    }

    fn reattach_pcm(&mut self) -> Result<(), String> {
        let buffer = self
            .active_buffer
            .clone()
            .ok_or_else(|| "Couldn't start audio.".to_string())?;
        let hint = self
            .active_hint
            .clone()
            .ok_or_else(|| "Couldn't start audio.".to_string())?;
        let pos = self.session.position_now();
        let (pcm, decode) = spawn_decoder(buffer, hint, pos)
            .map_err(|error| format!("Couldn't decode audio: {error}"))?;
        self.pcm_started = false;
        self.pending = Some(PendingPlay {
            pcm: Some(pcm),
            decode: Some(decode),
            label: String::new(),
            resolved_video_id: None,
            start_ms: pos,
            reattach: true,
            paused: false,
            outgoing_hint: None,
        });
        self.try_start_pending();
        Ok(())
    }

    #[cfg(test)]
    fn test_load(&mut self, tracks: Vec<LocalTrack>, play: bool, seeded: bool) {
        self.bump();
        self.cancel_hydrate();
        self.unplayable.clear();
        self.miss_skips = 0;
        self.session.load(tracks, 0, play, Some(false), 0);
        self.seeded_play = seeded;
        if play {
            self.start_resolve();
        } else {
            self.emit();
        }
    }

    /// The rest of a seeded context arriving, as `Job::Hydrated` would
    /// deliver it for the current generation.
    #[cfg(test)]
    fn test_hydrate(&mut self, tracks: Vec<LocalTrack>) {
        let spec = LoadSpec {
            context_uri: None,
            uris: tracks.iter().map(|track| track.uri.clone()).collect(),
            offset_uri: self.session.current().map(|track| track.uri.clone()),
            offset_index: None,
            position_ms: 0,
            play: true,
            shuffle: Some(false),
            repeat: crate::player::RepeatMode::Off,
            known_tracks: Vec::new(),
            truncated: false,
        };
        self.on_hydrated(spec, Ok(tracks));
    }
}

async fn wait_format_ready(notify: Option<Arc<FormatNotify>>) {
    match notify {
        Some(notify) => notify.notified().await,
        None => std::future::pending().await,
    }
}

async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

fn chosen_recording_error(error: &str) -> String {
    let period = if error.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!(
        "Couldn’t play the chosen YouTube recording: {error}{period} Check the link or choose another recording."
    )
}

#[allow(clippy::too_many_arguments)]
async fn resolve_and_stream(
    config: &AlternateConfig,
    lookup: &dyn MediaLookup,
    http: &reqwest::Client,
    cached_id: Option<String>,
    track: &LocalTrack,
    token: u64,
    tx: &mpsc::UnboundedSender<Internal>,
) {
    let send = |job: Job| {
        let _ = tx.send(Internal::Job(job));
    };
    let started = Instant::now();
    let query = TrackQuery {
        title: track.title.clone(),
        artists: track.artists.clone(),
        duration_ms: (track.duration_ms > 0).then_some(track.duration_ms),
    };
    let chosen = track
        .video_id
        .clone()
        .filter(|id| !id.is_empty())
        .or(cached_id);
    let mut resolved = None;
    if let Some(id) = chosen.clone() {
        match lookup.streams(&id).await {
            Ok(value) => resolved = Some((id, value)),
            Err(error) => {
                lookup.forget(&query, &id);
                if track.selected_direct && track.video_id.as_deref() == Some(id.as_str()) {
                    send(Job::TransportFailed {
                        token,
                        uri: track.uri.clone(),
                        error: chosen_recording_error(&error),
                    });
                    return;
                }
                log::info!("recording {id} stopped streaming: {error}; searching again");
            }
        }
    }
    let (video_id, resolved) = match resolved {
        Some(value) => value,
        None => {
            let Some(video_id) = search_video_id(config, lookup, &query, track, token, tx).await
            else {
                return;
            };
            match lookup.streams(&video_id).await {
                Ok(value) => (video_id, value),
                Err(error) => {
                    lookup.forget(&query, &video_id);
                    send(Job::TransportFailed {
                        token,
                        uri: track.uri.clone(),
                        error,
                    });
                    return;
                }
            }
        }
    };
    log::debug!(
        "alternate media lookup finished in {} ms",
        started.elapsed().as_millis()
    );
    if let Some(bytes) = lookup.canned_audio() {
        send(Job::Canned {
            token,
            uri: track.uri.clone(),
            bytes,
            label: "test match · not Spotify audio".into(),
            video_id: video_id.clone(),
        });
        return;
    }
    let job = StreamJob {
        lookup,
        http,
        track,
        video_id: &video_id,
        token,
        tx,
        started,
        progressive: config.playback_mode == crate::settings::AlternatePlaybackMode::Performance,
    };
    let result = if job.progressive {
        job.performance(resolved).await
    } else if let Some(stream) = resolved.selected() {
        job.play(stream, resolved.provider.label(), false)
            .await
            .map_err(|(_, error)| error)
    } else {
        Err(no_audio())
    };
    if let Err(error) = result
        && !matches!(error, FetchErr::Cancelled)
    {
        lookup.forget(&query, &video_id);
        let error = error.into_string();
        send(Job::TransportFailed {
            token,
            uri: track.uri.clone(),
            error: if track.selected_direct && track.video_id.as_deref() == Some(video_id.as_str())
            {
                chosen_recording_error(&error)
            } else {
                error
            },
        });
    }
}

fn no_audio() -> FetchErr {
    FetchErr::Permanent("No compatible direct audio available for this recording.".into())
}

struct StreamJob<'a> {
    lookup: &'a dyn MediaLookup,
    http: &'a reqwest::Client,
    track: &'a LocalTrack,
    video_id: &'a str,
    token: u64,
    tx: &'a mpsc::UnboundedSender<Internal>,
    started: Instant,
    progressive: bool,
}

impl StreamJob<'_> {
    async fn performance(&self, mut resolved: StreamLookup) -> Result<(), FetchErr> {
        let mut tried = HashSet::new();
        let mut last_error = no_audio();
        let mut retry: Option<(AudioStream, &'static str)> = None;
        for allow_fallback in [true, false] {
            let mut renew = false;
            let other_provider =
                allow_fallback && self.lookup.has_other_stream_provider(resolved.provider);
            let label = resolved.provider.label();
            let streams: Vec<_> = performance_streams(&resolved.streams)
                .into_iter()
                .filter(|stream| tried.insert(stream.url.clone()))
                .take(STARTUP_FORMATS_PER_LOOKUP)
                .collect();
            let mut streams = streams.into_iter().peekable();
            while let Some(stream) = streams.next() {
                let other_route = other_provider || retry.is_some() || streams.peek().is_some();
                match self.play(stream, label, other_route).await {
                    Ok(()) => return Ok(()),
                    Err((true, error) | (false, error @ FetchErr::Cancelled)) => return Err(error),
                    Err((false, error)) => {
                        renew |= matches!(error, FetchErr::Expired);
                        if matches!(error, FetchErr::Transient(_, None)) && retry.is_none() {
                            retry = Some((stream.clone(), label));
                        }
                        last_error = error;
                    }
                }
            }
            if !allow_fallback {
                break;
            }
            match self
                .lookup
                .startup_fallback(self.video_id, resolved.provider, renew)
                .await
            {
                Ok(Some(fallback)) => resolved = fallback,
                Ok(None) => break,
                Err(error) => {
                    log::debug!("alternate startup fallback did not resolve: {error}");
                    break;
                }
            }
        }
        if let Some((stream, label)) = retry {
            return self
                .play(&stream, label, false)
                .await
                .map_err(|(_, error)| error);
        }
        Err(last_error)
    }

    async fn play(
        &self,
        stream: &AudioStream,
        label: &str,
        other_route: bool,
    ) -> Result<(), (bool, FetchErr)> {
        let hint = FormatHint::from_labels(
            stream.format.as_deref(),
            stream.mime.as_deref(),
            Some(stream.url.as_str()),
        );
        let buffer = SharedAudio::new(None).map_err(|error| (true, FetchErr::Permanent(error)))?;
        let mut ready_sent = false;
        let mut on_ready = || {
            if ready_sent || (!self.progressive && !buffer.is_closed()) {
                return;
            }
            ready_sent = true;
            log::debug!(
                "alternate audio ready in {} ms ({} bytes received)",
                self.started.elapsed().as_millis(),
                buffer.filled_bytes()
            );
            if self
                .tx
                .send(Internal::Job(Job::Ready {
                    token: self.token,
                    uri: self.track.uri.clone(),
                    buffer: buffer.clone(),
                    label: label.to_string(),
                    video_id: self.video_id.to_string(),
                    hint: hint.clone(),
                }))
                .is_err()
            {
                buffer.cancel();
            }
        };
        let result = if let Some(script) = self.lookup.scripted_body() {
            fetch::fetch_scripted(&buffer, script, &mut on_ready)
                .await
                .map_err(|error| {
                    if error == "cancelled" {
                        FetchErr::Cancelled
                    } else {
                        FetchErr::Permanent(error)
                    }
                })
        } else {
            fetch::fetch_inner(
                self.http,
                stream.url.clone(),
                stream.http_headers.clone(),
                &buffer,
                &mut on_ready,
                FetchPolicy {
                    count_refresh_time_in_backoff: self.progressive,
                    progressive_start: self.progressive,
                    startup_deadline: other_route
                        .then(|| tokio::time::Instant::now() + STARTUP_FAILOVER_AFTER),
                    ..FetchPolicy::production()
                },
                Some(self.lookup),
                Some(self.video_id),
                Some(&hint),
            )
            .await
        };
        match result {
            Ok(()) => {
                on_ready();
                Ok(())
            }
            Err(error) => {
                if ready_sent && !matches!(error, FetchErr::Cancelled) {
                    buffer.fail(match &error {
                        FetchErr::Permanent(message) | FetchErr::Transient(message, _) => {
                            message.clone()
                        }
                        _ => "Matched audio host refused the request.".into(),
                    });
                }
                Err((ready_sent, error))
            }
        }
    }
}

async fn search_video_id(
    config: &AlternateConfig,
    lookup: &dyn MediaLookup,
    query: &TrackQuery,
    track: &LocalTrack,
    token: u64,
    tx: &mpsc::UnboundedSender<Internal>,
) -> Option<String> {
    let uri = track.uri.clone();
    let title = track.title.clone();
    let artists = track.artist_names();
    match lookup.search(query, config.min_score).await {
        Ok(candidates) => match rank_candidates(query, &candidates, config.min_score) {
            Some(ranked) => Some(ranked.candidate.id),
            None => {
                let _ = tx.send(Internal::Job(Job::MatchFailed {
                    token,
                    uri,
                    error: format!("No confident match for {title} — {artists}"),
                }));
                None
            }
        },
        Err(error) => {
            let _ = tx.send(Internal::Job(Job::TransportFailed { token, uri, error }));
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alternate::decode::{
        DecodeHandle, PcmSource, wait_matching_sample, wait_nonzero_sample,
    };
    use crate::alternate::provider::ScriptedBody;
    use crate::player::LocalTrack;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::oneshot;

    struct RecordingOutput {
        plays: Arc<AtomicUsize>,
        resumes: Arc<AtomicUsize>,
        pauses: Arc<AtomicUsize>,
    }

    impl AudioOutput for RecordingOutput {
        fn play_bytes(
            &mut self,
            _bytes: Vec<u8>,
            _start_ms: u32,
        ) -> Result<super::super::audio::PlayInfo> {
            self.plays.fetch_add(1, Ordering::SeqCst);
            Ok(super::super::audio::PlayInfo {
                duration_ms: Some(1_000),
            })
        }
        fn pause(&mut self) {
            self.pauses.fetch_add(1, Ordering::SeqCst);
        }
        fn resume(&mut self) {
            self.resumes.fetch_add(1, Ordering::SeqCst);
        }
        fn stop(&mut self) {}
        fn seek(&mut self, _ms: u32) -> Result<()> {
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) {}
        fn play_pcm(
            &mut self,
            _source: super::super::decode::PcmSource,
            _decode: super::super::decode::DecodeHandle,
            _paused: bool,
        ) -> Result<super::super::audio::PlayInfo> {
            self.plays.fetch_add(1, Ordering::SeqCst);
            Ok(super::super::audio::PlayInfo {
                duration_ms: Some(1_000),
            })
        }
        fn status(&self) -> super::super::audio::OutputStatus {
            super::super::audio::OutputStatus::Playing
        }
    }

    struct CaptureOutput {
        plays: Arc<AtomicUsize>,
        pcm: Arc<Mutex<Option<PcmSource>>>,
        decode: Arc<Mutex<Option<DecodeHandle>>>,
        start_ms: Arc<Mutex<Vec<u32>>>,
    }

    impl AudioOutput for CaptureOutput {
        fn play_bytes(
            &mut self,
            _bytes: Vec<u8>,
            start_ms: u32,
        ) -> Result<super::super::audio::PlayInfo> {
            self.start_ms
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(start_ms);
            self.plays.fetch_add(1, Ordering::SeqCst);
            Ok(super::super::audio::PlayInfo {
                duration_ms: Some(1_000),
            })
        }
        fn pause(&mut self) {}
        fn resume(&mut self) {}
        fn stop(&mut self) {}
        fn seek(&mut self, ms: u32) -> Result<()> {
            if let Some(decode) = self
                .decode
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_ref()
            {
                decode.seek(ms);
            }
            self.start_ms
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(ms);
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) {}
        fn play_pcm(
            &mut self,
            source: PcmSource,
            decode: DecodeHandle,
            _paused: bool,
        ) -> Result<super::super::audio::PlayInfo> {
            *self.pcm.lock().unwrap_or_else(|p| p.into_inner()) = Some(source);
            *self.decode.lock().unwrap_or_else(|p| p.into_inner()) = Some(decode);
            self.plays.fetch_add(1, Ordering::SeqCst);
            Ok(super::super::audio::PlayInfo {
                duration_ms: Some(1_000),
            })
        }
        fn status(&self) -> super::super::audio::OutputStatus {
            super::super::audio::OutputStatus::Playing
        }
    }

    struct HoldLookup {
        hold: Mutex<Option<oneshot::Receiver<()>>>,
        audio: Vec<u8>,
    }

    impl MediaLookup for HoldLookup {
        fn search(
            &self,
            _query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            let rx = self.hold.lock().unwrap_or_else(|p| p.into_inner()).take();
            Box::pin(async move {
                if let Some(rx) = rx {
                    let _ = rx.await;
                }
                Ok(vec![super::super::matching::Candidate {
                    id: "dQw4w9WgXcQ".into(),
                    title: "Song".into(),
                    uploader: "Artist - Topic".into(),
                    duration_ms: Some(1_000),
                }])
            })
        }

        fn streams(
            &self,
            _id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            Box::pin(async {
                Ok(super::super::provider::StreamLookup {
                    streams: vec![super::super::streams::AudioStream {
                        url: "https://example.invalid/a.m4a".into(),
                        mime: Some("audio/mp4".into()),
                        codec: Some("mp4a.40.2".into()),
                        format: Some("m4a".into()),
                        bitrate: Some(128_000),
                        video_only: false,
                        quality: None,
                        http_headers: Vec::new(),
                    }],
                    provider: super::super::provider::ProviderKind::YtDlpYoutube,
                })
            })
        }

        fn canned_audio(&self) -> Option<Vec<u8>> {
            Some(self.audio.clone())
        }
    }

    fn track(title: &str) -> LocalTrack {
        LocalTrack {
            uri: format!("spotify:track:{title}"),
            title: title.into(),
            artists: vec!["Artist".into()],
            album: "Album".into(),
            duration_ms: 1_000,
            ..LocalTrack::default()
        }
    }

    fn test_config() -> AlternateConfig {
        AlternateConfig {
            playback_mode: crate::settings::AlternatePlaybackMode::Performance,
            piped_api_base: Some("https://piped.example".into()),
            ytdlp_path: None,
            min_score: 0.1,
            skip_on_miss: false,
            gapless: false,
            autoplay: false,
            volume: 1000,
        }
    }

    #[tokio::test]
    async fn stale_resolve_after_stop_does_not_play() {
        let (hold_tx, hold_rx) = oneshot::channel();
        let plays = Arc::new(AtomicUsize::new(0));
        let output = RecordingOutput {
            plays: Arc::clone(&plays),
            resumes: Arc::new(AtomicUsize::new(0)),
            pauses: Arc::new(AtomicUsize::new(0)),
        };
        let lookup = Arc::new(HoldLookup {
            hold: Mutex::new(Some(hold_rx)),
            audio: vec![1, 2, 3],
        });
        let handle = spawn_inner(
            test_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(|_| {}),
            Box::new(output),
            lookup,
        );
        handle.test_load(vec![track("a")], true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        handle.command(PlayerCommand::Stop).unwrap();
        let _ = hold_tx.send(());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(plays.load(Ordering::SeqCst), 0);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn pause_resume_does_not_play_bytes_again() {
        let plays = Arc::new(AtomicUsize::new(0));
        let resumes = Arc::new(AtomicUsize::new(0));
        let pauses = Arc::new(AtomicUsize::new(0));
        let output = RecordingOutput {
            plays: Arc::clone(&plays),
            resumes: Arc::clone(&resumes),
            pauses: Arc::clone(&pauses),
        };
        let lookup = Arc::new(HoldLookup {
            hold: Mutex::new(None),
            audio: vec![1, 2, 3],
        });
        let handle = spawn_inner(
            test_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(|_| {}),
            Box::new(output),
            lookup,
        );
        handle.test_load(vec![track("a")], true);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        handle.command(PlayerCommand::Toggle).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        handle.command(PlayerCommand::Toggle).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        assert!(pauses.load(Ordering::SeqCst) >= 1);
        assert!(resumes.load(Ordering::SeqCst) >= 1);
        handle.shutdown().await;
    }

    struct MissLookup {
        searches: Arc<AtomicUsize>,
    }

    impl MediaLookup for MissLookup {
        fn search(
            &self,
            _query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            self.searches.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(vec![super::super::matching::Candidate {
                    id: "abcdefghijk".into(),
                    title: "totally unrelated karaoke nightcore mix".into(),
                    uploader: "RandomChannel".into(),
                    duration_ms: Some(9_000),
                }])
            })
        }

        fn streams(
            &self,
            _id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            Box::pin(async { Err("streams should not run on a ranked miss".into()) })
        }
    }

    struct SearchErrLookup {
        searches: Arc<AtomicUsize>,
        streams: Arc<AtomicUsize>,
    }

    impl MediaLookup for SearchErrLookup {
        fn search(
            &self,
            _query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            self.searches.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("search provider failed".into()) })
        }

        fn streams(
            &self,
            _id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            self.streams.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("no streams".into()) })
        }
    }

    struct ChosenVideoLookup {
        searches: Arc<AtomicUsize>,
        stream_ids: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl MediaLookup for ChosenVideoLookup {
        fn search(
            &self,
            _query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            self.searches.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("search should not run for a chosen video".into()) })
        }

        fn streams(
            &self,
            id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            self.stream_ids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(id.to_string());

            let chosen = id == "chosen-video";
            Box::pin(async move {
                chosen
                    .then(|| super::super::provider::StreamLookup {
                        streams: vec![super::super::streams::AudioStream {
                            url: "https://example.invalid/a.m4a".into(),
                            mime: Some("audio/mp4".into()),
                            codec: Some("mp4a.40.2".into()),
                            format: Some("m4a".into()),
                            ..Default::default()
                        }],
                        provider: super::super::provider::ProviderKind::NativeYoutube,
                    })
                    .ok_or_else(|| "wrong video".to_string())
            })
        }

        fn canned_audio(&self) -> Option<Vec<u8>> {
            Some(vec![1, 2, 3])
        }
    }

    #[tokio::test]
    async fn a_chosen_video_plays_without_searching() {
        let searches = Arc::new(AtomicUsize::new(0));
        let stream_ids: Arc<std::sync::Mutex<Vec<String>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let plays = Arc::new(AtomicUsize::new(0));
        let output = RecordingOutput {
            plays: Arc::clone(&plays),
            resumes: Arc::new(AtomicUsize::new(0)),
            pauses: Arc::new(AtomicUsize::new(0)),
        };
        let lookup = Arc::new(ChosenVideoLookup {
            searches: Arc::clone(&searches),
            stream_ids: Arc::clone(&stream_ids),
        });
        let handle = spawn_inner(
            test_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(|_| {}),
            Box::new(output),
            lookup,
        );
        handle.test_load(
            vec![LocalTrack {
                video_id: Some("chosen-video".into()),
                ..track("a")
            }],
            true,
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        assert_eq!(searches.load(Ordering::SeqCst), 0);
        assert_eq!(
            stream_ids
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .as_slice(),
            ["chosen-video".to_string()]
        );
        handle.shutdown().await;
    }

    struct StreamsErrLookup {
        searches: Arc<AtomicUsize>,
        streams: Arc<AtomicUsize>,
    }

    impl MediaLookup for StreamsErrLookup {
        fn search(
            &self,
            _query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            self.searches.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(vec![super::super::matching::Candidate {
                    id: "dQw4w9WgXcQ".into(),
                    title: "Song".into(),
                    uploader: "Artist - Topic".into(),
                    duration_ms: Some(1_000),
                }])
            })
        }

        fn streams(
            &self,
            _id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            self.streams.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Err("stream lookup failed".into()) })
        }
    }

    #[tokio::test]
    async fn toggle_while_loading_cancels_held_lookup() {
        let (hold_tx, hold_rx) = oneshot::channel();
        let plays = Arc::new(AtomicUsize::new(0));
        let output = RecordingOutput {
            plays: Arc::clone(&plays),
            resumes: Arc::new(AtomicUsize::new(0)),
            pauses: Arc::new(AtomicUsize::new(0)),
        };
        let lookup = Arc::new(HoldLookup {
            hold: Mutex::new(Some(hold_rx)),
            audio: vec![1, 2, 3],
        });
        let handle = spawn_inner(
            test_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(|_| {}),
            Box::new(output),
            lookup,
        );
        handle.test_load(vec![track("a")], true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        handle.command(PlayerCommand::Toggle).unwrap();
        let _ = hold_tx.send(());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(plays.load(Ordering::SeqCst), 0);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn skip_on_miss_does_not_loop_under_repeat_context() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let output = RecordingOutput {
            plays: Arc::clone(&plays),
            resumes: Arc::new(AtomicUsize::new(0)),
            pauses: Arc::new(AtomicUsize::new(0)),
        };
        let mut config = test_config();
        config.skip_on_miss = true;
        let handle = spawn_inner(
            config,
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(|_| {}),
            Box::new(output),
            Arc::new(MissLookup {
                searches: Arc::clone(&searches),
            }),
        );
        handle
            .command(PlayerCommand::Repeat(crate::player::RepeatMode::Context))
            .unwrap();
        handle.test_load(vec![track("a"), track("b")], true);
        tokio::time::sleep(Duration::from_millis(80)).await;
        let count = searches.load(Ordering::SeqCst);
        assert!(count > 0, "expected at least one search");
        assert!(count <= 2, "looped under repeat-context: {count} searches");
        assert_eq!(plays.load(Ordering::SeqCst), 0);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(searches.load(Ordering::SeqCst), count);
        handle.shutdown().await;
    }

    fn wav_bytes(samples: usize) -> Vec<u8> {
        let sample_rate: u32 = 8_000;
        let data_bytes = (samples * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..samples {
            let sample: i16 = if i % 2 == 0 { 400 } else { -400 };
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    fn marked_wav(samples: usize, mark_at: usize) -> Vec<u8> {
        let sample_rate: u32 = 8_000;
        let data_bytes = (samples * 2) as u32;
        let mut out = Vec::with_capacity(44 + data_bytes as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..samples {
            let sample: i16 = if i >= mark_at { -20_000 } else { 20_000 };
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out
    }

    struct ScriptLookup {
        searches: Arc<AtomicUsize>,
        body: ScriptedBody,
        hold: Mutex<Option<oneshot::Receiver<()>>>,
    }

    impl MediaLookup for ScriptLookup {
        fn search(
            &self,
            _query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            self.searches.fetch_add(1, Ordering::SeqCst);
            let rx = self.hold.lock().unwrap_or_else(|p| p.into_inner()).take();
            Box::pin(async move {
                if let Some(rx) = rx {
                    let _ = rx.await;
                }
                Ok(vec![super::super::matching::Candidate {
                    id: "dQw4w9WgXcQ".into(),
                    title: "Song".into(),
                    uploader: "Artist - Topic".into(),
                    duration_ms: Some(1_000),
                }])
            })
        }

        fn streams(
            &self,
            _id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            Box::pin(async {
                Ok(super::super::provider::StreamLookup {
                    streams: vec![super::super::streams::AudioStream {
                        url: "https://example.invalid/a.wav".into(),
                        mime: Some("audio/wav".into()),
                        codec: Some("pcm".into()),
                        format: Some("wav".into()),
                        bitrate: Some(8_000),
                        video_only: false,
                        quality: None,
                        http_headers: Vec::new(),
                    }],
                    provider: super::super::provider::ProviderKind::YtDlpYoutube,
                })
            })
        }

        fn scripted_body(&self) -> Option<ScriptedBody> {
            Some(self.body.clone())
        }
    }

    fn spawn_test(
        config: AlternateConfig,
        output: RecordingOutput,
        lookup: Arc<dyn MediaLookup>,
        notify: Notify,
    ) -> AlternateHandle {
        spawn_inner(
            config,
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            notify,
            Box::new(output),
            lookup,
        )
    }

    #[tokio::test]
    async fn io_failure_after_playback_does_not_skip() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let wav = wav_bytes(40_000);
        let split = wav.len() / 2;
        let lookup = Arc::new(ScriptLookup {
            searches: Arc::clone(&searches),
            hold: Mutex::new(None),
            body: ScriptedBody {
                chunks: vec![wav[..split].to_vec(), wav[split..].to_vec()],
                fail: Some("Matched audio stalled.".into()),
                content_length: None,
                fail_after_ms: 400,
            },
        });
        let mut config = test_config();
        config.skip_on_miss = true;
        let notify_errors = Arc::clone(&errors);
        let handle = spawn_test(
            config,
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            lookup,
            Arc::new(move |event| {
                if let EngineEvent::State(state) = event
                    && let Some(error) = state.error
                {
                    notify_errors
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(error);
                }
            }),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let logged = errors.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if logged.iter().any(|error| error.contains("stalled")) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected stall error, got {logged:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn stop_cancels_active_progressive_source() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let wav = wav_bytes(40_000);
        let lookup = Arc::new(ScriptLookup {
            searches: Arc::clone(&searches),
            hold: Mutex::new(None),
            body: ScriptedBody {
                chunks: vec![wav],
                fail: None,
                content_length: None,
                fail_after_ms: 0,
            },
        });
        let handle = spawn_test(
            test_config(),
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            lookup,
            Arc::new(|_| {}),
        );
        handle.test_load(vec![track("a")], true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        handle.command(PlayerCommand::Stop).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn seek_does_not_re_resolve_or_skip() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let positions = Arc::new(Mutex::new(Vec::<u32>::new()));
        let wav = wav_bytes(40_000);
        let lookup = Arc::new(ScriptLookup {
            searches: Arc::clone(&searches),
            hold: Mutex::new(None),
            body: ScriptedBody {
                chunks: vec![wav],
                fail: None,
                content_length: None,
                fail_after_ms: 0,
            },
        });
        let mut config = test_config();
        config.skip_on_miss = true;
        let notify_pos = Arc::clone(&positions);
        let handle = spawn_test(
            config,
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            lookup,
            Arc::new(move |event| {
                if let EngineEvent::State(state) = event {
                    notify_pos
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(state.position_ms);
                }
            }),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        handle.command(PlayerCommand::Seek(500)).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        let logged = positions.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            logged.contains(&500),
            "seek did not keep session position, got {logged:?}"
        );
        handle.shutdown().await;
    }

    /// The bar follows the audio's own length: the output reports the
    /// decoded media as one second long while Spotify called the track
    /// three minutes, and the state carries the second from then on.
    #[tokio::test]
    async fn the_bar_follows_the_audio_s_own_length() {
        let plays = Arc::new(AtomicUsize::new(0));
        let durations = Arc::new(Mutex::new(Vec::<u32>::new()));
        let wav = wav_bytes(40_000);
        let lookup = Arc::new(ScriptLookup {
            searches: Arc::new(AtomicUsize::new(0)),
            hold: Mutex::new(None),
            body: ScriptedBody {
                chunks: vec![wav],
                fail: None,
                content_length: None,
                fail_after_ms: 0,
            },
        });
        let logged = Arc::clone(&durations);
        let handle = spawn_test(
            test_config(),
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            lookup,
            Arc::new(move |event| {
                if let EngineEvent::State(state) = event
                    && let Some(track) = state.track
                {
                    logged
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(track.duration_ms);
                }
            }),
        );
        let mut long = track("a");
        long.duration_ms = 180_000;
        handle.test_load(vec![long], true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(tokio::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(60)).await;
        let logged = durations.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert_eq!(
            logged.first().copied(),
            Some(180_000),
            "the first state carries Spotify's length, got {logged:?}"
        );
        // The output's own guess (one second) is overtaken by what the
        // decoder read from the WAV: five seconds at 8 kHz.
        assert_eq!(
            logged.last().copied(),
            Some(5_000),
            "the bar did not take the audio's own length, got {logged:?}"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn seek_before_ready_starts_decoder_at_requested_position() {
        let (hold_tx, hold_rx) = oneshot::channel();
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let pcm_slot = Arc::new(Mutex::new(None));
        let decode_slot = Arc::new(Mutex::new(None));
        let positions = Arc::new(Mutex::new(Vec::<u32>::new()));
        let wav = marked_wav(8_000, 1_000);
        let lookup = Arc::new(ScriptLookup {
            searches: Arc::clone(&searches),
            hold: Mutex::new(Some(hold_rx)),
            body: ScriptedBody {
                chunks: vec![wav],
                fail: None,
                content_length: None,
                fail_after_ms: 0,
            },
        });
        let notify_pos = Arc::clone(&positions);
        let handle = spawn_inner(
            test_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(move |event| {
                if let EngineEvent::State(state) = event {
                    notify_pos
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push(state.position_ms);
                }
            }),
            Box::new(CaptureOutput {
                plays: Arc::clone(&plays),
                pcm: Arc::clone(&pcm_slot),
                decode: Arc::clone(&decode_slot),
                start_ms: Arc::new(Mutex::new(Vec::new())),
            }),
            lookup,
        );
        handle.test_load(vec![track("a")], true);
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(plays.load(Ordering::SeqCst), 0);
        handle.command(PlayerCommand::Seek(500)).unwrap();
        let seek_deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while tokio::time::Instant::now() < seek_deadline {
            let logged = positions.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if logged.contains(&500) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = hold_tx.send(());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        let logged = positions.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            logged.contains(&500),
            "session lost the pre-ready seek, got {logged:?}"
        );
        let mut pcm = pcm_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .expect("decoder PCM");
        let sample = wait_matching_sample(&mut pcm, |s| s.abs() > 0.5, Duration::from_secs(3));
        assert!(
            sample.is_some_and(|s| s < -0.5),
            "first post-ready audio was not at the requested seek, got {sample:?}"
        );
        drop(pcm);
        *decode_slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
        handle.shutdown().await;
    }

    type StateLog = Vec<(Playback, Option<String>)>;

    fn collect_states(notify_states: Arc<Mutex<StateLog>>) -> Notify {
        Arc::new(move |event| {
            if let EngineEvent::State(state) = event {
                notify_states
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((state.playback, state.error));
            }
        })
    }

    #[tokio::test]
    async fn search_err_does_not_skip_on_miss() {
        let searches = Arc::new(AtomicUsize::new(0));
        let streams = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let states = Arc::new(Mutex::new(Vec::new()));
        let mut config = test_config();
        config.skip_on_miss = true;
        let handle = spawn_test(
            config,
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(SearchErrLookup {
                searches: Arc::clone(&searches),
                streams: Arc::clone(&streams),
            }),
            collect_states(Arc::clone(&states)),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        assert_eq!(streams.load(Ordering::SeqCst), 0);
        assert_eq!(plays.load(Ordering::SeqCst), 0);
        let logged = states.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            logged.iter().any(|(playback, error)| {
                *playback != Playback::Loading && error.as_deref() == Some("search provider failed")
            }),
            "expected transport stop, got {logged:?}"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn streams_err_does_not_skip_on_miss() {
        let searches = Arc::new(AtomicUsize::new(0));
        let streams = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let states = Arc::new(Mutex::new(Vec::new()));
        let mut config = test_config();
        config.skip_on_miss = true;
        let handle = spawn_test(
            config,
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(StreamsErrLookup {
                searches: Arc::clone(&searches),
                streams: Arc::clone(&streams),
            }),
            collect_states(Arc::clone(&states)),
        );
        handle.test_load(vec![track("Song"), track("Other")], true);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        assert_eq!(streams.load(Ordering::SeqCst), 1);
        assert_eq!(plays.load(Ordering::SeqCst), 0);
        let logged = states.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            logged.iter().any(|(playback, error)| {
                *playback != Playback::Loading && error.as_deref() == Some("stream lookup failed")
            }),
            "expected transport stop, got {logged:?}"
        );
        handle.shutdown().await;
    }

    struct PickLookup {
        matching: &'static [&'static str],
        searches: Arc<Mutex<Vec<String>>>,
        script: ScriptLookup,
    }

    impl MediaLookup for PickLookup {
        fn search(
            &self,
            query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            self.searches
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(query.title.clone());
            let candidate = if self.matching.contains(&query.title.as_str()) {
                super::super::matching::Candidate {
                    id: "dQw4w9WgXcQ".into(),
                    title: query.title.clone(),
                    uploader: "Artist - Topic".into(),
                    duration_ms: Some(1_000),
                }
            } else {
                super::super::matching::Candidate {
                    id: "abcdefghijk".into(),
                    title: "totally unrelated karaoke nightcore mix".into(),
                    uploader: "RandomChannel".into(),
                    duration_ms: Some(9_000),
                }
            };
            Box::pin(async move { Ok(vec![candidate]) })
        }

        fn streams(
            &self,
            id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            self.script.streams(id)
        }

        fn scripted_body(&self) -> Option<ScriptedBody> {
            self.script.scripted_body()
        }
    }

    #[tokio::test]
    async fn unmatched_next_skips_to_the_track_after_it() {
        let plays = Arc::new(AtomicUsize::new(0));
        let searches = Arc::new(Mutex::new(Vec::new()));
        let states = Arc::new(Mutex::new(Vec::new()));
        let mut config = test_config();
        config.skip_on_miss = true;
        let handle = spawn_test(
            config,
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(PickLookup {
                matching: &["a", "c"],
                searches: Arc::clone(&searches),
                script: wav_script(),
            }),
            collect_states(Arc::clone(&states)),
        );
        handle.test_load(vec![track("a"), track("b"), track("c")], true);
        wait_plays(&plays, 1).await;
        handle.command(PlayerCommand::Next).unwrap();
        wait_plays(&plays, 2).await;
        let searched = searches.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert_eq!(searched, ["a", "b", "c"]);
        let logged = states.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            logged
                .iter()
                .all(|(playback, error)| *playback != Playback::Paused && error.is_none()),
            "playback stalled during skip: {logged:?}"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn invalid_complete_body_fails_instead_of_loading_forever() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let states = Arc::new(Mutex::new(Vec::new()));
        let mut config = test_config();
        config.skip_on_miss = true;
        let handle = spawn_test(
            config,
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(ScriptLookup {
                searches: Arc::clone(&searches),
                hold: Mutex::new(None),
                body: ScriptedBody {
                    chunks: vec![vec![0u8; 8_192]],
                    fail: None,
                    content_length: None,
                    fail_after_ms: 0,
                },
            }),
            collect_states(Arc::clone(&states)),
        );
        handle.test_load(vec![track("Song"), track("Other")], true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let logged = states.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if logged.iter().any(|(playback, error)| {
                *playback != Playback::Loading
                    && error
                        .as_deref()
                        .is_some_and(|message| message.contains("not a playable format"))
            }) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "stuck loading on invalid body: {logged:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        assert_eq!(plays.load(Ordering::SeqCst), 0);
        handle.shutdown().await;
    }

    struct DeviceOutput {
        status: Arc<Mutex<OutputStatus>>,
        recover_fails: Arc<AtomicUsize>,
        recovers: Arc<AtomicUsize>,
        plays: Arc<AtomicUsize>,
        pauses: Arc<AtomicUsize>,
        pcm: Arc<Mutex<Option<PcmSource>>>,
        decode: Arc<Mutex<Option<DecodeHandle>>>,
    }

    impl AudioOutput for DeviceOutput {
        fn play_bytes(
            &mut self,
            _bytes: Vec<u8>,
            _start_ms: u32,
        ) -> Result<super::super::audio::PlayInfo> {
            self.plays.fetch_add(1, Ordering::SeqCst);
            Ok(super::super::audio::PlayInfo {
                duration_ms: Some(1_000),
            })
        }
        fn play_pcm(
            &mut self,
            source: PcmSource,
            decode: DecodeHandle,
            _paused: bool,
        ) -> Result<super::super::audio::PlayInfo> {
            *self.pcm.lock().unwrap_or_else(|p| p.into_inner()) = Some(source);
            *self.decode.lock().unwrap_or_else(|p| p.into_inner()) = Some(decode);
            self.plays.fetch_add(1, Ordering::SeqCst);
            Ok(super::super::audio::PlayInfo {
                duration_ms: Some(1_000),
            })
        }
        fn pause(&mut self) {
            self.pauses.fetch_add(1, Ordering::SeqCst);
        }
        fn resume(&mut self) {}
        fn stop(&mut self) {}
        fn seek(&mut self, _ms: u32) -> Result<()> {
            Ok(())
        }
        fn set_volume(&mut self, _volume: f32) {}
        fn status(&self) -> OutputStatus {
            self.status
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        }
        fn recover(&mut self) -> Result<(), String> {
            self.recovers.fetch_add(1, Ordering::SeqCst);
            if self.recover_fails.load(Ordering::SeqCst) > 0 {
                self.recover_fails.fetch_sub(1, Ordering::SeqCst);
                return Err("no device".into());
            }
            *self.status.lock().unwrap_or_else(|p| p.into_inner()) = OutputStatus::Playing;
            Ok(())
        }
    }

    fn spawn_device(
        output: DeviceOutput,
        lookup: Arc<dyn MediaLookup>,
        notify: Notify,
    ) -> AlternateHandle {
        spawn_inner(
            test_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            notify,
            Box::new(output),
            lookup,
        )
    }

    fn wav_script() -> ScriptLookup {
        ScriptLookup {
            searches: Arc::new(AtomicUsize::new(0)),
            hold: Mutex::new(None),
            body: ScriptedBody {
                chunks: vec![wav_bytes(8_000)],
                fail: None,
                content_length: None,
                fail_after_ms: 0,
            },
        }
    }

    async fn wait_plays(plays: &Arc<AtomicUsize>, want: usize) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) < want {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), want);
    }

    #[tokio::test]
    async fn playing_device_loss_recovers_same_track() {
        let plays = Arc::new(AtomicUsize::new(0));
        let recovers = Arc::new(AtomicUsize::new(0));
        let status = Arc::new(Mutex::new(OutputStatus::Playing));
        let lookup = Arc::new(wav_script());
        let searches = Arc::clone(&lookup.searches);
        let handle = spawn_device(
            DeviceOutput {
                status: Arc::clone(&status),
                recover_fails: Arc::new(AtomicUsize::new(0)),
                recovers: Arc::clone(&recovers),
                plays: Arc::clone(&plays),
                pauses: Arc::new(AtomicUsize::new(0)),
                pcm: Arc::new(Mutex::new(None)),
                decode: Arc::new(Mutex::new(None)),
            },
            lookup,
            Arc::new(|_| {}),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        wait_plays(&plays, 1).await;
        *status.lock().unwrap_or_else(|p| p.into_inner()) = OutputStatus::DeviceLost;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), 2);
        assert!(recovers.load(Ordering::SeqCst) >= 1);
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn paused_device_loss_recovers_paused() {
        let plays = Arc::new(AtomicUsize::new(0));
        let pauses = Arc::new(AtomicUsize::new(0));
        let recovers = Arc::new(AtomicUsize::new(0));
        let status = Arc::new(Mutex::new(OutputStatus::Playing));
        let lookup = Arc::new(wav_script());
        let searches = Arc::clone(&lookup.searches);
        let handle = spawn_device(
            DeviceOutput {
                status: Arc::clone(&status),
                recover_fails: Arc::new(AtomicUsize::new(0)),
                recovers: Arc::clone(&recovers),
                plays: Arc::clone(&plays),
                pauses: Arc::clone(&pauses),
                pcm: Arc::new(Mutex::new(None)),
                decode: Arc::new(Mutex::new(None)),
            },
            lookup,
            Arc::new(|_| {}),
        );
        handle.test_load(vec![track("a")], true);
        wait_plays(&plays, 1).await;
        handle.command(PlayerCommand::Toggle).unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        *status.lock().unwrap_or_else(|p| p.into_inner()) = OutputStatus::DeviceLost;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), 2);
        assert!(recovers.load(Ordering::SeqCst) >= 1);
        assert!(pauses.load(Ordering::SeqCst) >= 2);
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn device_open_backoff_then_success() {
        let plays = Arc::new(AtomicUsize::new(0));
        let recovers = Arc::new(AtomicUsize::new(0));
        let status = Arc::new(Mutex::new(OutputStatus::Playing));
        let lookup = Arc::new(wav_script());
        let searches = Arc::clone(&lookup.searches);
        let handle = spawn_device(
            DeviceOutput {
                status: Arc::clone(&status),
                recover_fails: Arc::new(AtomicUsize::new(3)),
                recovers: Arc::clone(&recovers),
                plays: Arc::clone(&plays),
                pauses: Arc::new(AtomicUsize::new(0)),
                pcm: Arc::new(Mutex::new(None)),
                decode: Arc::new(Mutex::new(None)),
            },
            lookup,
            Arc::new(|_| {}),
        );
        handle.test_load(vec![track("a")], true);
        wait_plays(&plays, 1).await;
        *status.lock().unwrap_or_else(|p| p.into_inner()) = OutputStatus::DeviceLost;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline && plays.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        assert_eq!(plays.load(Ordering::SeqCst), 2);
        assert!(recovers.load(Ordering::SeqCst) >= 4);
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn ended_and_decode_failed_unchanged() {
        let plays = Arc::new(AtomicUsize::new(0));
        let status = Arc::new(Mutex::new(OutputStatus::Playing));
        let lookup = Arc::new(wav_script());
        let searches = Arc::clone(&lookup.searches);
        let handle = spawn_device(
            DeviceOutput {
                status: Arc::clone(&status),
                recover_fails: Arc::new(AtomicUsize::new(0)),
                recovers: Arc::new(AtomicUsize::new(0)),
                plays: Arc::clone(&plays),
                pauses: Arc::new(AtomicUsize::new(0)),
                pcm: Arc::new(Mutex::new(None)),
                decode: Arc::new(Mutex::new(None)),
            },
            lookup,
            Arc::new(|_| {}),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        wait_plays(&plays, 1).await;
        *status.lock().unwrap_or_else(|p| p.into_inner()) = OutputStatus::Ended;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while tokio::time::Instant::now() < deadline && searches.load(Ordering::SeqCst) < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(searches.load(Ordering::SeqCst), 2);
        handle.shutdown().await;

        let plays = Arc::new(AtomicUsize::new(0));
        let status = Arc::new(Mutex::new(OutputStatus::Playing));
        let states = Arc::new(Mutex::new(Vec::new()));
        let lookup = Arc::new(wav_script());
        let searches = Arc::clone(&lookup.searches);
        let handle = spawn_device(
            DeviceOutput {
                status: Arc::clone(&status),
                recover_fails: Arc::new(AtomicUsize::new(0)),
                recovers: Arc::new(AtomicUsize::new(0)),
                plays: Arc::clone(&plays),
                pauses: Arc::new(AtomicUsize::new(0)),
                pcm: Arc::new(Mutex::new(None)),
                decode: Arc::new(Mutex::new(None)),
            },
            lookup,
            collect_states(Arc::clone(&states)),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        wait_plays(&plays, 1).await;
        *status.lock().unwrap_or_else(|p| p.into_inner()) =
            OutputStatus::Failed("Couldn't decode audio.".into());
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        loop {
            let logged = states.lock().unwrap_or_else(|p| p.into_inner()).clone();
            if logged.iter().any(|(_, error)| {
                error
                    .as_deref()
                    .is_some_and(|message| message.contains("Couldn't decode audio"))
            }) {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected decode fail, got {logged:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(searches.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    /// Scripted WAV for every track; one title's search can be held back
    /// or made to fail, to pin down what the prefetch does.
    struct TitleLookup {
        searches: Arc<AtomicUsize>,
        body: ScriptedBody,
        hold_title: Option<String>,
        hold: Mutex<Option<oneshot::Receiver<()>>>,
        fail_title: Option<String>,
    }

    impl TitleLookup {
        fn new(searches: Arc<AtomicUsize>) -> Self {
            Self {
                searches,
                body: ScriptedBody {
                    chunks: vec![wav_bytes(8_000)],
                    fail: None,
                    content_length: None,
                    fail_after_ms: 0,
                },
                hold_title: None,
                hold: Mutex::new(None),
                fail_title: None,
            }
        }
    }

    impl MediaLookup for TitleLookup {
        fn search(
            &self,
            query: &TrackQuery,
            _min_score: f32,
        ) -> super::super::provider::LookupFuture<
            Result<Vec<super::super::matching::Candidate>, String>,
        > {
            self.searches.fetch_add(1, Ordering::SeqCst);
            let held = self.hold_title.as_deref() == Some(query.title.as_str());
            let rx = if held {
                self.hold.lock().unwrap_or_else(|p| p.into_inner()).take()
            } else {
                None
            };
            let fail = self.fail_title.as_deref() == Some(query.title.as_str());
            Box::pin(async move {
                if let Some(rx) = rx {
                    let _ = rx.await;
                }
                if fail {
                    return Err("search provider failed".into());
                }
                Ok(vec![super::super::matching::Candidate {
                    id: "dQw4w9WgXcQ".into(),
                    title: "Song".into(),
                    uploader: "Artist - Topic".into(),
                    duration_ms: Some(1_000),
                }])
            })
        }

        fn streams(
            &self,
            _id: &str,
        ) -> super::super::provider::LookupFuture<
            Result<super::super::provider::StreamLookup, String>,
        > {
            Box::pin(async {
                Ok(super::super::provider::StreamLookup {
                    streams: vec![super::super::streams::AudioStream {
                        url: "https://example.invalid/a.wav".into(),
                        mime: Some("audio/wav".into()),
                        codec: Some("pcm".into()),
                        format: Some("wav".into()),
                        bitrate: Some(8_000),
                        video_only: false,
                        quality: None,
                        http_headers: Vec::new(),
                    }],
                    provider: super::super::provider::ProviderKind::YtDlpYoutube,
                })
            })
        }

        fn scripted_body(&self) -> Option<ScriptedBody> {
            Some(self.body.clone())
        }
    }

    fn gapless_config() -> AlternateConfig {
        let mut config = test_config();
        config.gapless = true;
        config
    }

    async fn wait_searches(searches: &Arc<AtomicUsize>, want: usize, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        while tokio::time::Instant::now() < deadline && searches.load(Ordering::SeqCst) < want {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        searches.load(Ordering::SeqCst) == want
    }

    /// A clicked track plays alone until its context arrives; once it
    /// does, the track after it is fetched without waiting for the next
    /// start.
    #[tokio::test]
    async fn prefetch_follows_the_hydration_of_a_seeded_play() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let handle = spawn_test(
            gapless_config(),
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(TitleLookup::new(Arc::clone(&searches))),
            Arc::new(|_| {}),
        );
        handle.test_load_seeded(vec![track("a")], true);
        wait_plays(&plays, 1).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            searches.load(Ordering::SeqCst),
            1,
            "nothing to prefetch yet"
        );
        handle.test_hydrate(vec![track("a"), track("b")]);
        assert!(
            wait_searches(&searches, 2, Duration::from_secs(2)).await,
            "the second track was not prefetched after hydration, searches={}",
            searches.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(
            plays.load(Ordering::SeqCst),
            1,
            "the prefetch must not play"
        );
        assert_eq!(searches.load(Ordering::SeqCst), 2);
        handle.shutdown().await;
    }

    /// The next track's resolve failing is the prefetch's problem only.
    #[tokio::test]
    async fn prefetch_failure_leaves_the_playing_track_alone() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let states = Arc::new(Mutex::new(Vec::new()));
        let mut lookup = TitleLookup::new(Arc::clone(&searches));
        lookup.fail_title = Some("b".into());
        let handle = spawn_test(
            gapless_config(),
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(lookup),
            collect_states(Arc::clone(&states)),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        wait_plays(&plays, 1).await;
        assert!(wait_searches(&searches, 2, Duration::from_secs(2)).await);
        tokio::time::sleep(Duration::from_millis(120)).await;
        let logged = states.lock().unwrap_or_else(|p| p.into_inner()).clone();
        assert!(
            logged.iter().all(|(_, error)| error.is_none()),
            "a prefetch failure reached the player: {logged:?}"
        );
        assert_eq!(
            logged.last().map(|(playback, _)| *playback),
            Some(Playback::Playing)
        );
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        handle.shutdown().await;
    }

    /// Next, while the next track's prefetch is mid-flight, waits for that
    /// resolve instead of throwing it away and searching again.
    #[tokio::test]
    async fn next_adopts_the_in_flight_prefetch() {
        let (hold_tx, hold_rx) = oneshot::channel();
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let mut lookup = TitleLookup::new(Arc::clone(&searches));
        lookup.hold_title = Some("b".into());
        lookup.hold = Mutex::new(Some(hold_rx));
        let handle = spawn_test(
            gapless_config(),
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(lookup),
            Arc::new(|_| {}),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        wait_plays(&plays, 1).await;
        assert!(wait_searches(&searches, 2, Duration::from_secs(2)).await);
        handle.command(PlayerCommand::Next).unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            searches.load(Ordering::SeqCst),
            2,
            "Next restarted the resolve already in flight"
        );
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        let _ = hold_tx.send(());
        wait_plays(&plays, 2).await;
        assert_eq!(searches.load(Ordering::SeqCst), 2);
        handle.shutdown().await;
    }

    /// A track that ends while its successor is still resolving waits
    /// for that resolve rather than starting a duplicate.
    #[tokio::test]
    async fn end_of_track_waits_for_the_in_flight_prefetch() {
        let (hold_tx, hold_rx) = oneshot::channel();
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let status = Arc::new(Mutex::new(OutputStatus::Playing));
        let mut lookup = TitleLookup::new(Arc::clone(&searches));
        lookup.hold_title = Some("b".into());
        lookup.hold = Mutex::new(Some(hold_rx));
        let handle = spawn_inner(
            gapless_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(|_| {}),
            Box::new(DeviceOutput {
                status: Arc::clone(&status),
                recover_fails: Arc::new(AtomicUsize::new(0)),
                recovers: Arc::new(AtomicUsize::new(0)),
                plays: Arc::clone(&plays),
                pauses: Arc::new(AtomicUsize::new(0)),
                pcm: Arc::new(Mutex::new(None)),
                decode: Arc::new(Mutex::new(None)),
            }),
            Arc::new(lookup),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        wait_plays(&plays, 1).await;
        assert!(wait_searches(&searches, 2, Duration::from_secs(2)).await);
        *status.lock().unwrap_or_else(|p| p.into_inner()) = OutputStatus::Ended;
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            searches.load(Ordering::SeqCst),
            2,
            "the end of the track started a second resolve"
        );
        *status.lock().unwrap_or_else(|p| p.into_inner()) = OutputStatus::Playing;
        let _ = hold_tx.send(());
        wait_plays(&plays, 2).await;
        assert_eq!(searches.load(Ordering::SeqCst), 2);
        handle.shutdown().await;
    }

    /// Queueing a track in front of the prefetched one moves the prefetch
    /// to the track that now comes next.
    #[tokio::test]
    async fn queue_change_retargets_the_prefetch() {
        let searches = Arc::new(AtomicUsize::new(0));
        let plays = Arc::new(AtomicUsize::new(0));
        let handle = spawn_test(
            gapless_config(),
            RecordingOutput {
                plays: Arc::clone(&plays),
                resumes: Arc::new(AtomicUsize::new(0)),
                pauses: Arc::new(AtomicUsize::new(0)),
            },
            Arc::new(TitleLookup::new(Arc::clone(&searches))),
            Arc::new(|_| {}),
        );
        handle.test_load(vec![track("a"), track("b")], true);
        wait_plays(&plays, 1).await;
        assert!(wait_searches(&searches, 2, Duration::from_secs(2)).await);
        tokio::time::sleep(Duration::from_millis(60)).await;
        handle
            .command(PlayerCommand::AddToQueue(track("c")))
            .unwrap();
        assert!(
            wait_searches(&searches, 3, Duration::from_secs(2)).await,
            "the queued track was not prefetched, searches={}",
            searches.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
        handle.command(PlayerCommand::Next).unwrap();
        wait_plays(&plays, 2).await;
        assert_eq!(
            searches.load(Ordering::SeqCst),
            3,
            "Next to the queued track should use its prefetch"
        );
        handle.shutdown().await;
    }

    #[tokio::test]
    async fn ready_start_mp3_does_not_seek_zero() {
        let plays = Arc::new(AtomicUsize::new(0));
        let pcm_slot = Arc::new(Mutex::new(None));
        let decode_slot = Arc::new(Mutex::new(None));
        let lookup = Arc::new(ScriptLookup {
            searches: Arc::new(AtomicUsize::new(0)),
            hold: Mutex::new(None),
            body: ScriptedBody {
                chunks: vec![crate::alternate::decode::TONE_MP3.to_vec()],
                fail: None,
                content_length: None,
                fail_after_ms: 0,
            },
        });
        let handle = spawn_inner(
            test_config(),
            Arc::new(ApiClient::new(
                reqwest::Client::new(),
                Arc::new(crate::api::NetActivity::default()),
                20,
                50,
                crate::api::ApiSource::Shared,
            )),
            reqwest::Client::new(),
            Arc::new(|_| {}),
            Box::new(CaptureOutput {
                plays: Arc::clone(&plays),
                pcm: Arc::clone(&pcm_slot),
                decode: Arc::clone(&decode_slot),
                start_ms: Arc::new(Mutex::new(Vec::new())),
            }),
            lookup,
        );
        handle.test_load(vec![track("a")], true);
        wait_plays(&plays, 1).await;
        let epoch = {
            let decode = decode_slot.lock().unwrap_or_else(|p| p.into_inner());
            decode.as_ref().map(DecodeHandle::epoch).unwrap_or(99)
        };
        assert_eq!(epoch, 0, "Ready→start issued a redundant seek");
        let mut pcm = pcm_slot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .expect("pcm");
        assert!(wait_nonzero_sample(&mut pcm, Duration::from_secs(5)));
        drop(pcm);
        drop(decode_slot.lock().unwrap_or_else(|p| p.into_inner()).take());
        handle.shutdown().await;
    }
}

// Keep a generation counter type in this module so stale-event tests stay honest.
#[cfg(test)]
pub(crate) struct EventGuard {
    current: Arc<AtomicU64>,
    mine: u64,
}

#[cfg(test)]
impl EventGuard {
    pub(crate) fn new(current: Arc<AtomicU64>) -> Self {
        let mine = current.load(Ordering::SeqCst);
        Self { current, mine }
    }

    pub(crate) fn allows(&self) -> bool {
        self.current.load(Ordering::SeqCst) == self.mine
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    #[test]
    fn bumped_generation_rejects_stale_events() {
        let current = Arc::new(AtomicU64::new(3));
        let guard = EventGuard::new(Arc::clone(&current));
        assert!(guard.allows());
        current.fetch_add(1, Ordering::SeqCst);
        assert!(!guard.allows());
    }
}
