//! Queue and transport state for alternate local playback.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use rand::Rng;

use crate::model::next_view_revision;
use crate::player::{LocalState, LocalTrack, Playback, RepeatMode};

const PREVIOUS_RESTART_MS: u32 = 3_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advance {
    Stay,
    SeekZero,
    PlayCurrent,
    Stop,
    /// Toggle during Loading: cancel resolve, stay paused, no audio.
    CancelLoad,
}

#[derive(Clone, Debug)]
pub struct Session {
    tracks: Vec<LocalTrack>,
    order: Vec<usize>,
    index_in_order: usize,
    queue_revision: u64,
    playback: Playback,
    position_ms: u32,
    position_at: Option<Instant>,
    volume: u16,
    shuffle: bool,
    repeat: RepeatMode,
    error: Option<String>,
    terminal_failure: bool,
    seek_sequence: u64,
    connected: bool,
    source_label: Option<String>,
    resolved_video_id: Option<String>,
    audio_ready: bool,
    manual: HashSet<usize>,
    removed: HashSet<usize>,
    context_len: usize,
    appended_context: HashSet<usize>,
    context_anchor: usize,
    occurrence_epoch: u64,
}

impl Session {
    pub fn new(volume: u16) -> Self {
        Self {
            tracks: Vec::new(),
            order: Vec::new(),
            index_in_order: 0,
            queue_revision: next_view_revision(),
            playback: Playback::Stopped,
            position_ms: 0,
            position_at: None,
            volume,
            shuffle: false,
            repeat: RepeatMode::Off,
            error: None,
            terminal_failure: false,
            seek_sequence: 0,
            connected: true,
            source_label: None,
            resolved_video_id: None,
            audio_ready: false,
            manual: HashSet::new(),
            removed: HashSet::new(),
            context_len: 0,
            appended_context: HashSet::new(),
            context_anchor: 0,
            occurrence_epoch: next_view_revision(),
        }
    }

    pub fn load(
        &mut self,
        tracks: Vec<LocalTrack>,
        offset: usize,
        play: bool,
        shuffle: Option<bool>,
        position_ms: u32,
    ) {
        self.tracks = tracks;
        self.context_len = self.tracks.len();
        self.appended_context.clear();
        self.occurrence_epoch = next_view_revision();
        if let Some(shuffle) = shuffle {
            self.shuffle = shuffle;
        }
        self.error = None;
        self.clear_source();
        self.audio_ready = false;
        self.manual.clear();
        self.removed.clear();
        if self.tracks.is_empty() {
            self.order.clear();
            self.index_in_order = 0;
            self.queue_revision = next_view_revision();
            self.playback = Playback::Stopped;
            self.position_ms = 0;
            self.position_at = None;
            return;
        }
        let current = offset.min(self.tracks.len() - 1);
        self.context_anchor = current;
        self.rebuild_order(current, &[]);
        self.position_ms = position_ms;
        self.position_at = None;
        self.playback = if play {
            Playback::Loading
        } else {
            Playback::Paused
        };
    }

    pub fn finish_load(&mut self, tracks: Vec<LocalTrack>, offset: usize) {
        let play = matches!(self.playback, Playback::Playing | Playback::Loading);
        let position_ms = self.position_now();
        let queued: Vec<LocalTrack> = self
            .order
            .iter()
            .skip(self.index_in_order)
            .filter(|index| self.manual.contains(index))
            .map(|&index| self.tracks[index].clone())
            .collect();
        self.load(tracks, offset, play, None, position_ms);
        let first = self.tracks.len();
        self.tracks.extend(queued);
        self.manual.extend(first..self.tracks.len());
        let insert_at = (self.index_in_order + 1).min(self.order.len());
        self.order
            .splice(insert_at..insert_at, first..self.tracks.len());
    }

