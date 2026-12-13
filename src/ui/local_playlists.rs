use std::time::{Duration, Instant};

use egui::{
    Align, Align2, Color32, CornerRadius, Frame, Layout, Margin, Rect, Response, Sense, Stroke,
    pos2, vec2,
};

use crate::alternate::Candidate;
use crate::app::App;
use crate::backend::WebSession;
use crate::local_playlists::{
    LIKED_SONGS_ID, LibraryTrackList, LocalPlaylist, LocalPlaylistTrack, MAX_SPOTIFY_EXPORT_BYTES,
    youtube_music_url,
};
use crate::model::{Action, Dialog, Loadable, next_view_revision};
use crate::playlist_links::{self, PlaylistPaste};
use crate::theme::{self, Icon, Palette};

use super::{collection, widgets};

#[derive(Clone, Default)]
struct Draft {
    name: String,
    tracks: String,
    track_count: usize,
    library_import: bool,
    youtube_only: bool,
    library_validation: Option<Result<PlaylistPaste, String>>,
    link_request: Option<u64>,
    replace: Option<u64>,
    append: Option<u64>,
    submitted: bool,
}

#[derive(Clone, Default)]
struct ExportDraft {
    json: String,
    opened: bool,
    clipboard_deadline: Option<Instant>,
    clipboard_empty: bool,
    paste_too_large: bool,
    submitted: bool,
}

impl ExportDraft {
    fn can_submit(&self) -> bool {
        self.clipboard_deadline.is_none()
            && !self.paste_too_large
            && self.json.len() <= MAX_SPOTIFY_EXPORT_BYTES
            && !self.json.trim().is_empty()
    }
}

#[derive(Clone)]
enum Screen {
    #[cfg(feature = "demo")]
    Saved,
    Paste(Draft),
    Matches(u64),
    Spotify,
    Export(ExportDraft),
}

impl Default for Screen {
    fn default() -> Self {
        Self::Paste(Draft::default())
    }
}

#[derive(Clone, Default)]
struct Panel {
    screen: Screen,
    revision: Option<u64>,
    review: Option<(u64, usize)>,
    failed_review_revision: Option<(u64, u64, String, String)>,
    direct_review: bool,
    recording_link: String,
    recording_request: Option<u64>,
    confirm_suggestions: bool,
    filter: Option<Filter>,
    from_detail: bool,
    #[cfg(feature = "demo")]
    remove: Option<u64>,
    #[cfg(feature = "demo")]
    refresh: Option<u64>,
    #[cfg(feature = "demo")]
    edit: bool,
    #[cfg(feature = "demo")]
    rename: Option<String>,
    #[cfg(feature = "demo")]
    legacy_selected: Option<u64>,
}

#[derive(Clone, Default)]
struct DetailState {
    rename: Option<String>,
    remove: bool,
    refresh: bool,
}

#[derive(Clone)]
struct DetailPrefetch {
    first: usize,
    last: usize,
    viewport: egui::ViewportId,
    last_pass: u64,
    settled_since: Instant,
    dispatched: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Filter {
    NeedsCheck,
    NotFound,
    NotSearched,
    Found,
    #[default]
    All,
}

impl Filter {
    const ALL: [Filter; 5] = [
        Filter::NeedsCheck,
        Filter::NotFound,
        Filter::NotSearched,
        Filter::Found,
        Filter::All,
    ];

    fn label(self, recordings: bool) -> &'static str {
        match self {
            Filter::NeedsCheck => "Needs review",
            Filter::NotFound => "Not found",
            Filter::NotSearched => "Not searched",
            Filter::Found if recordings => "Matched",
            Filter::Found => "Found",
            Filter::All => "All",
        }
    }

    fn includes(self, status: Status) -> bool {
        match self {
            Filter::NeedsCheck => status == Status::NeedsCheck,
            Filter::NotFound => status == Status::NotFound,
            Filter::NotSearched => matches!(status, Status::NotSearched | Status::SearchFailed),
            Filter::Found => status == Status::Found,
            Filter::All => true,
        }
    }

    fn count(self, statuses: &[Status]) -> usize {
        statuses
            .iter()
            .filter(|status| self.includes(**status))
            .count()
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Status {
    Found,
    NeedsCheck,
    NotFound,
    NotSearched,
    SearchFailed,
}

impl Status {
    fn of(track: &LocalPlaylistTrack, candidates: Option<&[Candidate]>, failed: bool) -> Self {
        if track.selected.is_some() {
            Self::Found
        } else if failed {
            Self::SearchFailed
        } else if candidates.is_some_and(|choices| !choices.is_empty()) {
            Self::NeedsCheck
        } else if candidates.is_some() {
            Self::NotFound
        } else {
            Self::NotSearched
        }
    }
}
fn modal_id() -> egui::Id {
    egui::Id::unique("local-playlists")
}

#[cfg(feature = "demo")]
pub fn open(ctx: &egui::Context) {
    open_screen(ctx, Screen::Saved);
}

pub fn open_spotify(ctx: &egui::Context) {
    open_screen(ctx, Screen::Spotify);
}

pub fn open_paste(ctx: &egui::Context) {
    open_screen(ctx, Screen::Paste(Draft::default()));
}

pub(super) fn open_library_paste(ctx: &egui::Context) {
    open_screen(
        ctx,
        Screen::Paste(Draft {
            library_import: true,
            ..Draft::default()
        }),
    );
}

pub(super) fn open_youtube_import(ctx: &egui::Context) {
    open_screen(
        ctx,
        Screen::Paste(Draft {
            library_import: true,
            youtube_only: true,
            ..Draft::default()
        }),
    );
}

pub fn open_spotify_export(ctx: &egui::Context) {
    open_screen(ctx, Screen::Export(ExportDraft::default()));
}

pub(crate) fn close_spotify_export(ctx: &egui::Context) {
    let id = modal_id();
    ctx.data_mut(|data| {
        if data
            .get_temp::<Panel>(id)
            .is_some_and(|panel| matches!(panel.screen, Screen::Export(_)))
        {
            data.remove::<bool>(id.with("open"));
        }
    });
}

#[cfg(feature = "demo")]
pub fn open_edit(ctx: &egui::Context) {
    open_screen(ctx, Screen::Saved);
    let id = modal_id();
    ctx.data_mut(|data| {
        let mut panel = data.remove_temp::<Panel>(id).unwrap_or_default();
        panel.edit = true;
        data.insert_temp(id, panel);
    });
}

#[cfg(feature = "demo")]
pub fn open_review(ctx: &egui::Context, playlist: u64, index: usize) {
    open_screen(ctx, Screen::Saved);
    let id = modal_id();
    ctx.data_mut(|data| {
        let mut panel = data.remove_temp::<Panel>(id).unwrap_or_default();
        panel.legacy_selected = Some(playlist);
        panel.review = Some((playlist, index));
        data.insert_temp(id, panel);
    });
}

fn open_screen(ctx: &egui::Context, screen: Screen) {
    open_panel(ctx, screen, false);
}

fn open_panel(ctx: &egui::Context, screen: Screen, from_detail: bool) {
    let id = modal_id();
    ctx.data_mut(|data| {
        data.insert_temp(
            id,
            Panel {
                screen,
                from_detail,
                ..Panel::default()
            },
        );
        data.insert_temp(id.with("open"), true);
    });
    ctx.request_repaint();
}

fn detail_state_id(id: u64) -> egui::Id {
    egui::Id::unique(("imported-playlist-detail", id))
}

pub(crate) fn note_refresh_requested(ctx: &egui::Context, id: u64) {
    ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<DetailState>(detail_state_id(id))
            .refresh = true;
        #[cfg(feature = "demo")]
        if let Some(mut panel) = data.get_temp::<Panel>(modal_id())
            && matches!(panel.screen, Screen::Saved)
            && panel.legacy_selected == Some(id)
        {
            panel.refresh = Some(id);
            data.insert_temp(modal_id(), panel);
        }
    });
}

