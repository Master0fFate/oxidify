use std::cmp::{Ordering, Reverse};
use std::collections::BTreeSet;

use super::matching::{Candidate, TrackQuery};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    Found,
    NeedsCheck,
    NotFound,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Assessment {
    pub verdict: Verdict,
    pub selected: Option<Candidate>,
    pub candidates: Vec<Candidate>,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum TitleFit {
    Tentative,
    Decorated,
    Exact,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum ArtistFit {
    Unattributed,
    Credited,
    TitleCredit,
    Expected,
    Corroborated,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Source {
    Credited,
    Vevo,
    Topic,
}

struct Attribution {
    artist: String,
    source: Source,
    remaster_year: Option<u16>,
}

struct Evidence {
    automatic: bool,
    artist_fit: ArtistFit,
    title: TitleFit,
    duration_gap: Option<u32>,
    attribution: Option<Attribution>,
}

impl Evidence {
    fn rank(&self) -> impl Ord + use<> {
        (
            self.automatic,
            self.automatic && self.duration_gap.is_some(),
            self.artist_fit,
            self.attribution.as_ref().map(|credit| credit.source),
            self.title >= TitleFit::Decorated,
            self.duration_gap.map(Reverse),
            self.title,
        )
    }

    fn near_tie(&self, other: &Self) -> bool {
        self.artist_fit == other.artist_fit
            && other.title >= TitleFit::Decorated
            && match (self.duration_gap, other.duration_gap) {
                (Some(left), Some(right)) => left.abs_diff(right) <= 1_500,
                (None, None) => true,
                _ => false,
            }
    }
}

struct ExpectedTrack {
    titles: Vec<TitleKey>,
    artists: Vec<ArtistKey>,
    duration: Option<u32>,
}

struct TitleKey {
    text: String,
    mark: Label,
    removed_year: Option<u16>,
    removed_feature: Option<String>,
}

struct TitleForm<'a> {
    stem: &'a str,
    tail: Option<Suffix<'a>>,
    removed_year: Option<u16>,
    removed_feature: Option<&'a str>,
}

struct TitledCredit<'a> {
    recording: &'a str,
    artist: &'a str,
    removed_year: Option<u16>,
    decorated: bool,
}

struct ArtistKey {
    name: String,
    compact: String,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Label {
    Other,
    Presentation,
    Remaster(Option<u16>),
    Feature,
    Version,
}

#[derive(Clone, Copy)]
struct Suffix<'a> {
    base: &'a str,
    label: Label,
    feature: Option<&'a str>,
    enclosed: bool,
}

pub fn assess_match(query: &TrackQuery, candidates: Vec<Candidate>) -> Assessment {
    let track = ExpectedTrack::new(query);
    let conflicts = conflicting_ids(&candidates);
    let mut ranked: Vec<_> = candidates
        .into_iter()
        .filter_map(|candidate| track.evidence(&candidate).map(|score| (candidate, score)))
        .collect();
    let selected = strongest(
        &track,
        &conflicts,
        ranked.iter().map(|(candidate, score)| (candidate, score)),
    )
    .cloned();
    let verdict = if selected.is_some() {
        Verdict::Found
    } else if ranked.is_empty() {
        Verdict::NotFound
    } else {
        Verdict::NeedsCheck
    };
    ranked.sort_by(|(left, left_score), (right, right_score)| {
        (selected.as_ref() == Some(right))
            .cmp(&(selected.as_ref() == Some(left)))
            .then_with(|| rank_candidates((left, left_score), (right, right_score)))
    });
    Assessment {
        verdict,
        selected,
        candidates: ranked.into_iter().map(|(candidate, _)| candidate).collect(),
    }
}

pub(crate) fn confirms_catalog_track(query: &TrackQuery, candidate: &Candidate) -> bool {
    ExpectedTrack::new(query)
        .evidence(candidate)
        .is_some_and(|score| score.automatic)
}

pub(crate) fn bulk_suggestion<'a>(
    query: &TrackQuery,
    candidates: &'a [Candidate],
) -> Option<&'a Candidate> {
    choose(query, candidates)
}

pub(crate) fn playlist_match<'a>(
    query: &TrackQuery,
    candidates: &'a [Candidate],
) -> Option<&'a Candidate> {
    choose(query, candidates)
}

pub(crate) fn playlist_match_title(title: &str) -> Vec<String> {
    title_keys(title, false)
        .into_iter()
        .map(|key| key.text)
        .collect()
}