    /// Replace the context list without restarting the current item.
    pub fn adopt_tracks(&mut self, tracks: Vec<LocalTrack>, offset: usize, indexed: bool) {
        if tracks.is_empty() {
            return;
        }
        let current_index = self.current_index();
        let current_track = self.current().cloned();
        let anchor_uri = self.order[..self.index_in_order]
            .iter()
            .rev()
            .find(|index| !self.manual.contains(index))
            .map(|&index| self.tracks[index].uri.clone());
        let queued = self.queued();
        let preserve_seed = self.context_len == 1
            && self.appended_context.is_empty()
            && current_index.is_some_and(|index| self.manual.contains(&index));
        let history: Vec<usize> = self.order[..self.index_in_order]
            .iter()
            .copied()
            .filter(|index| self.manual.contains(index) || (preserve_seed && *index == 0))
            .collect();
        let mut manual = queued.clone();
        manual.extend(history.iter().filter(|index| self.manual.contains(index)));
        if let Some(index) = current_index.filter(|index| self.manual.contains(index)) {
            manual.push(index);
        }
        manual.sort_unstable();
        let context_len = tracks.len();
        let mut new_occurrences: HashMap<&str, Vec<usize>> = HashMap::new();
        for (index, track) in tracks.iter().enumerate() {
            new_occurrences.entry(&track.uri).or_default().push(index);
        }
        let mut ordinals: HashMap<&str, usize> = HashMap::new();
        let mapped_context: Vec<Option<usize>> = self
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                if index >= self.context_len && !self.appended_context.contains(&index) {
                    return None;
                }
                let ordinal = ordinals.entry(&track.uri).or_default();
                let mapped = if indexed
                    && self.context_len == 1
                    && index == 0
                    && tracks.get(offset).is_some_and(|item| item.uri == track.uri)
                {
                    Some(offset)
                } else {
                    new_occurrences
                        .get(track.uri.as_str())
                        .and_then(|indices| indices.get(*ordinal))
                        .copied()
                };
                *ordinal += 1;
                mapped
            })
            .collect();
        let map_context = |index: usize| mapped_context[index];
        let excluded: HashSet<usize> = self
            .removed
            .iter()
            .chain(manual.iter())
            .filter_map(|&index| map_context(index))
            .collect();
        let mut tracks = tracks;
        tracks.extend(manual.iter().map(|&index| self.tracks[index].clone()));
        let mapped = |index| manual.binary_search(&index).ok().map(|i| context_len + i);
        let manual_current = current_index.and_then(mapped);
        let current = manual_current.unwrap_or_else(|| {
            if indexed {
                return offset.min(context_len - 1);
            }
            current_track
                .as_ref()
                .and_then(|current| {
                    (tracks.get(offset) == Some(current))
                        .then_some(offset)
                        .or_else(|| {
                            tracks[..context_len]
                                .iter()
                                .position(|track| track == current)
                        })
                        .or_else(|| {
                            tracks[..context_len]
                                .iter()
                                .position(|track| track.uri == current.uri)
                        })
                })
                .unwrap_or_else(|| offset.min(context_len - 1))
        });
        let passed_anchor = anchor_uri.is_some();
        let anchor = if indexed {
            offset.min(context_len - 1)
        } else {
            anchor_uri
                .and_then(|uri| {
                    tracks[..context_len]
                        .iter()
                        .position(|track| track.uri == uri)
                })
                .unwrap_or_else(|| offset.min(context_len - 1))
        };
        let queued: Vec<usize> = queued.into_iter().filter_map(mapped).collect();
        let history: Vec<usize> = history
            .into_iter()
            .filter_map(|index| mapped(index).or_else(|| map_context(index)))
            .filter(|index| !excluded.contains(index))
            .collect();
        self.tracks = tracks;
        self.context_len = context_len;
        self.appended_context.clear();
        self.context_anchor = if manual_current.is_some() {
            anchor
        } else {
            current
        };
        self.occurrence_epoch = next_view_revision();
        self.manual = (context_len..self.tracks.len()).collect();
        self.removed = excluded;
        if manual_current.is_some() {
            self.rebuild_order(anchor, &queued);
            self.order.retain(|&index| index != current);
            if passed_anchor {
                self.index_in_order += 1;
            } else {
                self.order[self.index_in_order..=self.index_in_order + queued.len()].rotate_left(1);
            }
            self.order.insert(self.index_in_order, current);
            if self.removed.contains(&anchor) {
                self.order.retain(|&index| index != anchor);
            }
        } else {
            self.rebuild_order(current, &queued);
        }
        let history_set: HashSet<usize> = history.iter().copied().collect();
        self.order.retain(|index| !history_set.contains(index));
        self.index_in_order = self
            .order
            .iter()
            .position(|&index| index == current)
            .unwrap();
        self.order.splice(
            self.index_in_order..self.index_in_order,
            history.iter().copied(),
        );
        self.index_in_order += history.len();
        if self.current().map(|track| track.uri.as_str())
            != current_track.as_ref().map(|track| track.uri.as_str())
        {
            self.position_ms = 0;
            self.position_at = None;
            self.clear_source();
            self.audio_ready = false;
        }
    }

    pub fn append(&mut self, tracks: Vec<LocalTrack>) -> usize {
        let before = self.tracks.len();
        // Known uris are gathered once: checking each arrival against the
        // whole list made a long playlist's load grow with its square.
        let mut known: HashSet<String> =
            self.tracks.iter().map(|track| track.uri.clone()).collect();
        for track in tracks {
            if !known.insert(track.uri.clone()) {
                continue;
            }
            self.order.push(self.tracks.len());
            self.appended_context.insert(self.tracks.len());
            self.tracks.push(track);
        }
        let added = self.tracks.len() - before;
        if added != 0 {
            self.queue_revision = next_view_revision();
        }
        added
    }

    pub fn add_to_queue(&mut self, track: LocalTrack) {
        self.insert_queued([track]);
    }

    pub fn add_many_to_queue(&mut self, tracks: Vec<LocalTrack>) {
        if tracks.is_empty() {
            return;
        }
        if self.playback == Playback::Stopped {
            if self.audio_ready {
                if self.index_in_order + 1 < self.order.len() {
                    self.index_in_order += 1;
                    self.begin_current();
                } else {
                    self.stop();
                }
            }
            self.playback = Playback::Paused;
        }
        self.insert_queued(tracks);
    }

    fn insert_queued(&mut self, tracks: impl IntoIterator<Item = LocalTrack>) {
        let mut insert_at = (self.index_in_order + 1).min(self.order.len());
        while insert_at < self.order.len() && self.manual.contains(&self.order[insert_at]) {
            insert_at += 1;
        }
        let first = self.tracks.len();
        self.tracks.extend(tracks);
        let indices = first..self.tracks.len();
        self.manual.extend(indices.clone());
        self.order.splice(insert_at..insert_at, indices);
        self.queue_revision = next_view_revision();
    }

    pub fn toggle(&mut self) -> Advance {
        match self.playback {
            Playback::Playing => {
                self.sync_position();
                self.playback = Playback::Paused;
                self.position_at = None;
                Advance::Stay
            }
            Playback::Paused
                if self.current().is_some() && self.audio_ready && self.error.is_none() =>
            {
                self.playback = Playback::Playing;
                self.position_at = Some(Instant::now());
                Advance::Stay
            }
            Playback::Loading if self.current().is_some() => {
                self.playback = Playback::Paused;
                self.audio_ready = false;
                self.position_at = None;
                Advance::CancelLoad
            }
            Playback::Paused if self.current().is_some() => {
                self.playback = Playback::Loading;
                Advance::PlayCurrent
            }
            Playback::Stopped if self.current().is_some() => {
                self.playback = Playback::Loading;
                self.position_ms = 0;
                Advance::PlayCurrent
            }
            _ => Advance::Stay,
        }
    }

    pub fn skip_forward(&mut self) -> Advance {
        if self.tracks.is_empty() {
            return Advance::Stop;
        }
        if self.index_in_order + 1 < self.order.len() {
            self.index_in_order += 1;
            self.begin_current();
            Advance::PlayCurrent
        } else if self.repeat == RepeatMode::Context {
            self.index_in_order = 0;
            self.begin_current();
            Advance::PlayCurrent
        } else {
            self.playback = Playback::Stopped;
            self.position_ms = 0;
            self.position_at = None;
            self.clear_source();
            Advance::Stop
        }
    }

    /// Skip after a resolve miss. Ignores repeat; never wraps; each item once.
    pub fn fail_next(&mut self) -> Advance {
        if self.tracks.is_empty() || self.index_in_order + 1 >= self.order.len() {
            self.playback = Playback::Paused;
            self.position_at = None;
            self.audio_ready = false;
            Advance::Stay
        } else {
            self.index_in_order += 1;
            self.begin_current();
            Advance::PlayCurrent
        }
    }

    pub fn previous(&mut self) -> Advance {
        self.sync_position();
        if self.position_ms > PREVIOUS_RESTART_MS {
            self.seek(0);
            return Advance::SeekZero;
        }
        if self.tracks.is_empty() {
            return Advance::Stop;
        }
        if self.index_in_order > 0 {
            self.index_in_order -= 1;
            self.begin_current();
            Advance::PlayCurrent
        } else if self.repeat == RepeatMode::Context && !self.order.is_empty() {
            self.index_in_order = self.order.len() - 1;
            self.begin_current();
            Advance::PlayCurrent
        } else {
            self.seek(0);
            Advance::SeekZero
        }
    }

    pub fn seek(&mut self, position_ms: u32) {
        let limit = self
            .current()
            .map(|track| track.duration_ms)
            .filter(|duration_ms| *duration_ms > 0)
            .unwrap_or(u32::MAX);
        self.position_ms = position_ms.min(limit);
        self.position_at = (self.playback == Playback::Playing).then(Instant::now);
        self.seek_sequence = self.seek_sequence.wrapping_add(1);
    }

    pub fn set_volume(&mut self, volume: u16) {
        self.volume = volume;
    }

    pub fn set_shuffle(&mut self, enabled: bool) {
        if self.shuffle == enabled {
            return;
        }
        let current = self.current_index();
        let queued = self.queued();
        let history: Vec<usize> = self.order[..self.index_in_order]
            .iter()
            .copied()
            .filter(|index| self.manual.contains(index))
            .collect();
        self.shuffle = enabled;
        if let Some(current) = current {
            if self.manual.contains(&current) && !self.shuffle {
                let mut rest: Vec<usize> = (0..self.tracks.len())
                    .filter(|index| {
                        *index != current
                            && !queued.contains(index)
                            && !self.removed.contains(index)
                    })
                    .collect();
                let after =
                    rest.split_off(rest.partition_point(|&index| index <= self.context_anchor));
                self.index_in_order = rest.len();
                rest.push(current);
                rest.extend(queued);
                rest.extend(after);
                self.order = rest;
                self.queue_revision = next_view_revision();
            } else {
                self.rebuild_order(current, &queued);
            }
            let history_set: HashSet<usize> = history.iter().copied().collect();
            self.order.retain(|index| !history_set.contains(index));
            self.index_in_order = self
                .order
                .iter()
                .position(|&index| index == current)
                .unwrap();
            self.order.splice(
                self.index_in_order..self.index_in_order,
                history.iter().copied(),
            );
            self.index_in_order += history.len();
        }
    }

    pub fn set_repeat(&mut self, mode: RepeatMode) {
        self.repeat = mode;
    }

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn set_loading(&mut self) {
        self.playback = Playback::Loading;
        self.position_at = None;
        self.error = None;
        self.audio_ready = false;
    }

    pub fn set_playing(&mut self, source_label: Option<String>) {
        self.playback = Playback::Playing;
        self.position_at = Some(Instant::now());
        self.error = None;
        self.source_label = source_label;
        self.audio_ready = true;
    }

    pub fn set_resolved_video(&mut self, video_id: String) {
        self.resolved_video_id = Some(video_id);
    }

    fn clear_source(&mut self) {
        self.source_label = None;
        self.resolved_video_id = None;
    }

    pub fn set_paused(&mut self) {
        self.sync_position();
        self.playback = Playback::Paused;
        self.position_at = None;
    }

    /// Stop interpolating time without changing playback. Used when PCM or
    /// the output device is gone; the user-visible position stays put.
    pub fn freeze_clock(&mut self) {
        self.sync_position();
        self.position_at = None;
    }

    pub fn resume_clock(&mut self) {
        if self.playback == Playback::Playing && self.position_at.is_none() {
            self.position_at = Some(Instant::now());
        }
    }

    pub fn clock_running(&self) -> bool {
        self.playback == Playback::Playing && self.position_at.is_some()
    }

    pub fn set_error(&mut self, message: String) {
        self.queue_revision = next_view_revision();
        self.terminal_failure = true;
        self.error = Some(message);
        self.playback = Playback::Paused;
        self.position_at = None;
        self.audio_ready = false;
    }

    pub fn set_nonterminal_error(&mut self, message: String) {
        self.set_error(message);
        self.terminal_failure = false;
    }

    pub fn stop(&mut self) {
        self.sync_position();
        self.playback = Playback::Stopped;
        self.position_at = None;
        self.position_ms = 0;
        self.tracks.clear();
        self.order.clear();
        self.index_in_order = 0;
        self.queue_revision = next_view_revision();
        self.clear_source();
        self.error = None;
        self.audio_ready = false;
        self.manual.clear();
        self.removed.clear();
        self.appended_context.clear();
    }

    pub fn on_ended(&mut self) -> Advance {
        if self.repeat == RepeatMode::Track {
            self.position_ms = 0;
            self.position_at = None;
            self.playback = Playback::Loading;
            Advance::PlayCurrent
        } else {
            self.skip_forward()
        }
    }

    pub fn current(&self) -> Option<&LocalTrack> {
        let index = *self.order.get(self.index_in_order)?;
        self.tracks.get(index)
    }

    pub fn peek_next(&self) -> Option<&LocalTrack> {
        if self.tracks.is_empty() || self.order.is_empty() {
            return None;
        }
        let next = self.index_in_order + 1;
        if next < self.order.len() {
            self.tracks.get(self.order[next])
        } else if self.repeat == RepeatMode::Context {
            self.tracks.get(self.order[0])
        } else {
            None
        }
    }

    pub fn peek_ahead(&self, steps: usize) -> Option<&LocalTrack> {
        let index = self.index_in_order + steps;
        self.tracks.get(*self.order.get(index)?)
    }

    pub fn retry_failed(&mut self, revision: u64, uri: &str, error: &str) -> bool {
        if self.queue_revision != revision
            || self.playback != Playback::Paused
            || !self.terminal_failure
            || self.error.as_deref() != Some(error)
            || self.current().is_none_or(|track| track.uri != uri)
        {
            return false;
        }
        self.begin_current();
        true
    }

    pub fn select_queue_row(&mut self, revision: u64, index: Option<u32>, uri: &str) -> bool {
        if revision != self.queue_revision {
            return false;
        }
        let position = index.map_or(self.index_in_order, |index| {
            self.index_in_order
                .saturating_add(1)
                .saturating_add(index as usize)
        });
        if self
            .order
            .get(position)
            .is_none_or(|&track| self.tracks[track].uri != uri)
        {
            return false;
        }
        self.index_in_order = position;
        self.begin_current();
        true
    }

    pub fn move_queue_row_next(&mut self, revision: u64, index: u32, uri: &str) -> bool {
        let Some(position) = self.queue_row_position(revision, index, uri) else {
            return false;
        };
        let track = self.order.remove(position);
        self.order.insert(self.index_in_order + 1, track);
        self.manual.insert(track);
        self.queue_revision = next_view_revision();
        true
    }

    pub fn remove_queue_row(&mut self, revision: u64, index: u32, uri: &str) -> bool {
        let Some(position) = self.queue_row_position(revision, index, uri) else {
            return false;
        };
        let track = self.order.remove(position);
        self.manual.remove(&track);
        self.removed.insert(track);
        self.queue_revision = next_view_revision();
        true
    }

    fn queue_row_position(&self, revision: u64, index: u32, uri: &str) -> Option<usize> {
        if revision != self.queue_revision || self.order.is_empty() {
            return None;
        }
        let position = self
            .index_in_order
            .checked_add(1)?
            .checked_add(index as usize)?;
        let track = self.tracks.get(*self.order.get(position)?)?;
        (track.uri == uri).then_some(position)
    }

    pub fn select_uri(&mut self, uri: &str, forward: bool) -> bool {
        let Some(index) = self.find_uri(uri, forward) else {
            return false;
        };
        self.index_in_order = index;
        self.begin_current();
        true
    }

    pub fn peek_beyond(
        &self,
        uri: &str,
        found_forward: bool,
        forward: bool,
    ) -> Option<&LocalTrack> {
        let at = self.find_uri(uri, found_forward)?;
        let position = if forward {
            if at + 1 < self.order.len() {
                at + 1
            } else if self.repeat == RepeatMode::Context {
                0
            } else {
                return None;
            }
        } else if at > 0 {
            at - 1
        } else if self.repeat == RepeatMode::Context {
            self.order.len() - 1
        } else {
            return None;
        };
        self.tracks.get(*self.order.get(position)?)
    }

    fn find_uri(&self, uri: &str, forward: bool) -> Option<usize> {
        let current = self.index_in_order;
        let len = self.order.len();
        let is_uri = |position: &usize| {
            self.order
                .get(*position)
                .and_then(|&track_index| self.tracks.get(track_index))
                .is_some_and(|track| track.uri == uri)
        };
        if forward {
            (current + 1..len).chain(0..current).find(is_uri)
        } else {
            (0..current)
                .rev()
                .chain((current + 1..len).rev())
                .find(is_uri)
        }
    }

    pub fn peek_previous(&self) -> Option<&LocalTrack> {
        if self.tracks.is_empty() || self.order.is_empty() {
            return None;
        }
        if self.index_in_order > 0 {
            self.tracks.get(self.order[self.index_in_order - 1])
        } else if self.repeat == RepeatMode::Context {
            self.tracks.get(*self.order.last()?)
        } else {
            None
        }
    }

    pub fn current_index(&self) -> Option<usize> {
        self.order.get(self.index_in_order).copied()
    }

    pub fn occurrence_key(&self, track: &LocalTrack) -> Option<(u64, usize)> {
        self.tracks
            .iter()
            .position(|candidate| std::ptr::eq(candidate, track))
            .map(|index| (self.occurrence_epoch, index))
    }

    pub fn occurrence_for_uri(&self, uri: &str) -> Option<(u64, usize)> {
        let mut matches = self
            .order
            .iter()
            .copied()
            .filter(|&index| self.tracks[index].uri == uri);
        let index = matches.next()?;
        matches
            .next()
            .is_none()
            .then_some((self.occurrence_epoch, index))
    }

    pub fn uri_is_ambiguous(&self, uri: &str) -> bool {
        self.order
            .iter()
            .filter(|&&index| self.tracks[index].uri == uri)
            .take(2)
            .count()
            > 1
    }

    pub fn playback(&self) -> Playback {
        self.playback
    }

    pub(super) fn can_seek_audio(&self) -> bool {
        self.audio_ready && matches!(self.playback, Playback::Playing | Playback::Paused)
    }

    pub fn source_label(&self) -> Option<&str> {
        self.source_label.as_deref()
    }

    pub fn volume(&self) -> u16 {
        self.volume
    }

    pub fn position_now(&self) -> u32 {
        match (self.playback, self.position_at) {
            (Playback::Playing, Some(at)) => {
                let elapsed = at.elapsed().as_millis() as u32;
                let limit = self
                    .current()
                    .map_or(u32::MAX, |track| track.duration_ms.max(self.position_ms));
                self.position_ms.saturating_add(elapsed).min(limit)
            }
            _ => self.position_ms,
        }
    }

    /// Replaces the current track's length with the one the audio itself
    /// reports: a third-party match is rarely exactly as long as Spotify's
    /// recording, and the bar and its seeks must follow what is playing.
    /// Answers whether anything changed.
    pub fn set_current_duration(&mut self, duration_ms: u32) -> bool {
        if duration_ms == 0 {
            return false;
        }
        let Some(index) = self.current_index() else {
            return false;
        };
        let Some(track) = self.tracks.get_mut(index) else {
            return false;
        };
        if track.duration_ms == duration_ms {
            return false;
        }
        track.duration_ms = duration_ms;
        true
    }

    pub fn snapshot(&self) -> LocalState {
        LocalState {
            playback: self.playback,
            alternate_pcm_started: false,
            loading: false,
            track: self.current().cloned(),
            resolved_video_id: self.resolved_video_id.clone(),
            position_ms: self.position_now(),
            position_at: self.clock_running().then(Instant::now),
            volume: self.volume,
            shuffle: self.shuffle,
            repeat: self.repeat,
            connected: self.connected,
            username: String::new(),
            active_client: String::new(),
            error: self.error.clone(),
            alternate_terminal_failure: self.terminal_failure && self.error.is_some(),
            seek_sequence: self.seek_sequence,
            queue: self.upcoming(),
            queue_revision: self.queue_revision,
            source_label: self.source_label.clone(),
        }
    }

    fn upcoming(&self) -> Vec<LocalTrack> {
        if self.order.is_empty() {
            return Vec::new();
        }
        self.order
            .iter()
            .skip(self.index_in_order + 1)
            .filter_map(|index| self.tracks.get(*index).cloned())
            .collect()
    }

    fn begin_current(&mut self) {
        if let Some(current) = self.current_index()
            && (current < self.context_len || self.appended_context.contains(&current))
            && !self.manual.contains(&current)
        {
            self.context_anchor = current;
        }
        self.queue_revision = next_view_revision();
        self.position_ms = 0;
        self.position_at = None;
        self.playback = Playback::Loading;
        self.error = None;
        self.clear_source();
        self.audio_ready = false;
    }

    fn sync_position(&mut self) {
        self.position_ms = self.position_now();
        if self.playback != Playback::Playing {
            self.position_at = None;
        }
    }

    fn queued(&self) -> Vec<usize> {
        self.order
            .iter()
            .skip(self.index_in_order + 1)
            .copied()
            .filter(|index| self.manual.contains(index))
            .collect()
    }

    fn rebuild_order(&mut self, current: usize, queued: &[usize]) {
        let n = self.tracks.len();
        if n == 0 {
            self.order.clear();
            self.index_in_order = 0;
            return;
        }
        let current = current.min(n - 1);
        let queued: Vec<usize> = queued
            .iter()
            .copied()
            .filter(|&index| index != current && index < n)
            .collect();
        let mut rest: Vec<usize> = (0..n)
            .filter(|index| {
                *index != current && !queued.contains(index) && !self.removed.contains(index)
            })
            .collect();
        let mut order = Vec::with_capacity(n);
        if self.shuffle {
            fisher_yates(&mut rest);
            order.push(current);
            order.extend(queued);
            order.extend(rest);
            self.index_in_order = 0;
        } else {
            let after = rest.split_off(rest.partition_point(|&index| index < current));
            self.index_in_order = rest.len();
            order.extend(rest);
            order.push(current);
            order.extend(queued);
            order.extend(after);
        }
        self.order = order;
        self.queue_revision = next_view_revision();
    }

    #[cfg(test)]
    fn force_order(&mut self, order: Vec<usize>, index_in_order: usize) {
        self.order = order;
        self.index_in_order = index_in_order;
    }

    #[cfg(test)]
    fn set_position_ms(&mut self, position_ms: u32) {
        self.position_ms = position_ms;
        self.position_at = None;
    }
}