pub fn detail(app: &mut App, ui: &mut egui::Ui, id: u64) {
    let palette = app.palette;
    let Some(playlist_index) = app.settings.local_playlists.iter().position(|p| p.id == id) else {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Music,
            "Playlist unavailable",
            "This playlist is no longer saved on this device.",
        );
        return;
    };
    let playlist = &app.settings.local_playlists[playlist_index];
    let name = playlist.name.clone();
    let image = playlist.cover_url();
    let count = playlist.tracks.len();
    let mut byline = vec![(
        format!("{count} {}", if count == 1 { "song" } else { "songs" }),
        None,
    )];
    if count > 0
        && let Some(total) = playlist.tracks.iter().try_fold(0_u64, |sum, track| {
            track
                .duration_ms
                .filter(|&ms| ms > 0)
                .map(|ms| sum + u64::from(ms))
        })
    {
        byline.push((crate::util::format_total_ms(total), None));
    }
    let cover = collection::hero(
        app,
        ui,
        collection::Hero {
            image: image.as_deref(),
            enlarged: None,
            liked: false,
            kind: "Imported playlist",
            title: &name,
            description: None,
            byline,
            round: false,
        },
    );
    if cover_pencil(ui, &palette, cover, id).clicked() {
        app.actions.push(Action::ChooseLocalPlaylistCover(id));
    }

    let state_id = detail_state_id(id);
    let mut state = ui
        .data_mut(|data| data.remove_temp::<DetailState>(state_id))
        .unwrap_or_default();
    let alternate = app.local_mode() || app.alternate_local();
    let context = format!("local:playlist:{id}");
    let playing_here = app.playing_context_uri_str() == Some(context.as_str());
    let playing = playing_here && app.believed_playing();
    let playlist = &app.settings.local_playlists[playlist_index];
    let matching = app.local_playlist_matching.contains(&id);
    let candidates = app.local_playlist_candidates.get(&id);
    let metadata_failed = app.local_playlist_metadata_failed.get(&id);
    let review_count = playlist
        .tracks
        .iter()
        .enumerate()
        .filter(|(index, track)| {
            track.selected.is_none()
                && candidates
                    .and_then(|rows| rows.get(*index))
                    .and_then(Option::as_ref)
                    .is_some_and(|row| !row.is_empty())
        })
        .count();
    let importing = app.spotify_playlist_importing();
    let refreshing = playlist
        .spotify_source
        .as_ref()
        .is_some_and(|source| importing == Some(source.playlist_id.as_str()));
    let refresh_enabled = playlist.spotify_source.as_ref().map(|source| {
        (matches!(&app.spotify_web, WebSession::SignedIn { id, .. } if *id == source.account_id)
            || source.playlist_id != LIKED_SONGS_ID
                && app.is_connected()
                && app.user_id() == Some(source.account_id.as_str()))
            && importing.is_none()
            && !app.offline
    });
    let editable = !matching && !refreshing;
    let playable = !refreshing
        && playlist
            .tracks
            .iter()
            .any(|track| playable_on(track, alternate));
    let pending = app.play_pending(&context);
    let local_track = (playing_here && app.local.is_active())
        .then_some(app.local.track.as_ref())
        .flatten();
    let local_index = local_track.and_then(|track| {
        if track.uri.starts_with("oxidify:local:") {
            playlist.pasted_track_index(track)
        } else {
            detail_track_index(playlist, &track.uri)
        }
    });
    let current_index = if playing_here {
        app.current_track_uri_str().and_then(|uri| {
            if local_track.is_some_and(|track| track.uri == uri) {
                local_index
            } else {
                detail_track_index(playlist, uri)
            }
        })
    } else {
        None
    };
    let current_art =
        local_index.and_then(|index| app.now_playing()?.art_url.map(|url| (index, url)));
    let progress = app.local_playlist_progress;
    let refresh_error = if state.refresh && !refreshing {
        let error = app.local_playlist_error.as_deref();
        state.refresh = error.is_some();
        error
    } else {
        None
    };
    let art = app.backend.art().clone();
    let actions = &mut app.actions;

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        if pending {
            theme::circle_spinner(ui, 56.0, palette.accent, palette.on_accent, "Starting…");
        } else {
            let (icon, label, tooltip) = if playing {
                (Icon::PauseFilled, "Pause", "Pause")
            } else if alternate {
                (Icon::PlayFilled, "Play", "Play with alternate local audio")
            } else {
                (Icon::PlayFilled, "Play", "Play")
            };
            let play = ui
                .add_enabled_ui(playable, |ui| {
                    theme::accent_button(ui, &palette, icon, 56.0, tooltip)
                })
                .inner;
            play.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, playable, label));
            let disabled_tooltip = if refreshing {
                "Wait for the playlist to finish refreshing."
            } else if count == 0 {
                "Add songs to play this playlist."
            } else {
                "These songs need alternate local audio to play."
            };
            if play.on_disabled_hover_text(disabled_tooltip).clicked() {
                actions.push(Action::PlayLocalPlaylist { id, track: None });
            }
        }
        let more = theme::icon_button(
            ui,
            Icon::Ellipsis,
            26.0,
            palette.secondary,
            palette.text,
            "More",
        );
        more.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "More"));
        egui::Popup::menu(&more)
            .frame(widgets::menu_frame(&palette))
            .show(|ui| {
                ui.set_width(224.0);
                detail_menu(
                    ui,
                    &palette,
                    playlist,
                    &mut state,
                    actions,
                    editable,
                    refresh_enabled,
                );
            });
        let review_label = if review_count > 0 {
            format!("Recordings · {review_count} to review")
        } else {
            "Recordings".to_owned()
        };
        if count > 0 && theme::pill_button(ui, &palette, &review_label, false).clicked() {
            open_panel(ui.ctx(), Screen::Matches(id), true);
        }
    });
    ui.add_space(14.0);

    if matching {
        match_progress(ui, &palette, progress);
        ui.add_space(8.0);
    } else if refreshing {
        ui.horizontal(|ui| {
            theme::spinner(ui, 16.0, palette.accent);
            secondary(ui, &palette, "Refreshing playlist…");
        });
    } else if let Some(error) = refresh_error {
        wrapped(ui, error, theme::regular(14.0), palette.danger);
    }
    detail_edits(ui, &palette, id, &mut state, actions, editable);
    if count == 0 {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Music,
            "No songs yet",
            "Add tracks to this playlist.",
        );
        if ui
            .add_enabled_ui(editable, |ui| {
                theme::pill_button(ui, &palette, "Add tracks", false)
            })
            .inner
            .clicked()
        {
            paste_into(ui.ctx(), playlist, false);
        }
    } else {
        detail_header(ui, &palette);
        let prefetch_range = detail_prefetch_range(ui, count);
        widgets::virtual_rows(ui, count, theme::COMPACT_ROW_HEIGHT, |ui, index| {
            detail_row(
                ui,
                &palette,
                DetailRow {
                    playlist,
                    index,
                    playback: if Some(index) == current_index {
                        RowPlayback::Current { playing }
                    } else if !refreshing && playable_on(&playlist.tracks[index], alternate) {
                        RowPlayback::Ready
                    } else {
                        RowPlayback::Unavailable
                    },
                    editable,
                    art: &art,
                    artwork: current_art
                        .as_ref()
                        .filter(|(row, _)| *row == index)
                        .map(|(_, url)| url.as_str()),
                    needs_review: playlist.tracks[index].selected.is_none()
                        && candidates
                            .and_then(|rows| rows.get(index))
                            .and_then(Option::as_ref)
                            .is_some_and(|row| !row.is_empty()),
                    metadata_error: metadata_failed
                        .and_then(|rows| rows.get(&index))
                        .map(|failure| failure.message()),
                },
                actions,
            );
        });
        if let Some((first, last)) = prefetch_range {
            prefetch_detail_art(ui, &art, playlist, current_art.as_ref(), first, last);
        } else {
            ui.data_mut(|data| {
                data.remove::<DetailPrefetch>(detail_state_id(id).with("art-prefetch"));
            });
        }
    }
    ui.data_mut(|data| data.insert_temp(state_id, state));
}

fn detail_prefetch_range(ui: &egui::Ui, count: usize) -> Option<(usize, usize)> {
    let clip = ui.clip_rect();
    let start_y = ui.cursor().top();
    let height = theme::COMPACT_ROW_HEIGHT;
    let row_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), height));
    if clip.bottom() <= start_y
        || clip.top() >= start_y + count as f32 * height
        || clip.right() <= row_rect.left()
        || clip.left() >= row_rect.right()
        || detail_cells(row_rect).1.width() < COVER_SIZE + 2.0 * COVER_GAP + MIN_TITLE_WIDTH
    {
        return None;
    }
    let first = (((clip.top() - start_y) / height).floor().max(0.0) as usize).min(count);
    let last = (((clip.bottom() - start_y) / height).ceil().max(0.0) as usize).min(count);
    (first < last).then_some((first, last))
}

fn prefetch_detail_art(
    ui: &egui::Ui,
    art: &crate::images::ArtLoader,
    playlist: &LocalPlaylist,
    current_art: Option<&(usize, String)>,
    first: usize,
    last: usize,
) {
    let state_id = detail_state_id(playlist.id).with("art-prefetch");
    let now = Instant::now();
    let viewport = ui.ctx().viewport_id();
    let pass = ui.ctx().cumulative_pass_nr();
    let mut state = ui.data_mut(|data| data.get_temp::<DetailPrefetch>(state_id));
    if state.as_ref().is_none_or(|state| {
        state.first != first
            || state.last != last
            || state.viewport != viewport
            || (pass != state.last_pass && pass.checked_sub(state.last_pass) != Some(1))
    }) {
        state = Some(DetailPrefetch {
            first,
            last,
            viewport,
            last_pass: pass,
            settled_since: now,
            dispatched: false,
        });
    }
    let mut state = state.expect("prefetch state initialized");
    state.last_pass = pass;
    let remaining = Duration::from_millis(120).saturating_sub(state.settled_since.elapsed());
    if !state.dispatched && !remaining.is_zero() {
        ui.ctx().request_repaint_after(remaining);
    } else if !state.dispatched {
        let url_at = |index: usize| {
            playlist.tracks[index]
                .spotify_art
                .as_deref()
                .filter(|url| crate::local_playlists::spotify_cover_url(url))
                .map(str::to_owned)
                .or_else(|| {
                    current_art
                        .filter(|(row, _)| *row == index)
                        .map(|(_, url)| url.clone())
                })
                .or_else(|| {
                    playlist.tracks[index]
                        .artwork_ids()
                        .next()
                        .and_then(crate::images::youtube_thumbnail_url)
                })
        };
        let mut seen: Vec<String> = (first..last).filter_map(url_at).collect();
        for offset in 0..2 {
            for index in [last.checked_add(offset), first.checked_sub(offset + 1)]
                .into_iter()
                .flatten()
                .filter(|index| *index < playlist.tracks.len())
            {
                if current_art.is_some_and(|(row, _)| *row == index) {
                    continue;
                }
                if let Some(url) = url_at(index)
                    && !seen.contains(&url)
                {
                    art.prefetch(ui.ctx(), &url);
                    seen.push(url);
                }
            }
        }
        state.dispatched = true;
    }
    ui.data_mut(|data| data.insert_temp(state_id, state));
}

fn cover_pencil(ui: &egui::Ui, palette: &Palette, cover: Rect, id: u64) -> Response {
    let label = "Choose playlist cover";
    let corner = cover.shrink(8.0).right_bottom();
    let rect = Rect::from_min_max(corner - vec2(36.0, 36.0), corner);
    let response = ui.interact(
        rect,
        ui.scope_id().with(("choose-playlist-cover", id)),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if ui.is_rect_visible(rect) {
        let focused = response.has_focus();
        let fill = if response.is_pointer_button_down_on() {
            palette.surface_active
        } else if response.hovered() || focused {
            palette.surface_hover
        } else {
            palette.panel
        };
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(
                1.0,
                if focused {
                    palette.accent
                } else {
                    palette.outline
                },
            ),
            egui::StrokeKind::Inside,
        );
        theme::paint_icon(ui, Icon::Pencil, rect, 17.0, palette.text);
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

fn playable_on(track: &LocalPlaylistTrack, alternate: bool) -> bool {
    if alternate {
        track.can_play_alternate()
    } else {
        track
            .spotify_id
            .as_deref()
            .is_some_and(crate::local_playlists::valid_spotify_id)
    }
}

fn detail_track_index(playlist: &LocalPlaylist, uri: &str) -> Option<usize> {
    if let Some(id) = uri.strip_prefix("spotify:track:") {
        return playlist
            .tracks
            .iter()
            .position(|track| track.spotify_id.as_deref() == Some(id));
    }
    let (index, video) = playlist.local_row(uri)?;
    video
        .is_none_or(|id| {
            playlist
                .tracks
                .get(index)
                .and_then(LocalPlaylistTrack::recording)
                .is_some_and(|candidate| candidate.id == id)
        })
        .then_some(index)
}

fn paste_into(ctx: &egui::Context, playlist: &LocalPlaylist, replace: bool) {
    let draft = if replace {
        Draft {
            name: playlist.name.clone(),
            replace: Some(playlist.id),
            ..Draft::default()
        }
    } else {
        Draft {
            append: Some(playlist.id),
            ..Draft::default()
        }
    };
    open_panel(ctx, Screen::Paste(draft), true);
}

fn detail_menu(
    ui: &mut egui::Ui,
    palette: &Palette,
    playlist: &LocalPlaylist,
    state: &mut DetailState,
    actions: &mut Vec<Action>,
    editable: bool,
    refresh_enabled: Option<bool>,
) {
    if widgets::menu_item_enabled(
        ui,
        palette,
        Some(Icon::Refresh),
        "Refresh artwork",
        editable && !playlist.tracks.is_empty(),
    ) {
        actions.push(Action::RefreshLocalPlaylistArtwork(playlist.id));
    }
    if playlist.custom_cover.is_some()
        && widgets::menu_item(ui, palette, Some(Icon::Refresh), "Remove custom cover")
    {
        actions.push(Action::ResetLocalPlaylistCover(playlist.id));
    }
    if widgets::menu_item_enabled(ui, palette, Some(Icon::Pencil), "Rename playlist", editable) {
        state.rename = Some(playlist.name.clone());
        state.remove = false;
        state.refresh = false;
    }
    if widgets::menu_item_enabled(ui, palette, Some(Icon::Plus), "Add tracks", editable) {
        paste_into(ui.ctx(), playlist, false);
    }
    if let Some(source) = &playlist.spotify_source {
        if let Some(enabled) = refresh_enabled
            && widgets::menu_item_enabled(
                ui,
                palette,
                Some(Icon::Refresh),
                "Refresh from Spotify",
                editable && enabled,
            )
        {
            actions.push(Action::ImportSpotifyPlaylist {
                id: source.playlist_id.clone(),
                refresh: Some(playlist.id),
            });
        }
        if widgets::menu_item(
            ui,
            palette,
            Some(Icon::ExternalLink),
            "Open playlist on Spotify",
        ) {
            actions.push(Action::OpenUrl(spotify_playlist_url(&source.playlist_id)));
        }
    } else if widgets::menu_item_enabled(
        ui,
        palette,
        Some(Icon::SquarePen),
        "Replace tracks",
        editable,
    ) {
        paste_into(ui.ctx(), playlist, true);
    }
    widgets::menu_separator(ui, palette);
    if widgets::menu_item_enabled(ui, palette, Some(Icon::Trash), "Remove playlist", editable) {
        state.remove = true;
        state.rename = None;
        state.refresh = false;
    }
}

fn detail_edits(
    ui: &mut egui::Ui,
    palette: &Palette,
    id: u64,
    state: &mut DetailState,
    actions: &mut Vec<Action>,
    editable: bool,
) {
    if let Some(name) = &mut state.rename {
        let dismissed = ui
            .horizontal_wrapped(|ui| {
                let label = theme::text(ui, "Playlist name", theme::medium(13.0), palette.text);
                let field = ui
                    .add(
                        egui::TextEdit::singleline(name)
                            .id(ui.scope_id().with(("imported-rename", id)))
                            .desired_width(ui.available_width().min(250.0))
                            .char_limit(100),
                    )
                    .labelled_by(label.id);
                let save = ui
                    .add_enabled_ui(editable && !name.trim().is_empty(), |ui| {
                        theme::pill_button(ui, palette, "Save", true)
                    })
                    .inner
                    .clicked();
                if save
                    || (editable
                        && !name.trim().is_empty()
                        && field.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter)))
                {
                    actions.push(Action::RenameLocalPlaylist {
                        playlist: id,
                        name: name.trim().to_owned(),
                    });
                    true
                } else {
                    theme::pill_button(ui, palette, "Cancel", false).clicked()
                }
            })
            .inner;
        if dismissed {
            state.rename = None;
        }
        ui.add_space(8.0);
    }
    if state.remove {
        ui.horizontal_wrapped(|ui| {
            secondary(ui, palette, "Remove this playlist from this device?");
            if ui
                .add_enabled_ui(editable, |ui| {
                    theme::pill_button(ui, palette, "Remove", true)
                })
                .inner
                .clicked()
            {
                actions.push(Action::RemoveLocalPlaylist(id));
                state.remove = false;
            }
            if theme::pill_button(ui, palette, "Cancel", false).clicked() {
                state.remove = false;
            }
        });
        ui.add_space(8.0);
    }
}