fn choose<'a>(query: &TrackQuery, candidates: &'a [Candidate]) -> Option<&'a Candidate> {
    let track = ExpectedTrack::new(query);
    let conflicts = conflicting_ids(candidates);
    let ranked: Vec<_> = candidates
        .iter()
        .filter_map(|candidate| track.evidence(candidate).map(|score| (candidate, score)))
        .collect();
    strongest(
        &track,
        &conflicts,
        ranked.iter().map(|(candidate, score)| (*candidate, score)),
    )
}

fn conflicting_ids(candidates: &[Candidate]) -> BTreeSet<String> {
    let mut by_id: Vec<_> = candidates
        .iter()
        .filter(|candidate| !candidate.id.trim().is_empty())
        .collect();
    by_id.sort_unstable_by_key(|&candidate| candidate.id.trim());
    by_id
        .chunk_by(|left, right| left.id.trim() == right.id.trim())
        .filter(|group| group.len() > 1 && descriptions_disagree(group))
        .map(|group| group[0].id.trim().to_owned())
        .collect()
}

fn descriptions_disagree(group: &[&Candidate]) -> bool {
    let titles = group
        .iter()
        .map(|candidate| description_title(&candidate.title))
        .filter(|(title, _)| !title.is_empty());
    let uploaders = group
        .iter()
        .map(|candidate| fold(&candidate.uploader))
        .filter(|uploader| !uploader.is_empty());
    if disagree(titles) || disagree(uploaders) {
        return true;
    }
    let (shortest, longest) = group
        .iter()
        .filter_map(|candidate| valid_duration(candidate.duration_ms))
        .fold((u32::MAX, 0), |(min, max), duration| {
            (min.min(duration), max.max(duration))
        });
    longest.saturating_sub(shortest) > close_gap(shortest)
}

fn disagree<T: Eq>(mut values: impl Iterator<Item = T>) -> bool {
    values
        .next()
        .is_some_and(|first| values.any(|value| value != first))
}

fn description_title(raw: &str) -> (String, Label) {
    let mut title = raw.trim();
    let mut tail = suffix(title);
    for _ in 0..5 {
        let Some(Suffix {
            base,
            label: Label::Presentation,
            ..
        }) = tail
        else {
            break;
        };
        title = base;
        tail = suffix(title);
    }
    (fold(title), tail.map_or(Label::Other, |tail| tail.label))
}

fn rank_candidates(left: (&Candidate, &Evidence), right: (&Candidate, &Evidence)) -> Ordering {
    right.1.rank().cmp(&left.1.rank()).then_with(|| {
        (
            &left.0.id,
            &left.0.title,
            &left.0.uploader,
            left.0.duration_ms,
        )
            .cmp(&(
                &right.0.id,
                &right.0.title,
                &right.0.uploader,
                right.0.duration_ms,
            ))
    })
}

fn strongest<'c, 'e>(
    track: &ExpectedTrack,
    conflicts: &BTreeSet<String>,
    candidates: impl Iterator<Item = (&'c Candidate, &'e Evidence)> + Clone,
) -> Option<&'c Candidate> {
    let mut candidates =
        candidates.filter(|(candidate, _)| !conflicts.contains(candidate.id.trim()));
    if track.artists.is_empty() {
        return agreeing_uploads(track, candidates);
    }
    let (best, score) = candidates
        .clone()
        .filter(|(_, score)| score.automatic)
        .min_by(|&left, &right| rank_candidates(left, right))?;
    (!candidates.any(|(other, other_score)| {
        other.id.trim() != best.id.trim()
            && score.near_tie(other_score)
            && !(matches!(
                score.artist_fit,
                ArtistFit::TitleCredit | ArtistFit::Corroborated
            ) && other_score.automatic
                && consistent_recording_metadata(best, other))
    }))
    .then_some(best)
}

fn consistent_recording_metadata(left: &Candidate, right: &Candidate) -> bool {
    recording_year(&left.title) == recording_year(&right.title)
        && valid_duration(left.duration_ms)
            .zip(valid_duration(right.duration_ms))
            .is_none_or(|(left, right)| left.abs_diff(right) <= close_gap(left.min(right)))
}