fn fisher_yates(items: &mut [usize]) {
    if items.len() < 2 {
        return;
    }
    let mut rng = rand::rng();
    for i in (1..items.len()).rev() {
        let j = rng.random_range(0..=i);
        items.swap(i, j);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(uri: &str, title: &str) -> LocalTrack {
        LocalTrack {
            uri: uri.into(),
            title: title.into(),
            artists: vec!["Artist".into()],
            album: "Album".into(),
            art_url: None,
            art_small_url: None,
            duration_ms: 180_000,
            is_episode: false,
            video_id: None,
            selected_direct: false,
            imported_row: None,
        }
    }

    fn session_with(titles: &[&str], offset: usize) -> Session {
        let mut session = Session::new(1000);
        let tracks = titles
            .iter()
            .enumerate()
            .map(|(index, title)| track(&format!("spotify:track:{index}"), title))
            .collect();
        session.load(tracks, offset, true, Some(false), 0);
        session
    }

    #[test]
    fn previous_past_three_seconds_seeks_to_zero() {
        let mut session = session_with(&["a", "b", "c"], 1);
        session.set_playing(None);
        session.set_position_ms(4_000);
        assert_eq!(session.previous(), Advance::SeekZero);
        assert_eq!(session.position_now(), 0);
        assert_eq!(session.current().unwrap().title, "b");
    }

    #[test]
    fn previous_near_start_goes_back_a_track() {
        let mut session = session_with(&["a", "b", "c"], 1);
        session.set_playing(None);
        session.set_position_ms(500);
        assert_eq!(session.previous(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "a");
    }

    #[test]
    fn next_stops_at_end_when_repeat_is_off() {
        let mut session = session_with(&["a", "b"], 1);
        assert_eq!(session.skip_forward(), Advance::Stop);
        assert_eq!(session.playback(), Playback::Stopped);
    }

    #[test]
    fn peek_next_does_not_move_current() {
        let mut session = session_with(&["a", "b", "c"], 0);
        session.set_repeat(RepeatMode::Off);
        assert_eq!(session.peek_next().unwrap().title, "b");
        assert_eq!(session.current().unwrap().title, "a");
        session.set_repeat(RepeatMode::Context);
        session.index_in_order = 2;
        assert_eq!(session.peek_next().unwrap().title, "a");
    }

    #[test]
    fn next_wraps_when_repeat_context() {
        let mut session = session_with(&["a", "b"], 1);
        session.set_repeat(RepeatMode::Context);
        assert_eq!(session.skip_forward(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "a");
    }

    #[test]
    fn next_advances_even_when_repeat_track() {
        let mut session = session_with(&["a", "b"], 0);
        session.set_repeat(RepeatMode::Track);
        assert_eq!(session.skip_forward(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "b");
    }

    #[test]
    fn ended_respects_repeat_track() {
        let mut session = session_with(&["a", "b"], 0);
        session.set_repeat(RepeatMode::Track);
        assert_eq!(session.on_ended(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "a");
    }

    #[test]
    fn shuffle_keeps_current_and_contains_every_track() {
        let mut session = session_with(&["a", "b", "c", "d"], 2);
        session.set_shuffle(true);
        assert_eq!(session.current().unwrap().title, "c");
        let mut titles: Vec<_> = session
            .order
            .iter()
            .map(|index| session.tracks[*index].title.clone())
            .collect();
        titles.sort();
        assert_eq!(titles, ["a", "b", "c", "d"]);
        session.set_shuffle(false);
        assert_eq!(session.current().unwrap().title, "c");
        assert_eq!(session.order, vec![0, 1, 2, 3]);
    }

    #[test]
    fn append_skips_tracks_already_held_and_keeps_the_rest() {
        let mut session = session_with(&["a", "b"], 0);
        let added = session.append(vec![
            track("spotify:track:1", "b again"),
            track("spotify:track:9", "c"),
            track("spotify:track:9", "c again"),
        ]);
        assert_eq!(added, 1);
        let uris: Vec<&str> = session.tracks.iter().map(|t| t.uri.as_str()).collect();
        assert_eq!(
            uris,
            ["spotify:track:0", "spotify:track:1", "spotify:track:9"]
        );
        assert_eq!(session.order.len(), 3);
    }

    #[test]
    fn add_to_queue_appends_upcoming() {
        let mut session = session_with(&["a"], 0);
        session.add_to_queue(track("spotify:track:z", "z"));
        let snap = session.snapshot();
        assert_eq!(snap.queue.len(), 1);
        assert_eq!(snap.queue[0].title, "z");
    }

    #[test]
    fn queued_tracks_play_before_remaining_context_fifo() {
        let mut session = session_with(&["a", "b", "c"], 0);
        session.add_to_queue(track("spotify:track:q1", "q1"));
        session.add_to_queue(track("spotify:track:q2", "q2"));
        let upcoming: Vec<_> = session
            .snapshot()
            .queue
            .into_iter()
            .map(|track| track.title)
            .collect();
        assert_eq!(upcoming, ["q1", "q2", "b", "c"]);
        assert_eq!(session.skip_forward(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "q1");
        assert_eq!(session.skip_forward(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "q2");
        assert_eq!(session.skip_forward(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "b");
    }

    #[test]
    fn pause_with_loaded_audio_resumes_without_reload() {
        let mut session = session_with(&["a", "b"], 0);
        session.set_playing(None);
        assert_eq!(session.toggle(), Advance::Stay);
        assert_eq!(session.playback(), Playback::Paused);
        assert_eq!(session.toggle(), Advance::Stay);
        assert_eq!(session.playback(), Playback::Playing);
    }

    #[test]
    fn pause_without_loaded_audio_retries() {
        let mut session = session_with(&["a"], 0);
        session.set_error("No confident match".into());
        assert_eq!(session.playback(), Playback::Paused);
        assert_eq!(session.toggle(), Advance::PlayCurrent);
    }

    #[test]
    fn toggle_while_loading_cancels_without_reload() {
        let mut session = session_with(&["a"], 0);
        assert_eq!(session.playback(), Playback::Loading);
        assert_eq!(session.toggle(), Advance::CancelLoad);
        assert_eq!(session.playback(), Playback::Paused);
        assert_eq!(session.toggle(), Advance::PlayCurrent);
    }

    #[test]
    fn fail_next_ignores_repeat_context_and_does_not_wrap() {
        let mut session = session_with(&["a", "b"], 0);
        session.set_repeat(RepeatMode::Context);
        session.set_error("miss a".into());
        assert_eq!(session.fail_next(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "b");
        session.set_error("miss b".into());
        assert_eq!(session.fail_next(), Advance::Stay);
        let snap = session.snapshot();
        assert_eq!(snap.playback, Playback::Paused);
        assert_eq!(snap.error.as_deref(), Some("miss b"));
        assert_eq!(session.current().unwrap().title, "b");
    }

    #[test]
    fn on_ended_still_wraps_with_repeat_context() {
        let mut session = session_with(&["a", "b"], 1);
        session.set_repeat(RepeatMode::Context);
        assert_eq!(session.on_ended(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "a");
    }

    #[test]
    fn shuffle_next_follows_forced_order() {
        let mut session = session_with(&["a", "b", "c"], 0);
        session.shuffle = true;
        session.force_order(vec![0, 2, 1], 0);
        assert_eq!(session.skip_forward(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "c");
        assert_eq!(session.skip_forward(), Advance::PlayCurrent);
        assert_eq!(session.current().unwrap().title, "b");
    }

    #[test]
    fn adopt_tracks_keeps_current_and_fills_queue() {
        let mut session = session_with(&["a"], 0);
        session.set_playing(None);
        session.adopt_tracks(
            vec![
                track("spotify:track:0", "a"),
                track("spotify:track:1", "b"),
                track("spotify:track:2", "c"),
            ],
            0,
            false,
        );
        assert_eq!(session.current().unwrap().title, "a");
        assert_eq!(session.playback(), Playback::Playing);
        let queue: Vec<_> = session
            .snapshot()
            .queue
            .into_iter()
            .map(|track| track.title)
            .collect();
        assert_eq!(queue, ["b", "c"]);
    }

    #[test]
    fn adopt_tracks_keeps_manual_queue_items() {
        let mut session = session_with(&["a"], 0);
        session.add_to_queue(track("spotify:track:z", "z"));
        session.adopt_tracks(
            vec![track("spotify:track:0", "a"), track("spotify:track:1", "b")],
            0,
            false,
        );
        let queue: Vec<_> = session
            .snapshot()
            .queue
            .into_iter()
            .map(|track| track.title)
            .collect();
        assert!(queue.contains(&"b".to_string()));
        assert!(queue.contains(&"z".to_string()));
    }

    #[test]
    fn snapshot_maps_queue_and_source() {
        let mut session = session_with(&["a", "b"], 0);
        session.set_playing(Some("Piped match".into()));
        let snap = session.snapshot();
        assert_eq!(snap.playback, Playback::Playing);
        assert_eq!(snap.source_label.as_deref(), Some("Piped match"));
        assert_eq!(snap.queue[0].title, "b");
        assert!(snap.connected);
    }

    #[test]
    fn snapshot_timestamps_playing_position_at_now() {
        let mut session = session_with(&["a"], 0);
        session.set_playing(None);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let snap = session.snapshot();
        let elapsed = std::time::Instant::now()
            .duration_since(snap.position_at.expect("a running clock is timestamped"));
        assert!(
            elapsed < std::time::Duration::from_millis(20),
            "position_at must be the emit moment, not the stale start: {elapsed:?}"
        );
    }

    #[test]
    fn freeze_clock_holds_position_until_resume() {
        let mut session = session_with(&["a"], 0);
        session.set_playing(None);
        session.set_position_ms(1_000);
        session.resume_clock();
        std::thread::sleep(std::time::Duration::from_millis(30));
        session.freeze_clock();
        let frozen = session.position_now();
        assert!(frozen >= 1_000);
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(session.position_now(), frozen);
        assert!(!session.clock_running());
        session.resume_clock();
        assert!(session.clock_running());
    }
}