const NUMBER_WIDTH: f32 = 44.0;
const MENU_WIDTH: f32 = 36.0;
const DURATION_WIDTH: f32 = 56.0;
const TABLE_INSET: f32 = 8.0;
const COVER_SIZE: f32 = 36.0;
const COVER_GAP: f32 = 10.0;
const MIN_TITLE_WIDTH: f32 = 80.0;

fn detail_cells(rect: Rect) -> (Rect, Rect, Rect, Rect) {
    let left = rect.left() + TABLE_INSET;
    let right = (rect.right() - TABLE_INSET).max(left);
    let duration = if rect.width() >= 230.0 {
        DURATION_WIDTH
    } else {
        0.0
    };
    let title_end = (right - MENU_WIDTH - duration).max(left);
    let title_start = (left + NUMBER_WIDTH).min(title_end);
    let cell = |min, max| Rect::from_min_max(pos2(min, rect.top()), pos2(max, rect.bottom()));
    (
        cell(left, title_start),
        cell(title_start, title_end),
        cell(title_end, (right - MENU_WIDTH).max(title_end)),
        cell((right - MENU_WIDTH).max(left), right),
    )
}

fn detail_header(ui: &mut egui::Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    let (number, title, duration, _) = detail_cells(rect);
    let painter = ui.painter();
    painter.text(
        number.center(),
        Align2::CENTER_CENTER,
        "#",
        theme::regular(12.0),
        palette.secondary,
    );
    painter.text(
        pos2(title.left(), title.center().y),
        Align2::LEFT_CENTER,
        "TITLE",
        theme::regular(12.0),
        palette.secondary,
    );
    if duration.width() > 0.0 {
        let icon = Rect::from_center_size(
            pos2(duration.right() - 13.5, duration.center().y),
            vec2(15.0, 15.0),
        );
        theme::paint_icon(ui, Icon::Clock, icon, 15.0, palette.secondary);
    }
    painter.hline(
        rect.x_range(),
        rect.bottom(),
        Stroke::new(1.0, palette.outline),
    );
}

enum RowPlayback {
    Unavailable,
    Ready,
    Current { playing: bool },
}

struct DetailRow<'a> {
    playlist: &'a LocalPlaylist,
    index: usize,
    playback: RowPlayback,
    editable: bool,
    art: &'a crate::images::ArtLoader,
    artwork: Option<&'a str>,
    needs_review: bool,
    metadata_error: Option<&'static str>,
}

fn detail_row(ui: &mut egui::Ui, palette: &Palette, row: DetailRow<'_>, actions: &mut Vec<Action>) {
    let (_, rect) = ui.allocate_space(vec2(ui.available_width(), theme::COMPACT_ROW_HEIGHT));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let id = row.playlist.id;
    let index = row.index;
    let response = ui.interact(
        rect,
        ui.scope_id().with(("imported-track", id, index)),
        Sense::click(),
    );
    let current = matches!(row.playback, RowPlayback::Current { .. });
    let playing = matches!(row.playback, RowPlayback::Current { playing: true });
    let playable = !matches!(row.playback, RowPlayback::Unavailable);
    let track = &row.playlist.tracks[index];
    let title = if !track.title.trim().is_empty() {
        track.title.as_str()
    } else if track.spotify_id.is_some() {
        "Spotify track"
    } else {
        "Untitled track"
    };
    let artist = track
        .artist
        .as_deref()
        .filter(|artist| !artist.trim().is_empty());
    if let Some(error) = row.metadata_error {
        response.clone().on_hover_text(error);
    }
    let subtitle = artist.or(row.metadata_error.map(|_| "Spotify details unavailable"));
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            playable,
            artist.map_or_else(|| title.to_owned(), |artist| format!("{title} by {artist}")),
        )
    });
    let (number, mut names, duration, more) = detail_cells(rect);
    let cover = (names.width() >= COVER_SIZE + 2.0 * COVER_GAP + MIN_TITLE_WIDTH).then(|| {
        let cover = Rect::from_min_size(
            pos2(names.left(), names.center().y - COVER_SIZE / 2.0),
            vec2(COVER_SIZE, COVER_SIZE),
        );
        names.min.x += COVER_SIZE + COVER_GAP;
        cover
    });
    let hovered = ui.rect_contains_pointer(rect);
    let show_recording = track.selected.is_some() && (hovered || response.has_focus());
    let review_button =
        ((row.needs_review || show_recording) && names.width() >= 230.0).then(|| {
            let review = Rect::from_min_max(pos2(names.right() - 136.0, names.top()), names.max);
            names.max.x = review.left();
            review
        });
    if hovered || response.has_focus() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            palette
                .surface_hover
                .gamma_multiply(if palette.dark { 0.7 } else { 1.0 }),
        );
    }
    if playable && hovered {
        let icon = if playing {
            Icon::PauseFilled
        } else {
            Icon::PlayFilled
        };
        theme::paint_icon(ui, icon, number, 14.0, palette.text);
    } else if playing {
        theme::paint_icon(ui, Icon::AudioLines, number, 16.0, palette.accent);
    } else {
        ui.painter().text(
            number.center(),
            Align2::CENTER_CENTER,
            index + 1,
            theme::regular(14.0),
            if current {
                palette.accent
            } else {
                palette.secondary
            },
        );
    }
    if let Some(cover) = cover.filter(|&cover| ui.is_rect_visible(cover)) {
        let mut saved_art = track
            .artwork_ids()
            .filter_map(crate::images::youtube_thumbnail_url);
        let selected_art = saved_art.next();
        let played_art = saved_art.next();
        let spotify_art = track
            .spotify_art
            .as_deref()
            .filter(|url| crate::local_playlists::spotify_cover_url(url));
        widgets::paint_cover_from_after_failure(
            ui,
            row.art,
            palette,
            &[
                spotify_art,
                row.artwork,
                selected_art.as_deref(),
                played_art.as_deref(),
            ],
            cover,
            4.0,
            Icon::Music,
        );
    }
    let names = Rect::from_min_max(
        names.min,
        pos2(
            (names.right() - COVER_GAP).max(names.left()),
            names.bottom(),
        ),
    );
    let y = names.center().y;
    let title_color = if current {
        palette.accent
    } else if playable {
        palette.text
    } else {
        palette.secondary
    };
    paint_detail_text(
        ui,
        names,
        y - if subtitle.is_some() { 8.0 } else { 0.0 },
        title,
        theme::medium(14.5),
        title_color,
    );
    if let Some(subtitle) = subtitle {
        paint_detail_text(
            ui,
            names,
            y + 9.0,
            subtitle,
            theme::regular(12.5),
            palette.secondary,
        );
    }
    if duration.width() > 0.0 {
        let time = track
            .duration_ms
            .filter(|&ms| ms > 0)
            .or_else(|| {
                track
                    .selected
                    .as_ref()
                    .and_then(|choice| choice.duration_ms)
                    .filter(|&ms| ms > 0)
            })
            .map_or_else(|| "—".to_owned(), crate::util::format_duration_ms);
        ui.painter().text(
            pos2(duration.right() - 6.0, y),
            Align2::RIGHT_CENTER,
            time,
            theme::regular(13.0),
            palette.secondary,
        );
    }
    if playable {
        if ui.rect_contains_pointer(number) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let play_row = Action::PlayLocalPlaylist {
            id,
            track: Some(index),
        };
        if response.double_clicked() {
            actions.push(play_row);
        } else if response.clicked()
            && response
                .interact_pointer_pos()
                .is_none_or(|pos| number.contains(pos))
        {
            actions.push(if current {
                Action::TogglePlay
            } else {
                play_row
            });
        }
    }

    if let Some(review) = review_button {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("review-recording", id, index))
                .max_rect(review)
                .layout(Layout::right_to_left(Align::Center)),
        );
        let label = if row.needs_review {
            "Choose recording"
        } else {
            "View recording"
        };
        if theme::soft_button(&mut child, palette, None, label, false).clicked() {
            open_recording(ui.ctx(), id, index);
        }
    }

    let menu_id = ui.scope_id().with(("imported-track-menu", id, index));
    let items = |ui: &mut egui::Ui, actions: &mut Vec<Action>| {
        detail_track_menu(ui, palette, &row, actions);
    };
    if hovered || response.has_focus() || egui::Popup::is_id_open(ui.ctx(), menu_id) {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(menu_id)
                .max_rect(more)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        let button = theme::icon_button(
            &mut child,
            Icon::Ellipsis,
            18.0,
            palette.secondary,
            palette.text,
            "More",
        );
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("More for {title}"))
        });
        egui::Popup::menu(&button)
            .id(menu_id)
            .frame(widgets::menu_frame(palette))
            .show(|ui| items(ui, actions));
    }
    egui::Popup::context_menu(&response)
        .frame(widgets::menu_frame(palette))
        .show(|ui| items(ui, actions));
}

fn paint_detail_text(
    ui: &egui::Ui,
    rect: Rect,
    y: f32,
    text: &str,
    font: egui::FontId,
    color: Color32,
) {
    if rect.width() <= 0.0 {
        return;
    }
    let mut job = crate::bidi::layout_job_singleline(text, font, color);
    let x = if job.halign == Align::RIGHT {
        rect.right()
    } else {
        rect.left()
    };
    job.wrap.max_width = rect.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    let painter = ui.painter_at(rect);
    let galley = painter.layout_job(job);
    painter.galley(pos2(x, y - galley.size().y / 2.0), galley, color);
}

pub(crate) fn open_recording(ctx: &egui::Context, playlist: u64, index: usize) {
    open_panel(ctx, Screen::Matches(playlist), true);
    let id = modal_id();
    ctx.data_mut(|data| {
        let mut panel = data.remove_temp::<Panel>(id).unwrap_or_default();
        panel.direct_review = true;
        panel.review = Some((playlist, index));
        data.insert_temp(id, panel);
    });
}