fn agreeing_uploads<'c, 'e>(
    track: &ExpectedTrack,
    candidates: impl Iterator<Item = (&'c Candidate, &'e Evidence)> + Clone,
) -> Option<&'c Candidate> {
    let mut attributed = candidates
        .filter_map(|(candidate, score)| Some((candidate, score, score.attribution.as_ref()?)));
    let (_, _, first) = attributed.clone().next()?;
    let mut remaster_year = None;
    for (_, _, credit) in attributed.clone() {
        if credit.artist != first.artist {
            return None;
        }
        if let Some(year) = credit.remaster_year {
            if remaster_year.is_some_and(|seen| seen != year) {
                return None;
            }
            remaster_year = Some(year);
        }
    }
    let close = |score: &Evidence| track.close(score.duration_gap);
    let (best, score, credit) = attributed
        .clone()
        .filter(|(candidate, score, credit)| {
            close(score)
                && valid_duration(candidate.duration_ms).is_some_and(|duration| {
                    attributed
                        .clone()
                        .any(|(other, other_score, other_credit)| {
                            candidate.id.trim() != other.id.trim()
                                && credit.source != other_credit.source
                                && close(other_score)
                                && valid_duration(other.duration_ms).is_some_and(|other_duration| {
                                    duration.abs_diff(other_duration)
                                        <= close_gap(duration.min(other_duration))
                                })
                        })
                })
        })
        .min_by(|&(left, left_score, _), &(right, right_score, _)| {
            rank_candidates((left, left_score), (right, right_score))
        })?;
    (!attributed.any(|(other, other_score, other_credit)| {
        other.id.trim() != best.id.trim()
            && other_credit.source == credit.source
            && score.near_tie(other_score)
    }))
    .then_some(best)
}

impl ExpectedTrack {
    fn new(query: &TrackQuery) -> Self {
        let mut names: Vec<_> = query
            .artists
            .iter()
            .map(|artist| fold(artist))
            .filter(|name| !name.is_empty())
            .collect();
        if !names.is_empty()
            && let Some(feature) =
                title_forms(&query.title, true).find_map(|form| form.removed_feature)
            && !names.contains(&fold(feature))
            && label(&fold(feature)) != Label::Version
        {
            names.extend(
                artist_parts(feature)
                    .map(fold)
                    .filter(|name| !name.is_empty()),
            );
        }
        let mut artists: Vec<_> = names
            .into_iter()
            .map(|name| ArtistKey {
                compact: compact(&name),
                name,
            })
            .collect();
        artists.sort_by(|left, right| left.name.cmp(&right.name));
        artists.dedup_by(|left, right| left.name == right.name);
        Self {
            titles: title_keys(&query.title, true),
            artists,
            duration: valid_duration(query.duration_ms),
        }
    }

    fn evidence(&self, candidate: &Candidate) -> Option<Evidence> {
        if self.titles.is_empty() || candidate.id.trim().is_empty() {
            return None;
        }
        let duration_gap = self
            .duration
            .zip(valid_duration(candidate.duration_ms))
            .map(|(expected, actual)| expected.abs_diff(actual));
        let (title, artist_fit, attribution, channel_conflict) = if self.artists.is_empty() {
            let (title, attribution) = self.upload_credit(candidate)?;
            (title, ArtistFit::Unattributed, attribution, false)
        } else {
            let channel = self.channel_artists(&candidate.uploader);
            let (title, artist_fit) =
                self.title_fit(&candidate.title, channel.as_deref().unwrap_or_default())?;
            if channel.is_none() && artist_fit != ArtistFit::TitleCredit {
                return None;
            }
            (title, artist_fit, None, channel.is_none())
        };
        if self
            .duration
            .zip(duration_gap)
            .is_some_and(|(expected, gap)| {
                let limit = if artist_fit >= ArtistFit::Credited {
                    (expected / 5).clamp(8_000, 45_000)
                } else {
                    (expected / 8).clamp(5_000, 30_000)
                };
                gap > limit
            })
        {
            return None;
        }
        Some(Evidence {
            automatic: !channel_conflict
                && title >= TitleFit::Decorated
                && artist_fit >= ArtistFit::TitleCredit
                && match (self.duration, duration_gap) {
                    (Some(expected), Some(gap)) => gap <= (expected / 18).clamp(2_000, 12_000),
                    (Some(_), None) => artist_fit != ArtistFit::Expected,
                    (None, _) => true,
                },
            artist_fit,
            title,
            duration_gap,
            attribution,
        })
    }

    fn close(&self, gap: Option<u32>) -> bool {
        self.duration
            .zip(gap)
            .is_some_and(|(expected, gap)| gap <= close_gap(expected))
    }

    fn artist_index(&self, name: &str) -> Option<usize> {
        if let Some(index) = self.artists.iter().position(|artist| artist.name == name) {
            return Some(index);
        }
        let name = compact(name);
        if name.chars().count() < 4 {
            return None;
        }
        let mut matches = self
            .artists
            .iter()
            .enumerate()
            .filter(|(_, artist)| artist.compact == name);
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    }

    fn artist_credits(&self, raw: &str) -> Option<Vec<usize>> {
        let named = |text| {
            if let Some(index) = self.artist_index(&fold(text)) {
                Some(vec![index])
            } else {
                artist_parts(text)
                    .map(|part| self.artist_index(&fold(part)))
                    .collect::<Option<Vec<_>>>()
            }
        };
        let mut credits = if let Some((base, guest)) = enclosed_suffix(raw.trim())
            && let Some(guest) = feature_name(guest)
            && !base.trim().is_empty()
        {
            let mut credits = named(base)?;
            credits.extend(named(guest)?);
            credits
        } else {
            named(raw)?
        };
        credits.sort_unstable();
        credits.dedup();
        (!credits.is_empty()).then_some(credits)
    }

    fn channel_artists(&self, uploader: &str) -> Option<Vec<usize>> {
        let uploader = uploader.trim();
        if let Some(artists) = self.artist_credits(uploader) {
            return Some(artists);
        }
        if let Some(base) = topic_artist(uploader) {
            return self.artist_credits(base);
        }
        let name = fold(uploader);
        if let Some(base) = vevo_artist(&name) {
            let artists = self.artist_credits(base);
            if artists.is_some() || name.ends_with(" vevo") || uploader.ends_with("VEVO") {
                return artists;
            }
        }
        if let Some(base) = name.strip_suffix(" official artist channel") {
            return self.artist_credits(base);
        }
        Some(
            [" official channel", " official"]
                .iter()
                .find_map(|suffix| self.artist_credits(name.strip_suffix(suffix)?))
                .or_else(|| {
                    uploader.strip_prefix('@')?;
                    self.artist_credits(name.strip_suffix("official")?)
                })
                .unwrap_or_default(),
        )
    }

    fn artist_fit(&self, channel: &[usize], credit: &[usize]) -> ArtistFit {
        if channel.len() == self.artists.len() {
            ArtistFit::Expected
        } else if credit.len() == self.artists.len() {
            ArtistFit::TitleCredit
        } else if !channel.is_empty() || !credit.is_empty() {
            ArtistFit::Credited
        } else {
            ArtistFit::Unattributed
        }
    }

    fn title_fit(&self, title: &str, channel: &[usize]) -> Option<(TitleFit, ArtistFit)> {
        let direct = self.compare_title(title, channel, None).map(|fit| {
            let credit = self.with_featured(title, channel.to_vec());
            (fit, self.artist_fit(channel, &credit))
        });
        if direct == Some((TitleFit::Exact, ArtistFit::Expected)) {
            return direct;
        }
        direct.max(
            credited_titles(title)
                .filter_map(|credit| {
                    let artists = self.artist_credits(credit.artist)?;
                    let named = self.with_featured(credit.recording, artists);
                    let fit = self.compare_credit(&credit, &named)?;
                    let artist_fit = if named.len() != self.artists.len() {
                        ArtistFit::Credited
                    } else if channel.len() == self.artists.len() {
                        ArtistFit::Corroborated
                    } else {
                        ArtistFit::TitleCredit
                    };
                    Some((fit, artist_fit))
                })
                .max(),
        )
    }

    fn with_featured(&self, recording: &str, mut artists: Vec<usize>) -> Vec<usize> {
        if !artists.is_empty()
            && let Some(feature) = title_forms(recording, true)
                .find_map(|form| form.removed_feature)
                .and_then(|name| self.artist_credits(name))
        {
            artists.extend(feature);
            artists.sort_unstable();
            artists.dedup();
        }
        artists
    }

    fn compare_credit(&self, credit: &TitledCredit<'_>, artists: &[usize]) -> Option<TitleFit> {
        self.compare_title(credit.recording, artists, credit.removed_year)
            .map(|fit| {
                if credit.decorated {
                    fit.min(TitleFit::Decorated)
                } else {
                    fit
                }
            })
    }