pub(crate) fn open_failed_recording(
    ctx: &egui::Context,
    playlist: u64,
    index: usize,
    tracks_revision: u64,
    queue_revision: u64,
    uri: String,
    error: String,
) {
    open_recording(ctx, playlist, index);
    ctx.data_mut(|data| {
        let id = modal_id();
        let mut panel = data.remove_temp::<Panel>(id).unwrap_or_default();
        panel.failed_review_revision = Some((tracks_revision, queue_revision, uri, error));
        data.insert_temp(id, panel);
    });
}

fn detail_track_menu(
    ui: &mut egui::Ui,
    palette: &Palette,
    row: &DetailRow<'_>,
    actions: &mut Vec<Action>,
) {
    ui.set_width(200.0);
    let playlist = row.playlist.id;
    let track = row.index;
    let selected = row.playlist.tracks[track].selected.is_some();
    if (selected || row.needs_review)
        && widgets::menu_item(
            ui,
            palette,
            None,
            if selected {
                "View recording"
            } else {
                "Choose recording"
            },
        )
    {
        open_recording(ui.ctx(), playlist, track);
    }
    for (up, label, icon, available) in [
        (true, "Move up", Icon::ChevronUp, track > 0),
        (
            false,
            "Move down",
            Icon::ChevronDown,
            track + 1 < row.playlist.tracks.len(),
        ),
    ] {
        if widgets::menu_item_enabled(ui, palette, Some(icon), label, row.editable && available) {
            actions.push(Action::MoveLocalPlaylistTrack {
                playlist,
                track,
                up,
            });
        }
    }
    if widgets::menu_item_enabled(
        ui,
        palette,
        Some(Icon::Trash),
        "Remove from playlist",
        row.editable,
    ) {
        actions.push(Action::RemoveLocalPlaylistTrack { playlist, track });
    }
}

pub(super) fn show(app: &mut App, ctx: &egui::Context) {
    let id = modal_id();
    if !ctx
        .data(|data| data.get_temp::<bool>(id.with("open")))
        .unwrap_or_default()
    {
        return;
    }
    let mut panel = ctx
        .data_mut(|data| data.remove_temp::<Panel>(id))
        .unwrap_or_default();
    let changed = panel
        .revision
        .is_some_and(|revision| revision != app.local_playlist_revision);
    let link_request = match &panel.screen {
        Screen::Paste(draft) => draft.link_request,
        _ => None,
    };
    let links_importing = link_request.is_some_and(|request| app.playlist_links_importing(request));
    let link_result = link_request.and_then(|request| {
        app.last_playlist_link_import
            .as_ref()
            .filter(|(completed, _)| *completed == request)
            .map(|(_, result)| result.clone())
    });
    let imported = if link_request.is_some() {
        link_result.as_ref().is_some_and(Result::is_ok)
    } else {
        changed
            && match &panel.screen {
                Screen::Paste(draft) => draft.submitted && draft.append.is_none(),
                Screen::Export(draft) => draft.submitted,
                Screen::Spotify => true,
                _ => false,
            }
    };
    let appended = panel.from_detail
        && matches!(&panel.screen, Screen::Paste(draft) if draft.submitted && draft.append.is_some())
        && app.local_playlist_error.is_none();
    if imported || appended {
        ctx.data_mut(|data| data.remove::<bool>(id.with("open")));
        return;
    }
    let failed_review_changed = panel.failed_review_revision.as_ref().is_some_and(
        |(tracks_revision, queue_revision, uri, error)| {
            *tracks_revision != app.local_playlist_tracks_revision
                || *queue_revision != app.local.queue_revision
                || !app.alternate_local()
                || !app.local.alternate_terminal_failure
                || app.local.playback != crate::player::Playback::Paused
                || app.local.loading
                || app.any_play_pending()
                || app.local.error.as_deref() != Some(error.as_str())
                || !app
                    .local
                    .track
                    .as_ref()
                    .is_some_and(|track| track.uri == *uri)
                || panel.review != app.failed_alternate_row()
        },
    );
    if changed || failed_review_changed {
        if let Some(request) = panel.recording_request.take() {
            app.actions
                .push(Action::CancelLocalPlaylistRecording(request));
        }
        panel.recording_link.clear();
        panel.review = None;
        panel.failed_review_revision = None;
        panel.confirm_suggestions = false;
        panel.filter = None;
    }
    panel.revision = Some(app.local_playlist_revision);

    let has_recording = panel
        .review
        .and_then(|(id, index)| {
            app.settings
                .local_playlists
                .iter()
                .find(|list| list.id == id)?
                .tracks
                .get(index)?
                .selected
                .as_ref()
        })
        .is_some();
    let palette = app.palette;
    let bounds = ctx.content_rect();
    let width = (bounds.width() - 70.0).clamp(0.0, 568.0);
    let height = (bounds.height() - 72.0).clamp(0.0, 620.0);
    let area = egui::Modal::default_area(id).default_size(vec2(width + 44.0, height + 44.0));
    let frame = Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 8))
        .inner_margin(Margin::same(22))
        .shadow(egui::epaint::Shadow {
            offset: [0, 10],
            blur: 40,
            spread: 0,
            color: palette.shadow,
        });
    let confirming_refresh = matches!(app.dialog, Some(Dialog::ConfirmRefreshLocalPlaylist { .. }));
    let modal = egui::Modal::new(id)
        .area(area)
        .frame(frame)
        .backdrop_color(Color32::from_black_alpha(if palette.dark {
            150
        } else {
            80
        }))
        .show(ctx, |ui| {
            if confirming_refresh {
                ui.disable();
            }
            ui.set_width(width);
            ui.set_max_height(height);
            ui.spacing_mut().item_spacing.y = 8.0;
            let (title, scroll_id) = match &panel.screen {
                #[cfg(feature = "demo")]
                Screen::Saved => ("Local playlists", "saved"),
                Screen::Paste(draft) if draft.replace.is_some() => ("Replace tracks", "replace"),
                Screen::Paste(draft) if draft.append.is_some() => ("Add tracks", "append"),
                Screen::Paste(draft) if draft.youtube_only => ("Import from YouTube", "youtube"),
                Screen::Paste(draft) if draft.library_import => {
                    ("Paste tracks or playlist links", "paste")
                }
                Screen::Paste(_) => ("Paste tracks", "paste"),
                Screen::Matches(_) if has_recording => ("Saved recording", "recording"),
                Screen::Matches(_) if panel.review.is_some() => ("Choose a recording", "recording"),
                Screen::Matches(_) => ("Playlist recordings", "matches"),
                Screen::Spotify => ("Import from Spotify", "spotify"),
                Screen::Export(_) => ("Import Spotify data export", "export"),
            };
            theme::text(ui, title, theme::bold(23.0), palette.text);
            if links_importing {
                secondary(ui, &palette, "Reading playlists…");
            } else if let Some(Err(message)) = &link_result {
                wrapped(ui, message, theme::regular(14.0), palette.danger);
            } else if link_request.is_none()
                && matches!(&panel.screen, Screen::Paste(draft) if draft.submitted)
                && let Some(message) = &app.local_playlist_error
            {
                wrapped(ui, message, theme::regular(14.0), palette.danger);
            }

            let scroll = egui::ScrollArea::vertical()
                .id_salt((
                    "local-playlist-body",
                    scroll_id,
                    match panel.screen {
                        Screen::Matches(id) => Some(id),
                        _ => app.local_playlist_selected,
                    },
                ))
                .auto_shrink([false, true])
                .min_scrolled_height(0.0)
                .max_height((ui.available_height() - 50.0).max(0.0));
            match &mut panel.screen {
                Screen::Spotify => spotify_picker(app, ui, scroll),
                Screen::Paste(draft) => {
                    let appending_to = draft
                        .append
                        .and_then(|id| {
                            app.settings
                                .local_playlists
                                .iter()
                                .find(|playlist| playlist.id == id)
                        })
                        .map(|playlist| playlist.name.clone());
                    scroll.show(ui, |ui| {
                        ui.add_enabled_ui(!links_importing, |ui| {
                            import_form(ui, &palette, draft, appending_to.as_deref());
                        });
                    });
                }
                Screen::Export(draft) => {
                    scroll.show(ui, |ui| {
                        export_form(
                            ui,
                            &palette,
                            draft,
                            app.local_playlist_error.as_deref(),
                            &mut app.actions,
                        );
                    });
                }
                Screen::Matches(id) => {
                    let id = *id;
                    matches_dialog(app, ui, scroll, &mut panel, id);
                }
                #[cfg(feature = "demo")]
                Screen::Saved => saved_playlists(app, ui, scroll, &mut panel),
            }
            ui.separator();

            ui.horizontal_wrapped(|ui| {
                if let Screen::Paste(draft) = &mut panel.screen
                    && draft.library_import
                {
                    library_import_button(ui, &palette, draft, &mut app.actions, links_importing);
                } else if let Screen::Paste(draft) = &mut panel.screen {
                    let enabled = draft.track_count > 0;
                    let label = if draft.replace.is_some() {
                        "Save changes"
                    } else if draft.append.is_some() {
                        "Add tracks"
                    } else {
                        "Save playlist"
                    };
                    if ui
                        .add_enabled_ui(enabled, |ui| theme::pill_button(ui, &palette, label, true))
                        .inner
                        .clicked()
                    {
                        draft.submitted = true;
                        if let Some(playlist) = draft.append {
                            app.actions.push(Action::AppendLocalPlaylistTracks {
                                playlist,
                                text: draft.tracks.clone(),
                            });
                        } else {
                            app.actions.push(Action::ImportLocalPlaylist {
                                name: draft.name.trim().to_owned(),
                                text: draft.tracks.clone(),
                                replace: draft.replace,
                            });
                        }
                    }
                }
                if let Screen::Export(draft) = &mut panel.screen {
                    let label = "Import playlists";
                    let enabled = draft.can_submit();
                    let response = ui
                        .add_enabled_ui(enabled, |ui| theme::pill_button(ui, &palette, label, true))
                        .inner;
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, enabled, label)
                    });
                    if response.clicked() {
                        draft.submitted = true;
                        app.actions
                            .push(Action::ImportSpotifyExport(draft.json.clone()));
                    }
                }
                #[cfg(feature = "demo")]
                if !links_importing
                    && !panel.from_detail
                    && !matches!(panel.screen, Screen::Saved)
                    && theme::pill_button(ui, &palette, "Back", false).clicked()
                {
                    panel.screen = Screen::Saved;
                }
                if let Some(request) = link_request.filter(|_| links_importing) {
                    if theme::pill_button(ui, &palette, "Stop import", false).clicked() {
                        app.actions.push(Action::StopPlaylistLinkImport(request));
                    }
                    false
                } else {
                    theme::pill_button(
                        ui,
                        &palette,
                        if panel.direct_review { "Done" } else { "Close" },
                        false,
                    )
                    .clicked()
                }
            })
            .inner
        });

    let close = !confirming_refresh && !links_importing && (modal.inner || modal.should_close());
    if close && let Some(request) = panel.recording_request.take() {
        app.actions
            .push(Action::CancelLocalPlaylistRecording(request));
    }
    ctx.data_mut(|data| {
        if close {
            data.remove::<bool>(id.with("open"));
        } else {
            data.insert_temp(id, panel);
        }
    });
}

#[cfg(feature = "demo")]
fn import_actions(
    ui: &mut egui::Ui,
    palette: &Palette,
    panel: &mut Panel,
    actions: &mut Vec<Action>,
    signed_in: bool,
) {
    ui.horizontal_wrapped(|ui| {
        if signed_in && theme::pill_button(ui, palette, "Import from Spotify", true).clicked() {
            actions.push(Action::OpenSpotifyPlaylistPicker);
        }
        if theme::pill_button(ui, palette, "Paste tracks", !signed_in).clicked() {
            panel.screen = Screen::Paste(Draft::default());
        }
        if theme::pill_button(ui, palette, "Import Spotify data export", false).clicked() {
            panel.screen = Screen::Export(ExportDraft::default());
        }
    });
}

fn spotify_picker(app: &mut App, ui: &mut egui::Ui, scroll: egui::ScrollArea) {
    let palette = app.palette;
    if app.offline {
        secondary(
            ui,
            &palette,
            "Your Spotify library needs an internet connection. You can still import a Spotify data export or paste a track list.",
        );
        return;
    }
    if let Some(message) = &app.local_playlist_error {
        wrapped(ui, message, theme::regular(14.0), palette.danger);
    }
    let through_web = app.spotify_web_picker;
    let (playlists, loading, load_error, account_id) = if through_web {
        let WebSession::SignedIn { id, .. } = &app.spotify_web else {
            secondary(
                ui,
                &palette,
                "Sign in to Spotify to import from your library.",
            );
            return;
        };
        (
            app.spotify_web_playlists.as_slice(),
            app.spotify_web_loading,
            app.spotify_web_error.as_deref(),
            id.to_owned(),
        )
    } else {
        let Some(account_id) = app.user_id().filter(|_| app.is_connected()) else {
            secondary(
                ui,
                &palette,
                "Sign in to Spotify to import from your library.",
            );
            return;
        };
        let library = &app.library.playlists;
        let error = app
            .library
            .playlist_fetch
            .error
            .as_deref()
            .or(match library {
                Loadable::Failed(message) => Some(message.as_str()),
                _ => None,
            });
        (
            library.get().map_or(&[][..], Vec::as_slice),
            app.library.playlist_fetch.loading || library.is_loading(),
            error,
            account_id.to_owned(),
        )
    };
    if let Some(error) = load_error {
        wrapped(ui, error, theme::regular(14.0), palette.danger);
        if theme::pill_button(ui, &palette, "Try again", false).clicked() {
            app.actions.push(if through_web {
                Action::OpenSpotifyWebPlaylistPicker
            } else {
                Action::OpenSpotifyPlaylistPicker
            });
        }
    }
    if playlists.is_empty() {
        if loading {
            ui.horizontal(|ui| {
                theme::spinner(ui, 16.0, palette.accent);
                secondary(ui, &palette, "Loading Spotify playlists…");
            });
        } else if load_error.is_none() {
            secondary(
                ui,
                &palette,
                "Your Spotify library has no playlists to show.",
            );
        }
        return;
    }
    secondary(ui, &palette, "Choose a playlist to save on this device.");
    let scroll = scroll.max_height((ui.available_height() - 50.0).max(0.0));
    let importing = app.spotify_playlist_importing();
    const ROW_HEIGHT: f32 = 44.0;
    let mut action = None;
    scroll.show_rows(ui, ROW_HEIGHT, playlists.len(), |ui, rows| {
        for playlist in &playlists[rows] {
            ui.push_id(&playlist.id, |ui| {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), ROW_HEIGHT),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.set_min_height(ROW_HEIGHT);
                        let saved = app.settings.local_playlists.iter().find(|saved| {
                            saved.spotify_source.as_ref().is_some_and(|source| {
                                source.playlist_id == playlist.id && source.account_id == account_id
                            })
                        });
                        if importing == Some(playlist.id.as_str()) {
                            theme::spinner(ui, 16.0, palette.accent);
                            secondary(
                                ui,
                                &palette,
                                if saved.is_some() {
                                    "Refreshing…"
                                } else {
                                    "Importing…"
                                },
                            );
                        } else {
                            let label = if saved.is_some() { "Refresh" } else { "Import" };
                            let enabled = importing.is_none()
                                && !playlist.id.is_empty()
                                && (through_web || playlist.id != LIKED_SONGS_ID)
                                && saved.is_none_or(|saved| {
                                    !app.local_playlist_matching.contains(&saved.id)
                                });
                            let response = ui
                                .add_enabled_ui(enabled, |ui| {
                                    theme::pill_button(ui, &palette, label, false)
                                })
                                .inner;
                            response.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::Role::Button,
                                    enabled,
                                    format!("{label} {}", playlist.name),
                                )
                            });
                            if response.clicked() {
                                action = Some(Action::ImportSpotifyPlaylist {
                                    id: playlist.id.clone(),
                                    refresh: saved.map(|saved| saved.id),
                                });
                            }
                            if !through_web
                                && !playlist.owned_by(&account_id)
                                && !playlist.collaborative
                            {
                                response.on_hover_text(
                                    "Spotify may limit imports to playlists you own or can edit.",
                                );
                            }
                        }
                        if !playlist.id.is_empty()
                            && theme::icon_button(
                                ui,
                                Icon::ExternalLink,
                                15.0,
                                palette.secondary,
                                palette.text,
                                "Open playlist on Spotify",
                            )
                            .clicked()
                        {
                            action = Some(Action::OpenUrl(if playlist.id == LIKED_SONGS_ID {
                                "https://open.spotify.com/collection/tracks".to_owned()
                            } else {
                                format!("https://open.spotify.com/playlist/{}", playlist.id)
                            }));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let name = if playlist.name.is_empty() {
                                "Untitled playlist"
                            } else {
                                &playlist.name
                            };
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(name)
                                        .font(theme::semibold(14.0))
                                        .color(palette.text),
                                )
                                .truncate(),
                            )
                            .on_hover_text(name);
                        });
                    },
                );
            });
        }
    });
    if let Some(action) = action {
        app.actions.push(action);
    }
}

fn import_form(
    ui: &mut egui::Ui,
    palette: &Palette,
    draft: &mut Draft,
    appending_to: Option<&str>,
) {
    let intro = match appending_to {
        Some(name) => format!("Paste the songs to add to the end of {name}."),
        None if draft.replace.is_some() => {
            "Paste the complete track list to replace this playlist.".to_owned()
        }
        None if draft.youtube_only => "Paste public or unlisted YouTube or YouTube Music playlist links, one per line.".to_owned(),
        None if draft.library_import => "Paste a track list, or paste playlist links one per line to import each as a separate playlist.".to_owned(),
        None => "Leave the name blank to save copied Spotify links as Spotify playlist.".to_owned(),
    };
    secondary(ui, palette, intro);
    ui.add_space(6.0);
    let importing_links = draft.youtube_only
        || matches!(&draft.library_validation, Some(Ok(PlaylistPaste::Links(_))));
    let name_changed = (appending_to.is_none() && !importing_links).then(|| {
        let name_label = theme::text(ui, "Playlist name", theme::semibold(14.0), palette.text);
        ui.add(
            egui::TextEdit::singleline(&mut draft.name)
                .desired_width(ui.available_width())
                .font(theme::regular(14.0))
                .margin(Margin::symmetric(10, 8))
                .background_color(palette.surface)
                .hint_text("Spotify playlist")
                .char_limit(100),
        )
        .labelled_by(name_label.id)
        .changed()
    }) == Some(true);
    let tracks_label = theme::text(
        ui,
        if draft.youtube_only {
            "Playlist links"
        } else if draft.library_import {
            "Tracks or playlist links"
        } else {
            "Tracks"
        },
        theme::semibold(14.0),
        palette.text,
    );
    if !draft.library_import {
        secondary(
            ui,
            palette,
            "Paste all the copied song links at once to save them as one playlist.",
        );
    }
    let tracks = egui::ScrollArea::vertical()
        .id_salt("clipboard-track-list")
        .max_height(136.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut draft.tracks)
                    .desired_width(ui.available_width())
                    .desired_rows(5)
                    .font(theme::regular(14.0))
                    .margin(Margin::symmetric(10, 8))
                    .background_color(palette.surface)
                    .hint_text(if draft.youtube_only {
                        "https://music.youtube.com/playlist?list=…"
                    } else if draft.library_import {
                        "Spotify links, YouTube playlist links, or Artist - Title"
                    } else {
                        "Spotify track links or Artist - Title, one per line"
                    }),
            )
            .labelled_by(tracks_label.id)
        })
        .inner;
    if tracks.changed() {
        if draft.library_import {
            draft.library_validation =
                Some(playlist_links::validate(&draft.tracks, draft.youtube_only));
        } else {
            draft.track_count = crate::local_playlists::clipboard_track_count(&draft.tracks);
        }
    }
    if name_changed || tracks.changed() {
        draft.submitted = false;
        draft.link_request = None;
    }
    if draft.library_import {
        match &draft.library_validation {
            Some(Ok(PlaylistPaste::Tracks(list))) => {
                library_import_status(ui, palette, list, &draft.name)
            }
            Some(Ok(PlaylistPaste::Links(links))) if !links.is_empty() => {
                secondary(
                    ui,
                    palette,
                    format!(
                        "{} playlist links · names come from the source",
                        links.len()
                    ),
                );
            }
            Some(Err(error)) => {
                wrapped(ui, error, theme::regular(14.0), palette.danger);
            }
            _ => {}
        }
    } else if draft.track_count > 0 {
        secondary(
            ui,
            palette,
            format!(
                "{} pasted lines · up to {} tracks",
                draft.track_count,
                crate::local_playlists::MAX_TRACKS
            ),
        );
    }
}

fn library_import_status(
    ui: &mut egui::Ui,
    palette: &Palette,
    list: &LibraryTrackList,
    name: &str,
) {
    if list.valid_count + list.invalid_count == 0 {
        return;
    }
    secondary(
        ui,
        palette,
        format!(
            "{} valid · {} invalid",
            list.valid_count, list.invalid_count
        ),
    );
    if let Some((line, error)) = &list.first_invalid {
        wrapped(
            ui,
            format!("Line {line}: {error}"),
            theme::regular(14.0),
            palette.danger,
        );
        if list.valid_count > 0 {
            secondary(ui, palette, "Only the valid tracks will be saved.");
        }
    }
    if list.needs_name && name.trim().is_empty() {
        wrapped(
            ui,
            "Enter a playlist name for tracks pasted as text.",
            theme::regular(14.0),
            palette.danger,
        );
    }
}

fn library_import_button(
    ui: &mut egui::Ui,
    palette: &Palette,
    draft: &mut Draft,
    actions: &mut Vec<Action>,
    importing: bool,
) {
    if draft.youtube_only || matches!(&draft.library_validation, Some(Ok(PlaylistPaste::Links(_))))
    {
        let label = "Import playlists";
        let enabled = !importing
            && matches!(&draft.library_validation, Some(Ok(PlaylistPaste::Links(links))) if !links.is_empty());
        let response = ui
            .add_enabled_ui(enabled, |ui| theme::pill_button(ui, palette, label, true))
            .inner;
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        if response.clicked() {
            let request = next_view_revision();
            draft.submitted = true;
            draft.link_request = Some(request);
            actions.push(Action::ImportPlaylistLinks {
                request,
                text: draft.tracks.clone(),
                youtube_only: draft.youtube_only,
            });
        }
        return;
    }
    let list = match &draft.library_validation {
        Some(Ok(PlaylistPaste::Tracks(list))) => Some(list),
        _ => None,
    };
    let name = draft.name.trim();
    let mixed = list.is_some_and(|list| list.valid_count > 0 && list.invalid_count > 0);
    let label = if mixed {
        "Save valid tracks"
    } else {
        "Save playlist"
    };
    let enabled =
        list.is_some_and(|list| list.valid_count > 0 && (!list.needs_name || !name.is_empty()));
    let response = ui
        .add_enabled_ui(enabled, |ui| theme::pill_button(ui, palette, label, true))
        .inner;
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if response.clicked()
        && let Some(list) = list
    {
        draft.submitted = true;
        actions.push(Action::ImportLibraryTrackList {
            name: name.to_owned(),
            text: if mixed {
                list.valid_text.clone()
            } else {
                draft.tracks.clone()
            },
        });
        ui.ctx().request_repaint();
    }
}