    fn upload_credit(&self, candidate: &Candidate) -> Option<(TitleFit, Option<Attribution>)> {
        let uploader = candidate.uploader.trim();
        let name = fold(uploader);
        let (artist, source, packed) = if let Some(base) = topic_artist(uploader) {
            (fold(base), Source::Topic, false)
        } else if let Some(base) = vevo_artist(&name)
            && (name.ends_with(" vevo") || uploader.ends_with("VEVO"))
        {
            (base.to_owned(), Source::Vevo, !name.ends_with(" vevo"))
        } else {
            (name, Source::Credited, false)
        };
        let direct = self.compare_title(&candidate.title, &[], None);
        if artist.is_empty() {
            return direct.map(|fit| (fit, None));
        }
        let credited = credited_titles(&candidate.title)
            .filter_map(|credit| {
                let name = fold(credit.artist);
                if name != artist && !(packed && compact(&name) == artist) {
                    return None;
                }
                let fit = self.compare_credit(&credit, &[])?;
                Some((
                    fit,
                    name,
                    recording_year(credit.recording).or(credit.removed_year),
                ))
            })
            .max();
        let title = direct.max(credited.as_ref().map(|(fit, _, _)| *fit))?;
        let attribution = match credited {
            Some((fit, artist, remaster_year)) if fit >= TitleFit::Decorated => Some(Attribution {
                artist,
                source,
                remaster_year,
            }),
            _ if source != Source::Credited
                && direct.is_some_and(|fit| fit >= TitleFit::Decorated) =>
            {
                Some(Attribution {
                    artist,
                    source,
                    remaster_year: recording_year(&candidate.title),
                })
            }
            _ => None,
        };
        Some((title, attribution))
    }

    fn compare_title(
        &self,
        raw: &str,
        credited_artists: &[usize],
        removed_year: Option<u16>,
    ) -> Option<TitleFit> {
        let mut best = None;
        for (depth, form) in title_forms(raw, true).enumerate() {
            let text = fold(form.stem);
            let mark = form.tail.map_or(Label::Other, |tail| tail.label);
            let feature = form.removed_feature.map(fold);
            let featuring = form
                .removed_feature
                .and_then(|name| self.artist_credits(name));
            for (expected_depth, key) in self.titles.iter().enumerate() {
                if key.text != text {
                    continue;
                }
                let feature_matches = match (key.removed_feature.as_deref(), feature.as_deref()) {
                    (Some(expected), Some(actual)) => {
                        if fold(expected) != actual
                            && (featuring.is_none() || self.artist_credits(expected) != featuring)
                        {
                            continue;
                        }
                        true
                    }
                    (Some(expected), None) => {
                        self.artist_credits(expected).is_some_and(|artists| {
                            artists.iter().all(|index| credited_artists.contains(index))
                        })
                    }
                    (None, Some(_)) => featuring.is_some(),
                    (None, None) => true,
                };
                let year_conflict = key
                    .removed_year
                    .zip(form.removed_year.or(removed_year))
                    .is_some_and(|(expected, actual)| expected != actual);
                let version_punctuation = matches!(
                    (key.mark, mark),
                    (Label::Version, Label::Other) | (Label::Other, Label::Version)
                );
                let fit = if !(key.mark == mark || version_punctuation)
                    || year_conflict
                    || !feature_matches
                {
                    TitleFit::Tentative
                } else if depth + expected_depth == 0 {
                    return Some(TitleFit::Exact);
                } else {
                    TitleFit::Decorated
                };
                best = best.max(Some(fit));
            }
            if !credited_artists.is_empty()
                && best.is_none()
                && feature.is_none()
                && let Some(Suffix {
                    base,
                    label: Label::Other,
                    enclosed: true,
                    ..
                }) = form.tail
            {
                let base = fold(base);
                if self.titles.iter().any(|key| key.text == base) {
                    best = Some(TitleFit::Tentative);
                }
            }
        }
        best
    }
}

fn valid_duration(duration: Option<u32>) -> Option<u32> {
    duration.filter(|&value| value != 0)
}

fn close_gap(duration: u32) -> u32 {
    (duration / 50).clamp(1_100, 4_000)
}

fn compact(name: &str) -> String {
    name.chars().filter(|&ch| ch != ' ').collect()
}

fn artist_parts(mut raw: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let text = raw.trim();
        if text.is_empty() {
            return None;
        }
        for (i, ch) in text.char_indices() {
            if matches!(halfwidth(ch), '&' | ',' | '+' | ';' | '、') {
                raw = &text[i + ch.len_utf8()..];
                return Some(&text[..i]);
            }
            if ch.is_whitespace()
                && let Some((marker, tail)) = text[i..].trim_start().split_once(char::is_whitespace)
                && (feature_word(marker.trim_end_matches('.'))
                    || marker.eq_ignore_ascii_case("and")
                    || marker.eq_ignore_ascii_case("x")
                    || matches!(marker, "/" | "×"))
            {
                raw = tail;
                return Some(&text[..i]);
            }
        }
        raw = "";
        Some(text)
    })
    .filter(|part| !part.trim().is_empty())
}

fn topic_artist(uploader: &str) -> Option<&str> {
    let (base, tail) = separators(uploader).last()?;
    (fold(tail) == "topic").then_some(base.trim())
}

fn vevo_artist(name: &str) -> Option<&str> {
    let base = name.strip_suffix("vevo")?.trim_end();
    (!base.is_empty()).then_some(base)
}

fn credited_titles(title: &str) -> impl Iterator<Item = TitledCredit<'_>> {
    title_forms(title, false)
        .enumerate()
        .flat_map(|(depth, form)| {
            separators(form.stem)
                .take(8)
                .flat_map(|(left, right)| {
                    std::iter::once((right, left)).chain(reverse_credit(left, right))
                })
                .chain(
                    enclosed_suffix(form.stem)
                        .and_then(|(left, right)| reverse_credit(left, right)),
                )
                .chain(quoted_title(form.stem))
                .chain(bylines(form.stem).take(4))
                .map(move |(recording, artist)| TitledCredit {
                    recording,
                    artist,
                    removed_year: form.removed_year,
                    decorated: depth != 0,
                })
        })
}

fn reverse_credit<'a>(left: &'a str, right: &'a str) -> Option<(&'a str, &'a str)> {
    (!ambiguous_credit_suffix(&fold(right))).then_some((left, right))
}

fn quoted_title(title: &str) -> Option<(&str, &str)> {
    let (open, close) = match title.chars().next_back()? {
        '"' => ('"', '"'),
        '”' => ('“', '”'),
        '»' => ('«', '»'),
        '」' => ('「', '」'),
        _ => return None,
    };
    let line = title.strip_suffix(close)?;
    let (artist, recording) = line.split_once(open)?;
    (!artist.trim().is_empty() && !recording.trim().is_empty()).then_some((recording, artist))
}

fn bylines(title: &str) -> impl Iterator<Item = (&str, &str)> {
    title
        .match_indices(char::is_whitespace)
        .filter_map(|(i, _)| {
            let (recording, tail) = title.split_at(i);
            let (marker, artist) = tail.trim_start().split_once(char::is_whitespace)?;
            if !marker.eq_ignore_ascii_case("by") || artist.trim().is_empty() {
                return None;
            }
            reverse_credit(recording, artist)
        })
}

fn recording_year(title: &str) -> Option<u16> {
    title_forms(title, false)
        .filter_map(|form| form.removed_year)
        .last()
}

fn title_keys(title: &str, features: bool) -> Vec<TitleKey> {
    title_forms(title, features)
        .filter_map(|form| {
            let text = fold(form.stem);
            (!text.is_empty()).then_some(TitleKey {
                text,
                mark: form.tail.map_or(Label::Other, |tail| tail.label),
                removed_year: form.removed_year,
                removed_feature: form.removed_feature.map(str::to_owned),
            })
        })
        .collect()
}

fn title_forms(title: &str, features: bool) -> impl Iterator<Item = TitleForm<'_>> {
    let title = title.trim();
    std::iter::successors(
        Some(TitleForm {
            stem: title,
            tail: suffix(title),
            removed_year: None,
            removed_feature: None,
        }),
        move |form| {
            let tail = form.tail?;
            let (removed_year, removed_feature) = match tail.label {
                Label::Presentation => (form.removed_year, form.removed_feature),
                Label::Remaster(year) => (year.or(form.removed_year), form.removed_feature),
                Label::Feature if features && form.removed_feature.is_none() => {
                    (form.removed_year, tail.feature)
                }
                _ => return None,
            };
            Some(TitleForm {
                stem: tail.base,
                tail: suffix(tail.base),
                removed_year,
                removed_feature,
            })
        },
    )
    .take(6)
}