fn export_form(
    ui: &mut egui::Ui,
    palette: &Palette,
    draft: &mut ExportDraft,
    error: Option<&str>,
    actions: &mut Vec<Action>,
) {
    let editor_id = modal_id().with("spotify-export-json");
    if let Some(deadline) = draft.clipboard_deadline {
        let pasted = ui.input_mut(|input| {
            let index = input
                .events
                .iter()
                .position(|event| matches!(event, egui::Event::Paste(_)))?;
            match input.events.remove(index) {
                egui::Event::Paste(text) => Some(text),
                _ => None,
            }
        });
        if let Some(text) = pasted {
            draft.clipboard_deadline = None;
            draft.clipboard_empty = text.trim().is_empty();
            draft.paste_too_large = text.len() > MAX_SPOTIFY_EXPORT_BYTES;
            if !draft.clipboard_empty && !draft.paste_too_large {
                draft.json = text;
                draft.submitted = false;
                ui.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(editor_id));
                ui.memory_mut(|memory| memory.request_focus(editor_id));
            }
        } else if Instant::now() >= deadline {
            draft.clipboard_deadline = None;
            draft.clipboard_empty = true;
        } else {
            ui.ctx()
                .request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        }
    }
    if !draft.opened {
        draft.opened = true;
        ui.data_mut(|data| data.remove::<egui::text_edit::TextEditState>(editor_id));
        ui.memory_mut(|memory| memory.request_focus(editor_id));
    }
    secondary(
        ui,
        palette,
        "Pick a Playlist JSON file from your Spotify account data download, or open one in a text editor and copy its full contents (up to 4 MiB) here.",
    );
    ui.horizontal_wrapped(|ui| {
        let label = "Paste playlist data";
        let paste = theme::pill_button(ui, palette, label, false);
        paste.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if paste.clicked() && draft.clipboard_deadline.is_none() {
            draft.clipboard_deadline = Some(Instant::now() + Duration::from_millis(250));
            draft.clipboard_empty = false;
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            ui.ctx().request_repaint_after(Duration::from_millis(32));
        }
        if theme::pill_button(ui, palette, "Choose Playlist JSON file", false).clicked() {
            actions.push(Action::ChooseSpotifyExportFile);
        }
        if theme::pill_button(ui, palette, "Spotify data download", false).clicked() {
            actions.push(Action::OpenUrl(
                "https://www.spotify.com/account/privacy/".into(),
            ));
        }
    });
    let rejected_paste = ui.memory(|memory| memory.has_focus(editor_id))
        && ui.input_mut(|input| {
            let before = input.events.len();
            input.events.retain(|event| {
                !matches!(event, egui::Event::Paste(text) if text.len() > MAX_SPOTIFY_EXPORT_BYTES)
            });
            before != input.events.len()
        });
    let label = theme::text(ui, "Playlist JSON", theme::semibold(14.0), palette.text);
    let editor = egui::ScrollArea::vertical()
        .id_salt("spotify-export-editor")
        .max_height(160.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut draft.json)
                    .id(editor_id)
                    .desired_width(ui.available_width())
                    .desired_rows(6)
                    .font(theme::regular(14.0))
                    .margin(Margin::symmetric(10, 8))
                    .background_color(palette.surface)
                    .hint_text("Paste the full Playlist JSON here"),
            )
            .labelled_by(label.id)
        })
        .inner;
    if editor.changed() || rejected_paste {
        draft.submitted = false;
        draft.clipboard_empty = false;
        draft.paste_too_large = rejected_paste;
    }
    let error = if draft.paste_too_large {
        Some("Pasted text exceeds 4 MiB and was not inserted.")
    } else if draft.json.len() > MAX_SPOTIFY_EXPORT_BYTES {
        Some("Playlist JSON exceeds 4 MiB. Reduce its size before importing.")
    } else if draft.clipboard_empty {
        Some(
            "No text was available to paste. Copy the Playlist JSON or paste it into the field with your keyboard.",
        )
    } else if draft.submitted {
        error
    } else {
        None
    };
    if let Some(error) = error {
        wrapped(ui, error, theme::regular(14.0), palette.danger);
    }
}

fn spotify_playlist_url(id: &str) -> String {
    if id == LIKED_SONGS_ID {
        "https://open.spotify.com/collection/tracks".to_owned()
    } else {
        format!("https://open.spotify.com/playlist/{id}")
    }
}

#[cfg(feature = "demo")]
fn saved_playlists(app: &mut App, ui: &mut egui::Ui, scroll: egui::ScrollArea, panel: &mut Panel) {
    let signed_in = app.is_connected() && app.user.is_some();
    let palette = app.palette;
    let importing = app.spotify_playlist_importing();
    let playlists = &app.settings.local_playlists;
    let Some(playlist) = panel
        .legacy_selected
        .or(app.local_playlist_selected)
        .and_then(|id| playlists.iter().find(|playlist| playlist.id == id))
        .or_else(|| playlists.first())
    else {
        secondary(ui, &palette, "No playlists saved on this device.");
        import_actions(ui, &palette, panel, &mut app.actions, signed_in);
        return;
    };
    let id = playlist.id;
    let matching = app.local_playlist_matching.contains(&id);
    let progress = app.local_playlist_progress;
    let count = playlist.tracks.len();
    let matched = playlist
        .tracks
        .iter()
        .filter(|track| track.selected.is_some())
        .count();
    let source = playlist.spotify_source.as_ref();
    let can_refresh = source.is_some_and(|source| {
        !app.offline && (matches!(&app.spotify_web, WebSession::SignedIn { id, .. } if *id == source.account_id)
            || source.playlist_id != LIKED_SONGS_ID && signed_in && app.user_id() == Some(source.account_id.as_str()))
    });
    let refreshing = source.is_some_and(|source| importing == Some(source.playlist_id.as_str()));
    let import_pending = importing.is_some();
    let refresh_error = app.local_playlist_error.as_deref();
    let playable = playlist
        .tracks
        .iter()
        .any(LocalPlaylistTrack::can_play_alternate);
    let alternate = app.alternate_local();
    let actions = &mut app.actions;

    ui.horizontal_wrapped(|ui| {
        let picker_width = ui.available_width().min(300.0);
        if panel.edit {
            let mut name = panel.rename.take().unwrap_or_else(|| playlist.name.clone());
            let response = ui.add(
                egui::TextEdit::singleline(&mut name)
                    .id(egui::Id::unique("local-playlist-rename"))
                    .desired_width(picker_width)
                    .font(theme::medium(14.0))
                    .margin(Margin::symmetric(10, 8))
                    .background_color(palette.surface)
                    .char_limit(100),
            );
            let escaped =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Escape));
            if escaped {
                panel.rename = None;
            } else if response.lost_focus() {
                if name.trim() != playlist.name {
                    actions.push(Action::RenameLocalPlaylist {
                        playlist: id,
                        name: name.clone(),
                    });
                }
                panel.rename = None;
            } else {
                panel.rename = Some(name);
            }
        } else {
            egui::ComboBox::from_id_salt("saved-local-playlists")
                .selected_text(&playlist.name)
                .width(picker_width)
                .truncate()
                .show_ui(ui, |ui| {
                    ui.set_max_width(picker_width);
                    for option in playlists {
                        if ui
                            .add(egui::Button::selectable(option.id == id, &option.name).truncate())
                            .on_hover_text(&option.name)
                            .clicked()
                        {
                            panel.legacy_selected = Some(option.id);
                            panel.review = None;
                            panel.remove = None;
                            panel.refresh = None;
                        }
                    }
                });
        }
        ui.add_space(8.0);
        theme::text(
            ui,
            format!("{count} {}", if count == 1 { "song" } else { "songs" }),
            theme::regular(13.0),
            palette.secondary,
        );
    });

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        if panel.edit {
            if theme::pill_button(ui, &palette, "Done", true).clicked() {
                panel.edit = false;
                panel.rename = None;
            }
        } else {
            let response = ui
                .add_enabled_ui(playable && !import_pending && !refreshing, |ui| {
                    theme::pill_button(ui, &palette, "Play", true)
                })
                .inner;
            let response = if playable {
                response.on_hover_text(if alternate {
                    "Plays on this computer with alternate local audio"
                } else {
                    "Plays these songs on your Spotify device"
                })
            } else {
                response
                    .on_disabled_hover_text("Add songs or matches before playing this playlist.")
            };
            if response.clicked() {
                actions.push(Action::PlayLocalPlaylist { id, track: None });
            }
        }
        if !matching && !panel.edit {
            if matched < count {
                let another_matching = !app.local_playlist_matching.is_empty();
                let enabled = !app.offline && !another_matching && !refreshing;
                let response = ui
                    .add_enabled_ui(enabled, |ui| {
                        theme::pill_button(ui, &palette, "Find matches", true)
                    })
                    .inner;
                if app.offline {
                    response.on_disabled_hover_text("Connect to the internet to find matches.");
                } else if another_matching {
                    response.on_disabled_hover_text("Another playlist is being matched.");
                } else if refreshing {
                    response.on_disabled_hover_text("Wait for the Spotify refresh to finish.");
                } else if response.clicked() {
                    panel.review = None;
                    actions.push(Action::FindLocalPlaylistMatches(id));
                }
            }
            if theme::pill_button(ui, &palette, "Edit tracks", false).clicked() {
                panel.edit = true;
                panel.review = None;
                panel.rename = None;
            }
        }
        if refreshing {
            theme::spinner(ui, 16.0, palette.accent);
            secondary(ui, &palette, "Refreshing playlist…");
        }
        let more = theme::pill_button(ui, &palette, "More", false);
        egui::Popup::menu(&more)
            .frame(super::widgets::menu_frame(&palette))
            .align(egui::RectAlign::BOTTOM_END)
            .show(|ui| {
                ui.set_width(224.0);
                ui.add_space(4.0);
                if signed_in
                    && super::widgets::menu_item(
                        ui,
                        &palette,
                        Some(Icon::ListMusic),
                        "Import from Spotify",
                    )
                {
                    actions.push(Action::OpenSpotifyPlaylistPicker);
                }
                if super::widgets::menu_item(ui, &palette, Some(Icon::Copy), "Paste tracks") {
                    panel.screen = Screen::Paste(Draft::default());
                }
                if super::widgets::menu_item(
                    ui,
                    &palette,
                    Some(Icon::Disc),
                    "Import Spotify data export",
                ) {
                    panel.screen = Screen::Export(ExportDraft::default());
                }
                super::widgets::menu_separator(ui, &palette);
                if super::widgets::menu_item(ui, &palette, Some(Icon::Plus), "Add tracks") {
                    panel.screen = Screen::Paste(Draft {
                        append: Some(id),
                        ..Draft::default()
                    });
                }
                if source.is_none()
                    && super::widgets::menu_item(
                        ui,
                        &palette,
                        Some(Icon::SquarePen),
                        "Replace tracks",
                    )
                {
                    panel.screen = Screen::Paste(Draft {
                        name: playlist.name.clone(),
                        replace: Some(id),
                        ..Draft::default()
                    });
                }
                if let Some(source) = source
                    && super::widgets::menu_item_enabled(
                        ui,
                        &palette,
                        Some(Icon::Refresh),
                        "Refresh from Spotify",
                        can_refresh && !import_pending && !matching,
                    )
                {
                    actions.push(Action::ImportSpotifyPlaylist {
                        id: source.playlist_id.clone(),
                        refresh: Some(id),
                    });
                }
                super::widgets::menu_separator(ui, &palette);
                if let Some(source) = source
                    && super::widgets::menu_item(
                        ui,
                        &palette,
                        Some(Icon::ExternalLink),
                        "Open playlist on Spotify",
                    )
                {
                    actions.push(Action::OpenUrl(spotify_playlist_url(&source.playlist_id)));
                }
                if super::widgets::menu_item_enabled(
                    ui,
                    &palette,
                    Some(Icon::Trash),
                    "Remove playlist",
                    !refreshing,
                ) {
                    panel.remove = Some(id);
                }
            });
    });
    if matching {
        match_progress(ui, &palette, progress);
    }
    if panel.refresh == Some(id)
        && let Some(message) = refresh_error
    {
        wrapped(ui, message, theme::regular(14.0), palette.danger);
    }
    if panel.remove == Some(id) {
        secondary(ui, &palette, "Remove this playlist from this device?");
        ui.horizontal_wrapped(|ui| {
            if theme::pill_button(ui, &palette, "Remove", true).clicked() {
                actions.push(Action::RemoveLocalPlaylist(id));
                panel.remove = None;
            }
            if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                panel.remove = None;
            }
        });
    }

    managed_tracks(app, ui, scroll, panel, id);
}