fn suffix(title: &str) -> Option<Suffix<'_>> {
    let enclosed = enclosed_suffix(title);
    let structural = enclosed
        .or_else(|| separators(title).last())
        .map(|(base, tail)| {
            let (label, feature) = suffix_label(tail);
            (base, label, feature)
        });
    let (base, label, feature) = match structural {
        Some(tail) if tail.1 != Label::Other || enclosed.is_some() => tail,
        _ => inline_suffix(title).or(structural)?,
    };
    let mut base = base.trim_end();
    if enclosed.is_some()
        && matches!(label, Label::Presentation | Label::Remaster(_))
        && let Some(without_joiner) = base.strip_suffix(['-', '–', '—', '|'])
        && without_joiner.ends_with(char::is_whitespace)
    {
        base = without_joiner.trim_end();
    }
    (!base.is_empty()).then_some(Suffix {
        base,
        label,
        feature,
        enclosed: enclosed.is_some(),
    })
}

fn feature_word(word: &str) -> bool {
    ["feat", "ft", "featuring"]
        .iter()
        .any(|marker| word.eq_ignore_ascii_case(marker))
}

fn feature_name(tail: &str) -> Option<&str> {
    let tail = tail.trim();
    let boundary = tail.find(|ch: char| ch == '.' || ch.is_whitespace())?;
    let (marker, name) = tail.split_at(boundary);
    let name = name.trim_start_matches(|ch: char| ch == '.' || ch.is_whitespace());
    (feature_word(marker) && !name.is_empty()).then_some(name)
}

fn suffix_label(tail: &str) -> (Label, Option<&str>) {
    if let Some(feature) = feature_name(tail) {
        (Label::Feature, Some(feature))
    } else {
        (label(&fold(tail)), None)
    }
}

fn inline_suffix(title: &str) -> Option<(&str, Label, Option<&str>)> {
    let presentation = title
        .match_indices(char::is_whitespace)
        .rev()
        .take(7)
        .filter_map(|(i, _)| {
            let (base, tail) = title.split_at(i);
            let text = fold(tail);
            (text.contains(' ') && decoration(&text) == Some(Label::Presentation)).then_some((
                base,
                Label::Presentation,
                None,
            ))
        })
        .last();
    presentation.or_else(|| {
        title.match_indices(char::is_whitespace).find_map(|(i, _)| {
            let (base, tail) = title.split_at(i);
            let feature = feature_name(tail)?;
            separators(feature)
                .next()
                .is_none()
                .then_some((base, Label::Feature, Some(feature)))
        })
    })
}

fn enclosed_suffix(text: &str) -> Option<(&str, &str)> {
    let close = text.chars().next_back()?;
    let open = match close {
        ')' => '(',
        ']' => '[',
        '}' => '{',
        '）' => '（',
        '］' => '［',
        '】' => '【',
        _ => return None,
    };
    let tail_end = text.len() - close.len_utf8();
    let mut depth = 1;
    for (i, ch) in text[..tail_end].char_indices().rev() {
        if ch == close {
            depth += 1;
        } else if ch == open {
            depth -= 1;
            if depth == 0 {
                return Some((&text[..i], &text[i + ch.len_utf8()..tail_end]));
            }
        }
    }
    None
}

fn separators(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.char_indices()
        .scan(0usize, |depth, (index, ch)| {
            let outside = *depth == 0;
            match ch {
                '(' | '[' | '{' | '（' | '［' | '【' => *depth += 1,
                ')' | ']' | '}' | '）' | '］' | '】' => *depth = depth.saturating_sub(1),
                _ => {}
            }
            Some((index, ch, outside))
        })
        .filter_map(|(index, ch, outside)| {
            if !outside
                || !matches!(
                    ch,
                    '-' | '－' | '−' | '–' | '—' | '|' | '｜' | ':' | '：' | '/' | '／'
                )
            {
                return None;
            }
            let left = &text[..index];
            let right = &text[index + ch.len_utf8()..];
            let delimiter = match ch {
                '-' | '－' | '−' => {
                    left.ends_with(char::is_whitespace) || right.starts_with(char::is_whitespace)
                }
                '/' | '／' => {
                    left.ends_with(char::is_whitespace) && right.starts_with(char::is_whitespace)
                }
                ':' | '：' => right.starts_with(char::is_whitespace),
                _ => true,
            };
            (delimiter && !left.trim().is_empty() && !right.trim().is_empty())
                .then_some((left, right))
        })
}

fn label(text: &str) -> Label {
    if let Some(label) = decoration(text) {
        return label;
    }
    if text.split(' ').any(version_word) || version_phrase(text) {
        Label::Version
    } else {
        Label::Other
    }
}

fn version_word(word: &str) -> bool {
    matches!(
        word,
        "live"
            | "acoustic"
            | "unplugged"
            | "cover"
            | "remix"
            | "karaoke"
            | "instrumental"
            | "demo"
            | "rehearsal"
            | "mashup"
            | "slowed"
            | "nightcore"
            | "bootleg"
            | "rerecorded"
    )
}

fn version_phrase(text: &str) -> bool {
    matches!(
        text,
        "radio edit"
            | "extended mix"
            | "sped up"
            | "re recorded"
            | "clean version"
            | "explicit version"
    )
}

fn ambiguous_credit_suffix(text: &str) -> bool {
    let (first, rest) = text.split_once(' ').unwrap_or((text, ""));
    decoration(text).is_some()
        || feature_name(text).is_some()
        || version_phrase(text)
        || text.rsplit(' ').next().is_some_and(version_word)
        || (version_word(first)
            && ["at ", "from ", "in ", "by ", "version"]
                .iter()
                .any(|&prefix| rest.starts_with(prefix)))
}

fn decoration(text: &str) -> Option<Label> {
    const QUALITIES: &[&str] = &[
        "full hd", "4k uhd", "hd", "hq", "uhd", "4k", "8k", "720p", "1080p", "1440p", "2160p",
        "4320p",
    ];
    if QUALITIES.contains(&text) {
        return Some(Label::Presentation);
    }
    presentation_or_remaster(text).or_else(|| {
        QUALITIES.iter().find_map(|&quality| {
            let base = text.strip_suffix(quality)?.strip_suffix(' ')?;
            presentation_or_remaster(base)
        })
    })
}

fn presentation(text: &str) -> bool {
    matches!(
        text,
        "official music video"
            | "official video"
            | "official audio"
            | "music video"
            | "lyrics"
            | "lyric video"
            | "lyrics video"
            | "official lyric video"
            | "official lyrics video"
            | "audio only"
            | "audio"
            | "visualizer"
            | "visualiser"
            | "official visualizer"
            | "official visualiser"
    )
}

fn presentation_or_remaster(text: &str) -> Option<Label> {
    if presentation(text) {
        Some(Label::Presentation)
    } else if matches!(text, "remaster" | "remastered" | "digitally remastered") {
        Some(Label::Remaster(None))
    } else {
        remaster_year(text).map(|year| Label::Remaster(Some(year)))
    }
}

fn remaster_year(text: &str) -> Option<u16> {
    let (first, rest) = text.split_once(' ')?;
    let word = if matches!(rest, "remaster" | "remastered") {
        first
    } else if matches!(first, "remaster" | "remastered") {
        rest.strip_prefix("in ").unwrap_or(rest)
    } else {
        return None;
    };
    let year = word.parse::<u16>().ok()?;
    (word.len() == 4 && (1900..2100).contains(&year)).then_some(year)
}

fn fold(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut space = false;
    let mut latin = false;
    for ch in text.chars().map(halfwidth).flat_map(char::to_lowercase) {
        if matches!(ch, '\'' | '’' | '‘' | 'ʼ' | '\u{feff}') {
            continue;
        }
        if matches!(ch, '\u{0300}'..='\u{036f}') && latin {
            continue;
        }
        if ch == '&' {
            if !result.is_empty() {
                result.push(' ');
            }
            result.push_str("and");
            space = true;
            latin = false;
            continue;
        }
        if ch.is_whitespace()
            || ch.is_ascii_punctuation()
            || (!ch.is_alphanumeric()
                && !matches!(ch, '\u{200c}' | '\u{200d}')
                && matches!(ch, '¡' | '¿' | '«' | '»' | '−' | '\u{2000}'..='\u{206f}' | '\u{3000}'..='\u{303f}'))
        {
            space = !result.is_empty();
            latin = false;
            continue;
        }
        if space {
            result.push(' ');
            space = false;
        }
        let ch = latin_base(ch);
        latin = ch.is_ascii_alphabetic();
        result.push(ch);
    }
    result
}

fn halfwidth(ch: char) -> char {
    if ('\u{ff01}'..='\u{ff5e}').contains(&ch) {
        char::from((ch as u32 - 0xfee0) as u8)
    } else {
        ch
    }
}

fn latin_base(ch: char) -> char {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' => 'd',
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' => 'h',
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ǐ' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' | 'ŏ' | 'ő' | 'ǒ' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ț' => 't',
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => ch,
    }
}

#[cfg(test)]
#[path = "review_sol_tests.rs"]
mod tests;