fn match_progress(ui: &mut egui::Ui, palette: &Palette, progress: Option<(usize, usize, bool)>) {
    ui.horizontal_wrapped(|ui| {
        theme::spinner(ui, 16.0, palette.accent);
        match progress {
            Some((done, total, true)) => secondary(
                ui,
                palette,
                format!("Retrying YouTube searches… {done} of {total} complete"),
            ),
            Some((done, total, false)) => {
                secondary(ui, palette, format!("Finding matches… {done} of {total}"))
            }
            None => secondary(ui, palette, "Finding matches…"),
        }
    });
    if let Some((done, total, _)) = progress.filter(|&(_, total, _)| total != 0) {
        ui.add(
            egui::ProgressBar::new(done as f32 / total as f32)
                .desired_height(4.0)
                .fill(palette.accent),
        );
    }
}

fn matches_dialog(
    app: &mut App,
    ui: &mut egui::Ui,
    scroll: egui::ScrollArea,
    panel: &mut Panel,
    id: u64,
) {
    let palette = app.palette;
    let Some(playlist) = app
        .settings
        .local_playlists
        .iter()
        .find(|playlist| playlist.id == id)
    else {
        secondary(
            ui,
            &palette,
            "This playlist is no longer saved on this device.",
        );
        return;
    };
    if panel.review.is_none() {
        secondary(
            ui,
            &palette,
            "Oxidify looks for recordings on YouTube when it isn’t playing through Spotify.",
        );
    }
    if app.local_playlist_matching.contains(&id) && panel.review.is_none() {
        match_progress(ui, &palette, app.local_playlist_progress);
    } else if panel.review.is_none()
        && !app.offline
        && playlist.tracks.iter().any(|track| track.selected.is_none())
    {
        let disabled_reason = if !app.local_playlist_matching.is_empty() {
            Some("Another playlist is being matched.")
        } else if playlist.spotify_source.as_ref().is_some_and(|source| {
            app.spotify_playlist_importing() == Some(source.playlist_id.as_str())
        }) {
            Some("Wait for the playlist to finish refreshing.")
        } else {
            None
        };
        ui.horizontal_wrapped(|ui| {
            let button = ui
                .add_enabled_ui(disabled_reason.is_none(), |ui| {
                    theme::pill_button(ui, &palette, "Find matches", true)
                })
                .inner;
            if let Some(reason) = disabled_reason {
                button.on_disabled_hover_text(reason);
            } else if button.clicked() {
                panel.review = None;
                panel.confirm_suggestions = false;
                panel.filter = None;
                app.actions.push(Action::FindLocalPlaylistMatches(id));
            }
            if let Some(reason) = disabled_reason {
                secondary(ui, &palette, reason);
            }
        });
    }
    managed_tracks(app, ui, scroll, panel, id);
}

fn managed_tracks(
    app: &mut App,
    ui: &mut egui::Ui,
    scroll: egui::ScrollArea,
    panel: &mut Panel,
    id: u64,
) {
    let Some(playlist) = app
        .settings
        .local_playlists
        .iter()
        .find(|playlist| playlist.id == id)
    else {
        return;
    };
    let palette = app.palette;
    let count = playlist.tracks.len();
    let recordings = matches!(panel.screen, Screen::Matches(_));
    let matching = app.local_playlist_matching.contains(&id);
    let refreshing = recordings && app.local_playlist_refreshing(id);
    let did_search = app.local_playlist_candidates.get(&id);
    let failed = app
        .local_playlist_failed
        .get(&id)
        .map_or(&[][..], Vec::as_slice);
    let metadata_failed = app.local_playlist_metadata_failed.get(&id);
    let actions = &mut app.actions;
    let editing = {
        #[cfg(feature = "demo")]
        {
            panel.edit
        }
        #[cfg(not(feature = "demo"))]
        {
            false
        }
    };
    if panel
        .review
        .is_some_and(|key| key.0 != id || key.1 >= count)
    {
        panel.review = None;
    }
    let candidates_of = |index: usize| {
        did_search
            .and_then(|results| results.get(index))
            .and_then(Option::as_deref)
    };
    let metadata_error = |index: usize| {
        metadata_failed
            .and_then(|rows| rows.get(&index))
            .map(|failure| failure.message())
    };
    let statuses: Vec<Status> = playlist
        .tracks
        .iter()
        .enumerate()
        .map(|(index, track)| {
            Status::of(
                track,
                candidates_of(index),
                failed.binary_search(&index).is_ok() || metadata_error(index).is_some(),
            )
        })
        .collect();
    let needs_check: Vec<usize> = statuses
        .iter()
        .enumerate()
        .filter(|(_, status)| **status == Status::NeedsCheck)
        .map(|(index, _)| index)
        .collect();
    if let Some(key) = panel.review {
        panel.confirm_suggestions = false;
        let remaining = needs_check.len() - usize::from(statuses[key.1] == Status::NeedsCheck);
        let next = if panel.direct_review {
            None
        } else {
            needs_check
                .iter()
                .copied()
                .find(|index| *index > key.1)
                .or_else(|| needs_check.iter().copied().find(|index| *index < key.1))
        };
        review_card(
            ui,
            scroll,
            &palette,
            Review {
                playlist: key.0,
                track: &playlist.tracks[key.1],
                candidates: candidates_of(key.1).unwrap_or(&[]),
                remaining,
                next,
                check: app.direct_recording_check.as_ref(),
                can_check: !app.offline && !matching && !refreshing,
            },
            actions,
            panel,
        );
        return;
    }

    let not_searched = Filter::NotSearched.count(&statuses);
    if did_search.is_some() && !editing {
        let not_found = Filter::NotFound.count(&statuses);
        let matched = Filter::Found.count(&statuses);
        let mut summary = vec![if recordings {
            format!("{matched} matched")
        } else {
            format!("{matched} found")
        }];
        if !needs_check.is_empty() {
            summary.push(match (recordings, needs_check.len()) {
                (true, 1) => "1 song with suggestions to review".to_owned(),
                (true, n) => format!("{n} songs with suggestions to review"),
                (false, 1) => "1 needs review".to_owned(),
                (false, n) => format!("{n} need review"),
            });
        }
        if not_found > 0 {
            summary.push(format!("{not_found} not found"));
        }
        if not_searched > 0 {
            summary.push(format!("{not_searched} not searched"));
        }
        secondary(ui, &palette, summary.join(" · "));
    } else if !matching && !editing {
        let matched = Filter::Found.count(&statuses);
        secondary(ui, &palette, format!("{matched} of {count} matched"));
    }
    if recordings && !editing && !needs_check.is_empty() && !matching && !refreshing {
        if suggestion_confirmation(ui, &palette, &mut panel.confirm_suggestions) {
            actions.push(Action::UseLocalPlaylistSuggestions(id));
        }
    } else {
        panel.confirm_suggestions = false;
    }
    let filter = if editing {
        Filter::All
    } else {
        panel.filter.unwrap_or(if needs_check.is_empty() {
            Filter::All
        } else {
            Filter::NeedsCheck
        })
    };
    let show_filters =
        did_search.is_some() || recordings && (not_searched > 0 || panel.filter.is_some());
    if show_filters && !editing {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for option in Filter::ALL {
                let label = format!("{} {}", option.label(recordings), option.count(&statuses));
                if theme::soft_button(ui, &palette, None, &label, option == filter).clicked()
                    && panel.filter != Some(option)
                {
                    panel.filter = Some(option);
                }
            }
        });
    }
    let visible: Vec<usize> = (0..count)
        .filter(|index| filter.includes(statuses[*index]))
        .collect();
    if visible.is_empty() {
        let message = match filter {
            Filter::NeedsCheck => "No songs need review.",
            Filter::NotFound => "Every searched song has a match or suggestions to review.",
            Filter::NotSearched => "No unmatched songs are waiting to be searched.",
            Filter::Found => "Nothing has been matched yet. Choose Find matches to search YouTube.",
            Filter::All => "This playlist has no songs.",
        };
        secondary(ui, &palette, message);
        return;
    }
    let scroll = if recordings {
        scroll.max_height((ui.available_height() - 50.0).max(0.0))
    } else {
        scroll
    };
    scroll.show_rows(ui, ROW_HEIGHT, visible.len(), |ui, rows| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for index in visible[rows].iter().copied() {
            ui.push_id((id, index), |ui| {
                ui.separator();
                #[cfg(feature = "demo")]
                if editing {
                    track_row_edit(
                        ui,
                        &palette,
                        &playlist.tracks[index],
                        actions,
                        id,
                        index,
                        count,
                    );
                    return;
                }
                track_row(
                    ui,
                    &palette,
                    Row {
                        playlist: id,
                        index,
                        track: &playlist.tracks[index],
                        status: statuses[index],
                        candidates: candidates_of(index),
                        metadata_error: metadata_error(index),
                    },
                    panel,
                );
            });
        }
    });
}

fn suggestion_confirmation(ui: &mut egui::Ui, palette: &Palette, confirming: &mut bool) -> bool {
    let button = |ui: &mut egui::Ui, label: &str, primary| {
        let response = theme::pill_button(ui, palette, label, primary);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        response.clicked()
    };
    if !*confirming {
        *confirming = button(ui, "Use suggested recordings", false);
        return false;
    }

    secondary(
        ui,
        palette,
        "Only strong suggestions with an exact title match will be saved. Existing choices won’t \
         change. An exact title doesn’t verify the artist, so you may get the wrong song or artist.",
    );
    ui.horizontal_wrapped(|ui| {
        let save = button(ui, "Save suggested recordings", true);
        if button(ui, "Cancel", false) || save {
            *confirming = false;
        }
        save
    })
    .inner
}

const ROW_HEIGHT: f32 = 54.0;

struct Row<'a> {
    playlist: u64,
    index: usize,
    track: &'a LocalPlaylistTrack,
    status: Status,
    candidates: Option<&'a [Candidate]>,
    metadata_error: Option<&'static str>,
}

fn track_row(ui: &mut egui::Ui, palette: &Palette, row: Row, panel: &mut Panel) {
    let Row {
        playlist,
        index,
        track,
        status,
        candidates,
        metadata_error,
    } = row;
    let key = (playlist, index);
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, ROW_HEIGHT),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.set_min_height(ROW_HEIGHT);
            let (label, enabled) = match status {
                Status::Found => ("View recording", true),
                Status::NeedsCheck => ("Choose recording", true),
                Status::NotFound | Status::NotSearched | Status::SearchFailed => {
                    ("Add recording", true)
                }
            };
            if enabled && theme::pill_button(ui, palette, label, false).clicked() {
                panel.review = Some(key);
            }
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (mark, color) = match status {
                        Status::Found => ("Matched", palette.accent),
                        Status::NeedsCheck => ("Needs review", palette.warning),
                        Status::NotFound => ("Not found", palette.danger),
                        Status::NotSearched => ("Not searched", palette.secondary),
                        Status::SearchFailed => ("Not searched", palette.warning),
                    };
                    let (rect, _) = ui.allocate_exact_size(vec2(8.0, 8.0), egui::Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, color);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(mark)
                                .font(theme::medium(12.0))
                                .color(color),
                        )
                        .truncate(),
                    );
                    left_sized(
                        ui,
                        20.0,
                        egui::Label::new(
                            egui::RichText::new(track.label())
                                .font(theme::medium(14.0))
                                .color(palette.text),
                        )
                        .truncate(),
                    );
                });
                let note = match (track.selected.as_ref(), candidates, status) {
                    (Some(selected), _, _) => candidate_text(selected),
                    (None, _, Status::SearchFailed) => metadata_error
                        .unwrap_or("YouTube was busy. Choose Find matches to search again.")
                        .to_owned(),
                    (None, Some([best, ..]), _) => {
                        format!("Suggested: {} · Not selected", candidate_text(best))
                    }
                    (None, Some(_), _) => "No match found on YouTube".to_owned(),
                    (None, None, _) => "No search results yet.".to_owned(),
                };
                left_sized(
                    ui,
                    18.0,
                    egui::Label::new(
                        egui::RichText::new(note)
                            .font(theme::regular(13.0))
                            .color(palette.secondary),
                    )
                    .truncate(),
                );
            });
        },
    );
}

fn left_sized(ui: &mut egui::Ui, height: f32, widget: impl egui::Widget) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, height),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.add(widget);
        },
    );
}

#[cfg(feature = "demo")]
fn track_row_edit(
    ui: &mut egui::Ui,
    palette: &Palette,
    track: &LocalPlaylistTrack,
    actions: &mut Vec<Action>,
    playlist: u64,
    index: usize,
    count: usize,
) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, ROW_HEIGHT),
        Layout::right_to_left(Align::Center),
        |ui| {
            ui.set_min_height(ROW_HEIGHT);
            ui.spacing_mut().item_spacing.x = 6.0;
            if theme::pill_button(ui, palette, "Remove", false).clicked() {
                actions.push(Action::RemoveLocalPlaylistTrack {
                    playlist,
                    track: index,
                });
            }
            let down = ui.add_enabled_ui(index + 1 < count, |ui| {
                theme::pill_button(ui, palette, "Move down", false)
            });
            if down.inner.clicked() {
                actions.push(Action::MoveLocalPlaylistTrack {
                    playlist,
                    track: index,
                    up: false,
                });
            }
            let up = ui.add_enabled_ui(index > 0, |ui| {
                theme::pill_button(ui, palette, "Move up", false)
            });
            if up.inner.clicked() {
                actions.push(Action::MoveLocalPlaylistTrack {
                    playlist,
                    track: index,
                    up: true,
                });
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add(egui::Label::new(
                    egui::RichText::new(format!("{}.", index + 1))
                        .font(theme::regular(13.0))
                        .color(palette.secondary),
                ));
                left_sized(
                    ui,
                    20.0,
                    egui::Label::new(
                        egui::RichText::new(track.label())
                            .font(theme::medium(14.0))
                            .color(palette.text),
                    )
                    .truncate(),
                );
            });
        },
    );
}

struct Review<'a> {
    playlist: u64,
    track: &'a LocalPlaylistTrack,
    candidates: &'a [Candidate],
    remaining: usize,
    next: Option<usize>,
    check: Option<&'a crate::app::DirectRecordingCheck>,
    can_check: bool,
}

fn review_card(
    ui: &mut egui::Ui,
    scroll: egui::ScrollArea,
    palette: &Palette,
    review: Review,
    actions: &mut Vec<Action>,
    panel: &mut Panel,
) {
    let Review {
        playlist,
        track,
        candidates,
        remaining,
        next,
        check,
        can_check,
    } = review;
    let Some((_, index)) = panel.review else {
        return;
    };
    let from_spotify = track.spotify_id.is_some();
    let (recording_label, clear_label) = if !from_spotify && track.selected_direct {
        ("YouTube recording", "Clear recording")
    } else {
        ("Current match", "Clear match")
    };
    scroll.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 8.0;
        wrapped(ui, track.label(), theme::bold(18.0), palette.text);
        if let Some(ms) = track.duration_ms {
            let seconds = ms / 1000;
            let source = if from_spotify { "On Spotify" } else { "Length" };
            secondary(
                ui,
                palette,
                format!("{source} · {}:{:02}", seconds / 60, seconds % 60),
            );
        }
        if remaining > 0 && !panel.direct_review {
            secondary(
                ui,
                palette,
                format!(
                    "{remaining} more {} review.",
                    if remaining == 1 {
                        "song needs"
                    } else {
                        "songs need"
                    }
                ),
            );
        }
        let selected = track.selected.as_ref();
        if let Some(current) = selected.filter(|current| {
            !candidates
                .iter()
                .any(|candidate| candidate.id == current.id)
        }) {
            secondary(ui, palette, recording_label);
            secondary(ui, palette, candidate_text(current));
            if saved_recording_controls(ui, palette, current, clear_label, actions) {
                clear_recording(panel, actions, playlist, index);
            }
        } else if candidates.is_empty() {
            secondary(
                ui,
                palette,
                "No suggestions for this song. Find matches to search, or check a link below.",
            );
        }
        for (candidate, choice) in candidates.iter().enumerate() {
            let current = selected.filter(|selected| selected.id == choice.id);
            Frame::new()
                .fill(if current.is_some() {
                    palette.surface
                } else {
                    palette.window
                })
                .stroke(Stroke::new(
                    1.0,
                    if current.is_some() {
                        palette.accent
                    } else {
                        palette.outline
                    },
                ))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 6.0;
                    wrapped(ui, &choice.title, theme::semibold(13.0), palette.text);
                    secondary(ui, palette, candidate_details(choice));
                    if let Some(current) = current {
                        secondary(ui, palette, recording_label);
                        if saved_recording_controls(ui, palette, current, clear_label, actions) {
                            clear_recording(panel, actions, playlist, index);
                        }
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        if theme::pill_button(
                            ui,
                            palette,
                            if selected.is_some() {
                                "Switch to this recording"
                            } else {
                                "Use this recording"
                            },
                            selected.is_none(),
                        )
                        .clicked()
                        {
                            actions.push(Action::SelectLocalPlaylistMatch {
                                playlist,
                                track: index,
                                candidate,
                            });
                            if let Some(request) = panel.recording_request.take() {
                                actions.push(Action::CancelLocalPlaylistRecording(request));
                            }
                            panel.recording_link.clear();
                            if !panel.direct_review {
                                panel.review = next.map(|next| (playlist, next));
                            }
                        }
                        if theme::pill_button(ui, palette, "Preview on YouTube Music", false)
                            .clicked()
                            && let Some(url) = youtube_music_url(&choice.id)
                        {
                            actions.push(Action::OpenUrl(url));
                        }
                    });
                });
        }
        ui.separator();
        secondary(
            ui,
            palette,
            "Have a YouTube Music link? Check it before choosing the recording.",
        );
        let input = ui.add(
            egui::TextEdit::singleline(&mut panel.recording_link)
                .hint_text("https://music.youtube.com/watch?v=…")
                .char_limit(2048)
                .desired_width(f32::INFINITY),
        );
        if input.changed()
            && let Some(request) = panel.recording_request.take()
        {
            actions.push(Action::CancelLocalPlaylistRecording(request));
        }
        let pending = panel
            .recording_request
            .and_then(|request| check.filter(|check| check.request == request));
        let checking = pending.is_some_and(|check| check.result.is_none());
        if ui
            .add_enabled_ui(
                can_check && !panel.recording_link.trim().is_empty() && !checking,
                |ui| theme::pill_button(ui, palette, "Check link", false),
            )
            .inner
            .clicked()
        {
            let request = rand::random();
            panel.recording_request = Some(request);
            actions.push(Action::CheckLocalPlaylistRecording {
                playlist,
                track: index,
                request,
                link: panel.recording_link.clone(),
            });
        }
        if let Some(check) = pending {
            match &check.result {
                None => secondary(ui, palette, "Checking YouTube…"),
                Some(Err(error)) => secondary(ui, palette, error),
                Some(Ok(candidate)) => {
                    secondary(ui, palette, candidate_text(candidate));
                    secondary(
                        ui,
                        palette,
                        "Check the title and uploader before saving. This is not Spotify audio.",
                    );
                    if theme::pill_button(ui, palette, "Use linked recording", true).clicked() {
                        actions.push(Action::SaveLocalPlaylistRecording(check.request));
                    }
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            let skip =
                next.filter(|_| theme::pill_button(ui, palette, "Skip for now", false).clicked());
            let back = !panel.direct_review
                && theme::pill_button(ui, palette, "Back to list", false).clicked();
            if skip.is_some() || back {
                if let Some(request) = panel.recording_request.take() {
                    actions.push(Action::CancelLocalPlaylistRecording(request));
                }
                panel.recording_link.clear();
                panel.review = skip.map(|next| (playlist, next));
            }
        });
    });
}

fn clear_recording(panel: &mut Panel, actions: &mut Vec<Action>, playlist: u64, track: usize) {
    actions.push(Action::ResetLocalPlaylistMatch { playlist, track });
    if let Some(request) = panel.recording_request.take() {
        actions.push(Action::CancelLocalPlaylistRecording(request));
    }
    panel.recording_link.clear();
}

fn candidate_text(candidate: &Candidate) -> String {
    if candidate.uploader.is_empty() {
        candidate.title.clone()
    } else {
        format!("{} · {}", candidate.title, candidate.uploader)
    }
}

fn saved_recording_controls(
    ui: &mut egui::Ui,
    palette: &Palette,
    recording: &Candidate,
    clear_label: &str,
    actions: &mut Vec<Action>,
) -> bool {
    let url = youtube_music_url(&recording.id);
    if let Some(url) = &url
        && ui
            .link(
                egui::RichText::new(url)
                    .font(theme::regular(13.0))
                    .color(palette.accent)
                    .underline(),
            )
            .clicked()
    {
        actions.push(Action::OpenUrl(url.clone()));
    }
    ui.horizontal_wrapped(|ui| {
        if let Some(url) = url {
            let copy = theme::pill_button(ui, palette, "Copy link", false);
            copy.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Copy link"));
            if copy.clicked() {
                actions.push(Action::CopyLink(url));
            }
        }
        theme::pill_button(ui, palette, clear_label, false).clicked()
    })
    .inner
}

fn candidate_details(candidate: &Candidate) -> String {
    let seconds = candidate.duration_ms.unwrap_or_default() / 1_000;
    if seconds == 0 {
        return candidate.uploader.clone();
    }
    let time = format!("{}:{:02}", seconds / 60, seconds % 60);
    if candidate.uploader.is_empty() {
        time
    } else {
        format!("{} · {time}", candidate.uploader)
    }
}

fn secondary(ui: &mut egui::Ui, palette: &Palette, text: impl Into<egui::RichText>) {
    wrapped(ui, text, theme::regular(13.0), palette.secondary);
}

fn wrapped(
    ui: &mut egui::Ui,
    text: impl Into<egui::RichText>,
    font: egui::FontId,
    color: Color32,
) -> Response {
    ui.add(egui::Label::new(text.into().font(font).color(color)).wrap())
}
