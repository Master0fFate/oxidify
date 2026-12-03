//! Playlist, album, and Liked Songs pages: a hero, actions, and a track table.

use std::sync::Arc;

use egui::{Align, Layout, Sense, Vec2};

use crate::api::models::{Album, PlayableItem, Playlist, pick_image};
use crate::app::App;
use crate::model::{
    Action, Dialog, DragTrack, Loadable, Page, PagedList, RowContext, SortColumn, TableRows,
    TableSort,
};
use crate::theme::{self, Icon};
use crate::util;

use super::widgets::{self, TrackRow};

pub struct Hero<'a> {
    pub image: Option<&'a str>,
    pub enlarged: Option<&'a str>,
    pub liked: bool,
    pub kind: &'a str,
    pub title: &'a str,
    pub description: Option<String>,
    pub byline: Vec<(String, Option<Page>)>,
    pub round: bool,
}

pub fn hero(app: &mut App, ui: &mut egui::Ui, hero: Hero<'_>) -> egui::Rect {
    let palette = app.palette;
    ui.add_space(12.0);
    let cover_size = if ui.available_width() > 720.0 {
        212.0
    } else {
        160.0
    };
    let cover = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 24.0;
        let (rect, response) = ui.allocate_exact_size(
            Vec2::splat(cover_size),
            if hero.enlarged.is_some() {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if let Some(url) = hero.enlarged {
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Enlarge cover")
            });
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
            {
                app.actions.push(Action::ShowDialog(Dialog::CoverArt {
                    url: url.to_string(),
                    shown: hero.image.map(str::to_string),
                    title: hero.title.to_string(),
                }));
            }
        }
        let radius = if hero.round { cover_size / 2.0 } else { 6.0 };
        widgets::paint_shadow(ui, &palette, rect, radius);
        if hero.liked {
            super::sidebar::liked_cover(ui, rect, radius);
        } else {
            widgets::paint_cover(
                ui,
                &palette,
                hero.image,
                rect,
                radius,
                if hero.round { Icon::User } else { Icon::Music },
            );
        }
        ui.vertical(|ui| {
            let width = ui.available_width();
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.add_space(cover_size * 0.08);
            theme::text(ui, hero.kind, theme::medium(12.5), palette.text);
            let mut size = if cover_size > 200.0 { 56.0 } else { 40.0 };
            // RTL-aware measuring: use display text and halign
            let display_title = crate::bidi::display_text(hero.title);
            loop {
                let galley = ui.painter().layout_no_wrap(
                    display_title.to_string(),
                    theme::bold(size),
                    palette.text,
                );
                if galley.size().x <= width || size <= 22.0 {
                    break;
                }
                size -= 6.0;
            }
            {
                let halign = crate::bidi::halign_for(hero.title);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(display_title.into_owned())
                            .font(theme::bold(size))
                            .color(palette.text),
                    )
                    .halign(halign)
                    .truncate()
                    .selectable(false),
                );
            }
            if let Some(description) = &hero.description
                && !description.is_empty()
            {
                let halign = crate::bidi::halign_for(description);
                let display = crate::bidi::display_text(description);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(display.into_owned())
                            .font(theme::regular(13.5))
                            .color(palette.secondary),
                    )
                    .halign(halign)
                    .truncate()
                    .selectable(false),
                );
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (index, (text, page)) in hero.byline.iter().enumerate() {
                    if index > 0 {
                        theme::text(ui, "•", theme::regular(13.5), palette.secondary);
                    }
                    match page {
                        Some(page) => {
                            if theme::link(ui, text, theme::semibold(13.5), palette.text).clicked()
                            {
                                app.actions.push(Action::Open(page.clone()));
                            }
                        }
                        None => {
                            theme::text(ui, text, theme::regular(13.5), palette.secondary);
                        }
                    }
                }
            });
        });
        rect
    });
    ui.add_space(20.0);
    cover.inner
}

pub struct Actions<'a> {
    pub play_uri: Option<String>,
    /// A sorted or filtered view: the exact list on screen, which the big
    /// button plays instead of the context's own order.
    pub view: Option<Arc<[String]>>,
    pub saved: Option<(String, bool)>,
    pub saved_icons: (Icon, Icon),
    pub saved_tooltips: (&'a str, &'a str),
    pub owned_playlist: Option<Playlist>,
    pub name: &'a str,
}

/// The big play button and its neighbours; returns the filter text if a
/// filter field was shown.
pub fn actions_row(
    app: &mut App,
    ui: &mut egui::Ui,
    actions: Actions<'_>,
    filter: Option<&mut String>,
) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        if let Some(uri) = &actions.play_uri {
            let now_playing_here = app.playing_context_uri().as_deref() == Some(uri.as_str())
                && app.believed_playing();
            let icon = if now_playing_here {
                Icon::PauseFilled
            } else {
                Icon::PlayFilled
            };
            if app.play_pending(uri) {
                theme::circle_spinner(ui, 56.0, palette.accent, palette.on_accent, "Starting…");
            } else if theme::accent_button(
                ui,
                &palette,
                icon,
                56.0,
                if now_playing_here { "Pause" } else { "Play" },
            )
            .clicked()
            {
                if now_playing_here {
                    app.actions.push(Action::TogglePlay);
                } else if let Some(uris) = actions.view.clone() {
                    app.actions.push(Action::PlayFromRow {
                        context: RowContext::View {
                            uris,
                            context_uri: uri.clone(),
                            editable_playlist: None,
                        },
                        uri: String::new(),
                        index: 0,
                        resume_ms: None,
                    });
                } else {
                    app.actions.push(Action::PlayContext {
                        uri: uri.clone(),
                        offset_uri: None,
                        offset_index: None,
                    });
                }
            }
            let context_here = app.playing_context_uri().as_deref() == Some(uri.as_str());
            let shuffling_here = context_here && app.playing_context_shuffle();
            if theme::icon_button(
                ui,
                Icon::Shuffle,
                26.0,
                if shuffling_here {
                    palette.accent
                } else {
                    palette.secondary
                },
                if shuffling_here {
                    palette.accent_hover
                } else {
                    palette.text
                },
                if shuffling_here {
                    "Shuffle off"
                } else if context_here {
                    "Shuffle"
                } else {
                    "Shuffle play"
                },
            )
            .clicked()
            {
                if context_here {
                    app.actions.push(Action::SetShuffle(!shuffling_here));
                } else {
                    app.actions.push(Action::ShufflePlay(uri.clone()));
                }
            }
        }
        if let Some((uri, saved)) = &actions.saved {
            let (icon, tooltip, color, hover) = if *saved {
                (
                    actions.saved_icons.1,
                    actions.saved_tooltips.1,
                    palette.accent,
                    palette.accent_hover,
                )
            } else {
                (
                    actions.saved_icons.0,
                    actions.saved_tooltips.0,
                    palette.secondary,
                    palette.text,
                )
            };
            if theme::icon_button(ui, icon, 26.0, color, hover, tooltip).clicked() {
                app.actions.push(Action::ToggleSaved(uri.clone()));
            }
        }
        if let Some(uri) = &actions.play_uri {
            let more = theme::icon_button(
                ui,
                Icon::Ellipsis,
                26.0,
                palette.secondary,
                palette.text,
                "More",
            );
            egui::Popup::menu(&more)
                .frame(widgets::menu_frame(&palette))
                .show(|ui| {
                    widgets::context_menu_items(
                        ui,
                        app,
                        uri,
                        actions.name,
                        actions.owned_playlist.as_ref(),
                    )
                });
        }
        if let Some(filter) = filter {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                widgets::search_field(
                    ui,
                    &palette,
                    egui::Id::unique(("collection-filter", actions.name)),
                    filter,
                    "Filter",
                    220.0,
                );
            });
        }
    });
    ui.add_space(14.0);
}

/// One table row's data: the item, when it was added, who added it.
pub use crate::model::TableItem;

/// A track table with virtualised rows and paging.
pub struct Table<'a> {
    pub items: &'a [TableItem],
    pub positions: Option<&'a [usize]>,
    pub context: RowContext,
    pub show_album: bool,
    pub show_cover: bool,
    pub show_added: bool,
    pub show_added_by: bool,
    pub page: Page,
    pub loading: bool,
    pub error: Option<&'a str>,
    pub can_load_more: bool,
    pub filter: &'a str,
    pub items_revision: u64,
}

#[derive(Clone)]
pub struct TableCache {
    pub sort: Option<TableSort>,
    pub needle: String,
    pub items_revision: u64,
    pub user_names_revision: u64,
    pub visible: Arc<[usize]>,
    pub view_uris: Option<Arc<[String]>>,
}

pub fn prepare_table_view(
    ui: &mut egui::Ui,
    app: &App,
    page: &Page,
    items: &[TableItem],
    needle: &str,
    sort: Option<TableSort>,
    items_revision: u64,
) -> Arc<TableCache> {
    let cache_id = egui::Id::unique("table-view-cache").with(page);
    let cached = ui.data(|d| d.get_temp::<Arc<TableCache>>(cache_id));

    let is_valid = cached.as_ref().is_some_and(|c| {
        c.sort == sort
            && c.needle == needle
            && c.items_revision == items_revision
            && c.user_names_revision == app.user_names_revision
    });

    if let Some(entry) = cached.filter(|_| is_valid) {
        entry
    } else {
        let visible = view_indices(items, needle, sort);
        let view_uris = (sort.is_some() || !needle.is_empty()).then(|| {
            visible
                .iter()
                .map(|&index| items[index].0.uri().to_string())
                .collect::<Arc<[String]>>()
        });
        let entry = Arc::new(TableCache {
            sort,
            needle: needle.to_string(),
            items_revision,
            user_names_revision: app.user_names_revision,
            visible: visible.into(),
            view_uris,
        });
        ui.data_mut(|d| d.insert_temp(cache_id, Arc::clone(&entry)));
        entry
    }
}

fn view_context(base: &RowContext, view_uris: Option<&Arc<[String]>>) -> RowContext {
    match view_uris {
        Some(uris) => match base {
            RowContext::Context {
                uri,
                editable_playlist,
            } => RowContext::View {
                uris: Arc::clone(uris),
                context_uri: uri.clone(),
                editable_playlist: editable_playlist.clone(),
            },
            _ => RowContext::Uris(uris.to_vec()),
        },
        None => base.clone(),
    }
}

pub fn table(app: &mut App, ui: &mut egui::Ui, table: Table<'_>) {
    let palette = app.palette;
    let needle = table.filter.trim().to_lowercase();
    let sort = app.table_sorts.get(&table.page).copied();
    let entry = prepare_table_view(
        ui,
        app,
        &table.page,
        table.items,
        &needle,
        sort,
        table.items_revision,
    );

    if !table.items.is_empty()
        && let Some(column) = widgets::table_header(
            ui,
            &palette,
            table.show_album,
            table.show_added,
            table.show_added_by,
            table.show_cover,
            sort,
        )
    {
        // Ascending, descending, back to the list's own order.
        let next = match sort {
            Some(sort) if sort.column == column && sort.ascending => Some(TableSort {
                column,
                ascending: false,
            }),
            Some(sort) if sort.column == column => None,
            // The # stands for the list's own order: from any other sort
            // it returns there rather than layering a sort of its own.
            Some(_) if column == SortColumn::Index => None,
            // Ascending by # is the list's own order, a click that would
            // change nothing; the first click on # reverses instead.
            _ => Some(TableSort {
                column,
                ascending: column != SortColumn::Index,
            }),
        };
        match next {
            Some(sort) => {
                app.table_sorts.insert(table.page.clone(), sort);
                app.note_session_change();
                // A sort covers the whole list, so the rest must load.
                app.actions.push(Action::LoadMore(table.page.clone()));
            }
            None => {
                app.table_sorts.remove(&table.page);
                app.note_session_change();
            }
        }
    }
    // What is displayed is what plays: a sorted view plays in its own
    // order, as a plain list of tracks, and its rows cannot edit server
    // positions that no longer match the screen.
    let context = view_context(&table.context, entry.view_uris.as_ref());
    let sorted = sort.is_some();
    let compact = app.settings.compact_tracks;
    let row_height = if compact {
        theme::COMPACT_ROW_HEIGHT
    } else {
        theme::ROW_HEIGHT
    };
    // Dragging a row within an owned playlist moves it, but only while
    // the rows on screen sit at their server positions: no sort and no
    // filter, the same rule the menu's move items live by.
    let move_playlist = (sort.is_none() && needle.is_empty())
        .then(|| match &table.context {
            RowContext::Context {
                editable_playlist: Some((id, _)),
                ..
            } => Some(id.clone()),
            _ => None,
        })
        .flatten();
    let insert_playlist = (sort.is_none() && needle.is_empty())
        .then(|| match &table.context {
            RowContext::Context {
                editable_playlist: Some((id, _)),
                uri,
            } => Some((id.clone(), uri.clone())),
            _ => None,
        })
        .flatten();
    // While one of this table's own rows is in hand, the slot nearest the
    // pointer: neighbours shift before that row draws, so the spot cannot
    // be discovered row by row, but the fixed row height makes it
    // arithmetic even through the virtualised rows.
    let list_top = ui.cursor().top();
    let clip = ui.clip_rect();
    let visible_len = entry.visible.len();
    let position = |index: usize| table.positions.map_or(index, |positions| positions[index]);
    let slot_position = |slot: usize| {
        if slot < table.items.len() {
            position(slot)
        } else {
            table
                .items
                .len()
                .checked_sub(1)
                .map_or(0, |last| position(last) + 1)
        }
    };
    let pointer_slot = |ctx: &egui::Context| {
        let pos = ctx.pointer_latest_pos().filter(|pos| clip.contains(*pos))?;
        let row = (pos.y - list_top) / row_height;
        (row >= 0.0 && row <= visible_len as f32).then(|| (row.round() as usize).min(visible_len))
    };
    let move_slot = move_playlist.as_ref().and_then(|playlist_id| {
        let track = egui::DragAndDrop::payload::<DragTrack>(ui.ctx())?;
        let (origin, _) = track.from.as_ref()?;
        if origin != playlist_id {
            return None;
        }
        pointer_slot(ui.ctx())
    });
    let insert_slot = insert_playlist.as_ref().and_then(|(playlist_id, _)| {
        let track = egui::DragAndDrop::payload::<DragTrack>(ui.ctx())?;
        if track
            .from
            .as_ref()
            .is_some_and(|(origin, _)| origin == playlist_id)
        {
            return None;
        }
        pointer_slot(ui.ctx())
    });
    widgets::virtual_rows(ui, entry.visible.len(), row_height, |ui, row| {
        let index = entry.visible[row];
        let (item, added_at, added_by) = &table.items[index];
        // Neighbours part at the slot the dragged row would land in, the
        // same eased few pixels the sidebar uses, and ease back after.
        let shift = ui.ctx().animate_value_with_time(
            ui.scope_id().with(("table-move-shift", row)),
            match move_slot.or(insert_slot) {
                Some(slot) if row < slot => -4.0,
                Some(_) => 4.0,
                None => 0.0,
            },
            crate::motion::seconds(ui.ctx(), 0.12),
        );
        widgets::track_row(
            ui,
            app,
            TrackRow {
                index: if entry.view_uris.is_some() {
                    row
                } else {
                    position(index)
                },
                number: Some(if sorted { row + 1 } else { index + 1 }),
                item,
                context: &context,
                show_cover: table.show_cover && !compact,
                show_album: table.show_album && !compact,
                // Every row reserves exactly the header's date column,
                // including undated rows in a mixed playlist.
                added_at: table
                    .show_added
                    .then_some(added_at.as_deref().unwrap_or("")),
                added_by: added_by.as_deref(),
                show_added_by: table.show_added_by,
                compact,
                shift,
                moves: move_playlist.as_ref().map(|_| widgets::RowMove {
                    from: position(index) as u32,
                    up: index.checked_sub(1).map(|above| position(above) as u32),
                    down: (index + 1 < table.items.len()).then(|| position(index + 1) as u32 + 1),
                }),
            },
        );
    });
    if let Some(slot) = move_slot.or(insert_slot) {
        // A line in the gap the rows opened, so the eye lands where the
        // row will.
        let y = list_top + slot as f32 * row_height;
        ui.painter().hline(
            ui.max_rect().x_range().shrink(8.0),
            y,
            egui::Stroke::new(2.0, palette.accent),
        );
        // Gated on this table's own payload: taking a payload of the
        // wrong type, or another list's row, would silently discard it.
        if ui.input(|input| input.pointer.any_released())
            && let Some(track) = egui::DragAndDrop::take_payload::<DragTrack>(ui.ctx())
        {
            if let Some((playlist_id, from)) = track
                .from
                .clone()
                .filter(|(origin, _)| move_playlist.as_ref().is_some_and(|id| id == origin))
            {
                let from_slot = table.positions.map_or(Some(from as usize), |positions| {
                    positions.binary_search(&(from as usize)).ok()
                });
                // The slot's position is Spotify's insert_before, exactly
                // what the action's handler sends; a row dropped back on
                // its own edges moves nothing.
                if let Some(from_slot) = from_slot
                    && slot != from_slot
                    && slot != from_slot + 1
                {
                    app.actions.push(Action::MoveInPlaylist {
                        playlist_id,
                        from,
                        to: slot_position(slot) as u32,
                    });
                }
            } else if let Some((playlist_id, _)) = insert_playlist.clone() {
                let playlist_name = app
                    .playlist_pages
                    .get(&playlist_id)
                    .and_then(|page| page.playlist.get().map(|playlist| playlist.name.clone()))
                    .unwrap_or_else(|| "playlist".into());
                app.actions.push(Action::AddToPlaylist {
                    playlist_id,
                    playlist_name,
                    uris: vec![track.uri.clone()],
                    position: Some(slot_position(slot) as u32),
                    confirmed: false,
                });
            }
        }
    }
    if table.loading {
        if table.items.is_empty() {
            widgets::skeleton_rows(ui, &palette, 8);
        } else {
            ui.add_space(8.0);
            widgets::loading_row(ui, &palette);
        }
    }
    if let Some(error) = table.error {
        ui.add_space(8.0);
        widgets::error_row(ui, app, error, Some(table.page.clone()));
    }
    if table.items.is_empty() && !table.loading && table.error.is_none() {
        let body = match &table.context {
            _ if table.page == Page::LikedSongs => "Songs you like will show up here.",
            RowContext::Context {
                editable_playlist: Some(_),
                ..
            } => "Songs you add will show up here.",
            _ => "There are no songs here.",
        };
        widgets::empty_state(ui, &palette, Icon::Music, "Nothing here yet", body);
    } else if entry.visible.is_empty()
        && !needle.is_empty()
        && !table.can_load_more
        && !table.loading
    {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Search,
            "No matches",
            "Try a different filter.",
        );
    } else if entry.visible.is_empty()
        && !needle.is_empty()
        && table.can_load_more
        && !table.loading
    {
        // Filtering a partially loaded list: keep fetching so matches appear.
        app.actions.push(Action::LoadMore(table.page));
    } else {
        widgets::load_more_when_near_end(
            ui,
            app,
            table.page,
            table.can_load_more && !table.loading,
        );
    }
}

/// The indices of `items` as a view presents them: filtered by `needle`
/// (already lowercased), then ordered by `sort`.
fn view_indices(items: &[TableItem], needle: &str, sort: Option<TableSort>) -> Vec<usize> {
    let mut visible: Vec<usize> = items
        .iter()
        .enumerate()
        .filter(|(_, (item, _, _))| {
            if needle.is_empty() {
                return true;
            }
            let haystack = match item {
                PlayableItem::Track(track) => format!(
                    "{} {} {}",
                    track.name,
                    track.artist_names(),
                    track
                        .album
                        .as_ref()
                        .map(|album| album.name.as_str())
                        .unwrap_or("")
                ),
                PlayableItem::Episode(episode) => episode.name.clone(),
            };
            haystack.to_lowercase().contains(needle)
        })
        .map(|(index, _)| index)
        .collect();
    if let Some(sort) = sort {
        match sort.column {
            SortColumn::Title => sort_by_text_key(&mut visible, sort.ascending, |index| {
                items[index].0.name().to_lowercase()
            }),
            SortColumn::Album => sort_by_album(&mut visible, sort.ascending, items),
            SortColumn::AddedBy => sort_by_text_key(&mut visible, sort.ascending, |index| {
                items[index].2.as_deref().unwrap_or_default().to_lowercase()
            }),
            SortColumn::Added | SortColumn::Index | SortColumn::Duration => {
                visible.sort_by(|a, b| {
                    let ordering = match sort.column {
                        SortColumn::Added => items[*a].1.cmp(&items[*b].1),
                        SortColumn::Index => a.cmp(b),
                        _ => items[*a].0.duration_ms().cmp(&items[*b].0.duration_ms()),
                    };
                    if sort.ascending {
                        ordering
                    } else {
                        ordering.reverse()
                    }
                });
            }
        }
    }
    visible
}

fn sort_by_text_key(visible: &mut [usize], ascending: bool, key: impl Fn(usize) -> String) {
    if ascending {
        visible.sort_by_cached_key(|&index| key(index));
    } else {
        visible.sort_by_cached_key(|&index| std::cmp::Reverse(key(index)));
    }
}

fn sort_by_album(visible: &mut [usize], ascending: bool, items: &[TableItem]) {
    let mut keyed: Vec<_> = visible
        .iter()
        .map(|&index| {
            let (name, id, disc, number) = match &items[index].0 {
                PlayableItem::Track(track) => {
                    let (name, id) = track
                        .album
                        .as_ref()
                        .map(|album| {
                            let id = if album.id.is_empty() {
                                album.uri.as_str()
                            } else {
                                album.id.as_str()
                            };
                            (album.name.to_lowercase(), id)
                        })
                        .unwrap_or_default();
                    (
                        name,
                        id,
                        track.disc_number.unwrap_or(0),
                        track.track_number.unwrap_or(0),
                    )
                }
                PlayableItem::Episode(_) => (String::new(), "", 0, 0),
            };
            (name, id, disc, number, index)
        })
        .collect();
    keyed.sort_by(|a, b| {
        let albums = if ascending {
            (&a.0, a.1).cmp(&(&b.0, b.1))
        } else {
            (&b.0, b.1).cmp(&(&a.0, a.1))
        };
        albums.then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3))
    });
    for (slot, key) in visible.iter_mut().zip(keyed) {
        *slot = key.4;
    }
}

/// Spotify mixes can contain missing dates or the epoch used for unknown
/// dates. They do not need a Date added column until a real date is loaded.
fn has_added_dates(items: &[TableItem]) -> bool {
    items.iter().any(|(_, added_at, _)| {
        added_at
            .as_deref()
            .is_some_and(|date| !date.is_empty() && !date.starts_with("1970-01-01"))
    })
}

const SPOTIFY_USER: &str = "spotify";

fn spotify_owned(owner_id: Option<&str>) -> bool {
    owner_id == Some(SPOTIFY_USER)
}

fn other_adders<'a>(
    owner_id: Option<&str>,
    contributors: &'a std::collections::BTreeSet<String>,
    listener: &str,
) -> Vec<&'a str> {
    let others = contributors
        .iter()
        .map(String::as_str)
        .filter(|id| !id.is_empty() && Some(*id) != owner_id);
    if !spotify_owned(owner_id) {
        return others.collect();
    }
    let blended = !listener.is_empty()
        && contributors.contains(listener)
        && contributors
            .iter()
            .any(|id| !id.is_empty() && id != listener && id != SPOTIFY_USER);
    if blended {
        others.collect()
    } else {
        Vec::new()
    }
}

fn total_duration(items: &[TableItem]) -> u64 {
    items
        .iter()
        .map(|(item, _, _)| item.duration_ms() as u64)
        .sum()
}

struct RowSource {
    revision: u64,
    names_revision: u64,
    grown_from: Option<(u64, usize)>,
    len: usize,
}

fn refreshed_rows(
    held: Option<TableRows>,
    source: RowSource,
    build: impl FnOnce(usize) -> Vec<(usize, TableItem)>,
) -> TableRows {
    match held {
        Some(rows)
            if rows.items_revision == source.revision
                && rows.names_revision == source.names_revision =>
        {
            rows
        }
        held => {
            let kept = held.filter(|rows| {
                rows.names_revision == source.names_revision
                    && source.grown_from == Some((rows.items_revision, rows.source_len))
            });
            let (start, mut rows, mut positions, mut total_ms, mut has_dates) =
                kept.map_or((0, Arc::default(), Arc::default(), 0, false), |rows| {
                    (
                        rows.source_len,
                        rows.rows,
                        rows.positions,
                        rows.total_ms,
                        rows.has_dates,
                    )
                });
            let (added_positions, added): (Vec<usize>, Vec<TableItem>) =
                build(start).into_iter().unzip();
            total_ms += total_duration(&added);
            has_dates |= has_added_dates(&added);
            Arc::make_mut(&mut rows).extend(added);
            Arc::make_mut(&mut positions).extend(added_positions);
            TableRows {
                items_revision: source.revision,
                names_revision: source.names_revision,
                source_len: source.len,
                rows,
                positions,
                total_ms,
                has_dates,
            }
        }
    }
}

fn items_of(
    list: &PagedList<crate::api::models::PlaylistItem>,
    start: usize,
    owner_id: Option<&str>,
    owner_name: &str,
    names: &std::collections::HashMap<String, Option<String>>,
) -> Vec<(usize, TableItem)> {
    list.items[start..]
        .iter()
        .enumerate()
        .filter_map(|(offset, item)| {
            let playable = item.playable().cloned()?;
            let adder = item
                .added_by
                .as_ref()
                .and_then(|user| user.id.as_deref())
                .map(|id| {
                    if Some(id) == owner_id {
                        owner_name.to_string()
                    } else {
                        names
                            .get(id)
                            .and_then(|name| name.clone())
                            .unwrap_or_else(|| id.to_string())
                    }
                });
            Some((start + offset, (playable, item.added_at.clone(), adder)))
        })
        .collect()
}

/// A complete, ranked view of the listener's current top tracks.
pub fn top_songs(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    ui.add_space(12.0);
    theme::text(ui, "Your top songs", theme::bold(30.0), palette.text);
    ui.add_space(4.0);
    theme::text(
        ui,
        "Your most-listened tracks from the last four weeks.",
        theme::regular(13.5),
        palette.secondary,
    );
    ui.add_space(18.0);

    let tracks = match &app.home.top_songs {
        Loadable::Loaded(tracks) => tracks.clone(),
        Loadable::Loading | Loadable::NotLoaded => {
            widgets::skeleton_rows(ui, &palette, 10);
            return;
        }
        Loadable::Failed(error) => {
            let error = error.clone();
            widgets::error_row(ui, app, &error, Some(Page::TopSongs));
            return;
        }
    };
    let items: Vec<TableItem> = tracks
        .iter()
        .cloned()
        .map(|track| (PlayableItem::Track(track), None, None))
        .collect();
    let uris = tracks.into_iter().map(|track| track.uri).collect();
    table(
        app,
        ui,
        Table {
            items: &items,
            positions: None,
            context: RowContext::Uris(uris),
            show_album: true,
            show_cover: true,
            show_added: false,
            show_added_by: false,
            page: Page::TopSongs,
            loading: app.home.top_songs_loading,
            error: None,
            can_load_more: false,
            filter: "",
            items_revision: app.home.top_songs_revision,
        },
    );
}

pub fn playlist(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let Some(mut page) = app.playlist_pages.remove(id) else {
        app.ensure_loaded(Page::Playlist(id.to_string()));
        return;
    };
    let palette = app.palette;
    let user_id = app.user_id().unwrap_or("").to_string();
    // Rows show as soon as any are here, under what the library already
    // knows of the playlist, while its own details are still on the way.
    let provisional = match &page.playlist {
        Loadable::Loading | Loadable::NotLoaded if page.items.loaded_once => {
            Some(provisional_playlist(app, id))
        }
        _ => None,
    };
    let playlist = match (&page.playlist, &provisional) {
        (Loadable::Loaded(playlist), _) => Some(playlist),
        (_, Some(playlist)) => Some(playlist),
        _ => None,
    };
    match playlist {
        Some(playlist) => {
            let rows = refreshed_rows(
                page.table_rows.take(),
                RowSource {
                    revision: page.items.revision,
                    names_revision: app.user_names_revision,
                    grown_from: page.items.grown_from,
                    len: page.items.items.len(),
                },
                |start| {
                    items_of(
                        &page.items,
                        start,
                        playlist.owner.id.as_deref(),
                        playlist.owner_name(),
                        &app.user_names,
                    )
                },
            );
            let items = Arc::clone(&rows.rows);
            let positions = Arc::clone(&rows.positions);
            let (total_ms, has_dates) = (rows.total_ms, rows.has_dates);
            page.table_rows = Some(rows);
            let count = playlist.track_total().max(items.len() as u32);
            // Spotify's collaborative flag covers secret collaborations; a
            // playlist made together today is recognised by who added songs.
            let owner_id = playlist.owner.id.as_deref();
            let others = other_adders(owner_id, &page.contributors, &user_id);
            let made_together = playlist.collaborative || !others.is_empty();
            let collaborative =
                playlist.collaborative || (made_together && !spotify_owned(owner_id));
            let mut byline = vec![(playlist.owner_name().to_string(), None)];
            if !others.is_empty() {
                let named: Vec<String> = others
                    .iter()
                    .filter_map(|id| app.user_names.get(*id)?.clone())
                    .collect();
                let others = others.len();
                byline.push((
                    if named.len() == others && others <= 2 {
                        format!("with {}", named.join(" and "))
                    } else if others == 1 {
                        "and 1 other".to_string()
                    } else {
                        format!("and {others} others")
                    },
                    None,
                ));
            }
            let song_label = if count == 1 { "song" } else { "songs" };
            let count_text = if page.items.is_complete() {
                format!(
                    "{} {song_label}, {}",
                    util::format_count(count as u64),
                    util::format_total_ms(total_ms)
                )
            } else {
                format!("{} {song_label}", util::format_count(count as u64))
            };
            byline.push((count_text, None));
            hero(
                app,
                ui,
                Hero {
                    image: pick_image(&playlist.images, 300),
                    enlarged: pick_image(&playlist.images, u32::MAX),
                    liked: false,
                    kind: if collaborative {
                        "Collaborative Playlist"
                    } else if playlist.public == Some(true) {
                        "Public Playlist"
                    } else {
                        "Playlist"
                    },
                    title: &playlist.name,
                    description: playlist.description.as_deref().map(util::strip_html),
                    byline,
                    round: false,
                },
            );
            let owned = playlist.owned_by(&user_id);
            let saved = app.is_saved(&playlist.uri).unwrap_or(false);
            let needle = page.filter.trim().to_lowercase();
            let sort = app
                .table_sorts
                .get(&Page::Playlist(id.to_string()))
                .copied();
            let table_view = prepare_table_view(
                ui,
                app,
                &Page::Playlist(id.to_string()),
                &items,
                &needle,
                sort,
                page.items.revision,
            );
            let view_play = table_view.view_uris.clone();
            let playlist_clone = playlist.clone();
            actions_row(
                app,
                ui,
                Actions {
                    play_uri: Some(playlist.uri.clone()),
                    view: view_play,
                    saved: (!owned).then(|| (playlist.uri.clone(), saved)),
                    saved_icons: (Icon::CirclePlus, Icon::CircleCheck),
                    saved_tooltips: ("Add to Your Library", "Remove from Your Library"),
                    owned_playlist: owned.then_some(playlist_clone),
                    name: &playlist.name,
                },
                Some(&mut page.filter),
            );
            let editable = ((owned || playlist.collaborative) && !page.items.dropped_any())
                .then(|| (playlist.id.clone(), playlist.snapshot_id.clone()));
            table(
                app,
                ui,
                Table {
                    items: &items,
                    positions: Some(&positions),
                    context: RowContext::Context {
                        uri: playlist.uri.clone(),
                        editable_playlist: editable,
                    },
                    show_album: true,
                    show_cover: true,
                    show_added: has_dates,
                    show_added_by: made_together,
                    page: Page::Playlist(id.to_string()),
                    loading: page.items.loading,
                    error: page.items.error.as_deref(),
                    can_load_more: page.items.can_load_more(),
                    filter: &page.filter,
                    items_revision: page.items.revision,
                },
            );
        }
        None => match &page.playlist {
            Loadable::Failed(error) => {
                let error = error.clone();
                ui.add_space(40.0);
                widgets::error_row(ui, app, &error, Some(Page::Playlist(id.to_string())));
            }
            _ => {
                ui.add_space(40.0);
                widgets::skeleton_rows(ui, &palette, 8);
            }
        },
    }
    app.playlist_pages.insert(id.to_string(), page);
}

/// What the library knows of a playlist before its own page answers:
/// enough for a header over the rows.
fn provisional_playlist(app: &App, id: &str) -> Playlist {
    app.library
        .playlists
        .get()
        .and_then(|playlists| playlists.iter().find(|playlist| playlist.id == id))
        .cloned()
        .unwrap_or_else(|| Playlist {
            id: id.to_string(),
            uri: format!("spotify:playlist:{id}"),
            name: "Playlist".into(),
            ..Default::default()
        })
}

pub fn album(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let Some(page) = app.album_pages.remove(id) else {
        app.ensure_loaded(Page::Album(id.to_string()));
        return;
    };
    let palette = app.palette;
    match &page.album {
        Loadable::Loaded(album) => {
            album_hero(app, ui, album, &page.tracks);
            let items: Vec<TableItem> = page
                .tracks
                .items
                .iter()
                .cloned()
                .map(|mut track| {
                    if track.album.is_none() {
                        track.album = Some(Album {
                            id: album.id.clone(),
                            name: album.name.clone(),
                            uri: album.uri.clone(),
                            images: album.images.clone(),
                            ..Album::default()
                        });
                    }
                    (PlayableItem::Track(track), None, None)
                })
                .collect();
            let saved = app.is_saved(&album.uri).unwrap_or(false);
            let sort = app.table_sorts.get(&Page::Album(id.to_string())).copied();
            let table_view = prepare_table_view(
                ui,
                app,
                &Page::Album(id.to_string()),
                &items,
                "",
                sort,
                page.tracks.revision,
            );
            let album_view = table_view.view_uris.clone();
            actions_row(
                app,
                ui,
                Actions {
                    play_uri: Some(album.uri.clone()),
                    view: album_view,
                    saved: Some((album.uri.clone(), saved)),
                    saved_icons: (Icon::CirclePlus, Icon::CircleCheck),
                    saved_tooltips: ("Save to Your Library", "Remove from Your Library"),
                    owned_playlist: None,
                    name: &album.name,
                },
                None,
            );
            table(
                app,
                ui,
                Table {
                    items: &items,
                    positions: None,
                    context: RowContext::Context {
                        uri: album.uri.clone(),
                        editable_playlist: None,
                    },
                    show_album: false,
                    show_cover: false,
                    show_added: false,
                    show_added_by: false,
                    page: Page::Album(id.to_string()),
                    loading: page.tracks.loading,
                    error: page.tracks.error.as_deref(),
                    can_load_more: page.tracks.can_load_more(),
                    filter: "",
                    items_revision: page.tracks.revision,
                },
            );
            ui.add_space(24.0);
            if let Some(date) = &album.release_date {
                theme::text(
                    ui,
                    util::format_date(date),
                    theme::regular(12.5),
                    palette.secondary,
                );
            }
            // Labels file the same line under both kinds of copyright;
            // one line wearing both marks reads better than the line twice.
            let mut credits: Vec<(String, Vec<&str>)> = Vec::new();
            for copyright in &album.copyrights {
                let core = copyright
                    .text
                    .trim_start_matches(['©', '℗'])
                    .trim_start_matches("(C)")
                    .trim_start_matches("(P)")
                    .trim()
                    .to_string();
                let mark = if copyright.kind == "P" { "℗" } else { "©" };
                match credits.iter_mut().find(|(held, _)| *held == core) {
                    Some((_, marks)) => {
                        if !marks.contains(&mark) {
                            marks.push(mark);
                        }
                    }
                    None => credits.push((core, vec![mark])),
                }
            }
            for (core, marks) in credits {
                theme::text(
                    ui,
                    format!("{} {core}", marks.join(" ")),
                    theme::regular(11.5),
                    palette.dim,
                );
            }
        }
        Loadable::Loading | Loadable::NotLoaded => {
            ui.add_space(40.0);
            widgets::skeleton_rows(ui, &palette, 8);
        }
        Loadable::Failed(error) => {
            let error = error.clone();
            ui.add_space(40.0);
            widgets::error_row(ui, app, &error, Some(Page::Album(id.to_string())));
        }
    }
    app.album_pages.insert(id.to_string(), page);
}

fn album_hero(
    app: &mut App,
    ui: &mut egui::Ui,
    album: &Album,
    tracks: &PagedList<crate::api::models::Track>,
) {
    let mut byline: Vec<(String, Option<Page>)> = album
        .artists
        .iter()
        .map(|artist| (artist.name.clone(), artist.id.clone().map(Page::Artist)))
        .collect();
    if let Some(year) = album.year() {
        byline.push((year.to_string(), None));
    }
    let count = album.total_tracks.unwrap_or(tracks.items.len() as u32);
    let duration: u64 = tracks
        .items
        .iter()
        .map(|track| track.duration_ms as u64)
        .sum();
    let count_text = if tracks.is_complete() {
        format!("{count} songs, {}", util::format_total_ms(duration))
    } else {
        format!("{count} songs")
    };
    byline.push((count_text, None));
    hero(
        app,
        ui,
        Hero {
            image: pick_image(&album.images, 300),
            enlarged: pick_image(&album.images, u32::MAX),
            liked: false,
            kind: album.kind_label(),
            title: &album.name,
            description: None,
            byline,
            round: false,
        },
    );
}

pub fn liked(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let liked = &app.library.liked;
    let rows = refreshed_rows(
        app.liked_rows.take(),
        RowSource {
            revision: liked.revision,
            names_revision: 0,
            grown_from: liked.grown_from,
            len: liked.items.len(),
        },
        |start| {
            liked.items[start..]
                .iter()
                .enumerate()
                .map(|(offset, saved)| {
                    (
                        start + offset,
                        (
                            PlayableItem::Track(saved.track.clone()),
                            saved.added_at.clone(),
                            None,
                        ),
                    )
                })
                .collect()
        },
    );
    let items = Arc::clone(&rows.rows);
    let total_ms = rows.total_ms;
    app.liked_rows = Some(rows);
    let total = app.library.liked.total.unwrap_or(items.len() as u32);
    let user = app
        .user
        .as_ref()
        .map(|user| user.name().to_string())
        .unwrap_or_default();
    let count_text = if app.library.liked.is_complete() {
        format!(
            "{} songs, {}",
            util::format_count(total as u64),
            util::format_total_ms(total_ms)
        )
    } else {
        format!("{} songs", util::format_count(total as u64))
    };
    hero(
        app,
        ui,
        Hero {
            image: None,
            enlarged: None,
            liked: true,
            kind: "Playlist",
            title: "Liked Songs",
            description: None,
            byline: vec![(user, None), (count_text, None)],
            round: false,
        },
    );
    let collection_uri = app
        .user
        .as_ref()
        .map(|user| format!("spotify:user:{}:collection", user.id));
    let filter_id = egui::Id::unique("liked-filter");
    let mut filter = ui
        .data(|data| data.get_temp::<String>(filter_id))
        .unwrap_or_default();
    let needle = filter.trim().to_lowercase();
    let sort = app.table_sorts.get(&Page::LikedSongs).copied();
    let table_view = prepare_table_view(
        ui,
        app,
        &Page::LikedSongs,
        &items,
        &needle,
        sort,
        app.library.liked.revision,
    );
    let liked_view = table_view.view_uris.clone();
    actions_row(
        app,
        ui,
        Actions {
            play_uri: collection_uri.clone(),
            view: liked_view,
            saved: None,
            saved_icons: (Icon::CirclePlus, Icon::CircleCheck),
            saved_tooltips: ("", ""),
            owned_playlist: None,
            name: "Liked Songs",
        },
        Some(&mut filter),
    );
    ui.data_mut(|data| data.insert_temp(filter_id, filter.clone()));
    let context = match collection_uri {
        Some(uri) if app.library.liked.is_complete() => RowContext::Context {
            uri,
            editable_playlist: None,
        },
        _ => RowContext::Uris(
            items
                .iter()
                .map(|(item, _, _)| item.uri().to_string())
                .collect(),
        ),
    };
    let loading = app.library.liked.loading;
    let error = app.library.liked.error.clone();
    let can_load_more = app.library.liked.can_load_more();
    let _ = &palette;
    table(
        app,
        ui,
        Table {
            items: &items,
            positions: None,
            context,
            show_album: true,
            show_cover: true,
            show_added: true,
            show_added_by: false,
            page: Page::LikedSongs,
            loading,
            error: error.as_deref(),
            can_load_more,
            filter: &filter,
            items_revision: app.library.liked.revision,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::{Album, ArtistRef, Track};
    use egui::{Rect, vec2};

    /// Sorting by album groups each album's songs in disc and track
    /// order, whichever way the albums run, and keeps two albums of the
    /// same name apart.
    #[test]
    fn album_sort_keeps_each_album_in_track_order() {
        let song = |title: &str, album_id: &str, album: &str, disc: u32, number: u32| {
            (
                PlayableItem::Track(Track {
                    name: title.into(),
                    uri: format!("spotify:track:{title}"),
                    album: Some(Album {
                        id: album_id.into(),
                        name: album.into(),
                        ..Album::default()
                    }),
                    disc_number: Some(disc),
                    track_number: Some(number),
                    ..Track::default()
                }),
                None,
                None,
            )
        };
        let items = vec![
            song("b3", "b", "Blue", 1, 3),
            song("a2", "a", "Amber", 1, 2),
            song("b1", "b", "Blue", 1, 1),
            song("a1", "a", "Amber", 1, 1),
            song("b2", "b", "Blue", 2, 1),
            song("a1-again", "a2", "Amber", 1, 1),
        ];
        let names = |sort: TableSort| -> Vec<&str> {
            view_indices(&items, "", Some(sort))
                .into_iter()
                .map(|index| items[index].0.name())
                .collect()
        };
        assert_eq!(
            names(TableSort {
                column: SortColumn::Album,
                ascending: true
            }),
            vec!["a1", "a2", "a1-again", "b1", "b3", "b2"]
        );
        assert_eq!(
            names(TableSort {
                column: SortColumn::Album,
                ascending: false
            }),
            vec!["b1", "b3", "b2", "a1-again", "a1", "a2"],
            "descending reverses the albums, not the songs inside each"
        );
    }

    fn make_test_tracks() -> Vec<TableItem> {
        let titles = [
            "Bohemian Rhapsody",
            "Cancion Animal",
            "Despacito",
            "Ubermensch",
        ];
        let artists = ["Queen", "Soda Stereo", "Luis Fonsi", "Rammstein"];
        let albums = [
            "A Night at the Opera",
            "Cancion Animal Remastered",
            "Vida",
            "Mutter",
        ];

        (0..4)
            .map(|i| {
                let track = Track {
                    id: Some(format!("t_{i}")),
                    name: titles[i].to_string(),
                    uri: format!("spotify:track:t_{i}"),
                    duration_ms: (i as u32 + 1) * 60_000,
                    track_number: Some(i as u32 + 1),
                    disc_number: Some(1),
                    explicit: false,
                    is_local: false,
                    is_playable: Some(true),
                    artists: vec![
                        ArtistRef {
                            id: Some(format!("a_{i}")),
                            name: artists[i].to_string(),
                            uri: Some(format!("spotify:artist:a_{i}")),
                        },
                        ArtistRef {
                            id: Some(format!("feat_{i}")),
                            name: format!("Feat Artist {i}"),
                            uri: Some(format!("spotify:artist:feat_{i}")),
                        },
                    ],
                    album: Some(Album {
                        id: format!("alb_{i}"),
                        name: albums[i].to_string(),
                        uri: format!("spotify:album:alb_{i}"),
                        images: vec![],
                        release_date: Some("2020-01-01".to_string()),
                        album_type: Some("album".to_string()),
                        artists: vec![],
                        album_group: None,
                        total_tracks: Some(10),
                        label: None,
                        genres: vec![],
                        popularity: None,
                        tracks: None,
                        copyrights: vec![],
                        external_urls: Default::default(),
                    }),
                    popularity: None,
                    external_urls: Default::default(),
                };
                (
                    PlayableItem::Track(track),
                    Some(format!("2024-01-0{i}")),
                    Some(format!("User {i}")),
                )
            })
            .collect()
    }

    #[test]
    fn view_context_retains_uri_removal_rights_without_server_positions() {
        let uris: Arc<[String]> = Arc::from(["spotify:track:a".to_string()]);
        for editable in [
            None,
            Some(("pl1".to_string(), Some("snapshot".to_string()))),
        ] {
            let base = RowContext::Context {
                uri: "spotify:playlist:pl1".into(),
                editable_playlist: editable.clone(),
            };
            assert!(matches!(
                view_context(&base, Some(&uris)),
                RowContext::View { uris: actual, context_uri, editable_playlist }
                    if actual == uris
                        && context_uri == "spotify:playlist:pl1"
                        && editable_playlist == editable
            ));
            assert!(matches!(
                view_context(&base, None),
                RowContext::Context { .. }
            ));
        }
        let loose = RowContext::Uris(vec!["spotify:track:b".into()]);
        assert!(
            matches!(view_context(&loose, Some(&uris)), RowContext::Uris(actual) if actual == uris.as_ref())
        );
    }

    #[test]
    fn refreshed_rows_carry_totals_that_match_the_rows_through_growth() {
        let mut all = make_test_tracks();
        for (index, (_, date, _)) in all.iter_mut().enumerate() {
            *date = (index == 3).then(|| "2026-09-30T12:00:00Z".to_string());
        }
        let first = refreshed_rows(
            None,
            RowSource {
                revision: 1,
                names_revision: 0,
                grown_from: None,
                len: 2,
            },
            |start| {
                all[start..2]
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(offset, item)| (start + offset, item))
                    .collect()
            },
        );
        assert_eq!(first.total_ms, total_duration(&first.rows));
        assert_eq!(first.total_ms, 180_000);
        assert!(!first.has_dates);

        let grown = refreshed_rows(
            Some(first),
            RowSource {
                revision: 2,
                names_revision: 0,
                grown_from: Some((1, 2)),
                len: 4,
            },
            |start| {
                assert_eq!(start, 2);
                all[start..]
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(offset, item)| (start + offset, item))
                    .collect()
            },
        );
        assert_eq!(grown.rows.len(), 4);
        assert_eq!(grown.total_ms, total_duration(&grown.rows));
        assert_eq!(grown.total_ms, 600_000);
        assert!(grown.has_dates);

        let rebuilt = refreshed_rows(
            Some(grown),
            RowSource {
                revision: 3,
                names_revision: 0,
                grown_from: None,
                len: 1,
            },
            |start| {
                all[start..1]
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(offset, item)| (start + offset, item))
                    .collect()
            },
        );
        assert_eq!(rebuilt.rows.len(), 1);
        assert_eq!(rebuilt.total_ms, 60_000);
        assert!(!rebuilt.has_dates);
    }

    #[test]
    fn date_column_requires_at_least_one_real_loaded_date() {
        let mut items = make_test_tracks();
        assert!(has_added_dates(&items));
        for (index, (_, date, _)) in items.iter_mut().enumerate() {
            *date = match index {
                0 => None,
                1 => Some(String::new()),
                _ => Some("1970-01-01T00:00:00Z".into()),
            };
        }
        assert!(!has_added_dates(&items));
        items[2].1 = Some("2026-09-30T12:00:00Z".into());
        assert!(has_added_dates(&items));
        assert!(!has_added_dates(&[]));
    }

    #[test]
    fn test_view_indices_filtering_and_sorting() {
        let items = make_test_tracks();

        // 1. Unfiltered and unsorted: natural order
        let visible = view_indices(&items, "", None);
        assert_eq!(visible, vec![0, 1, 2, 3]);

        // 2. Filter by track name
        let visible = view_indices(&items, "bohemian", None);
        assert_eq!(visible, vec![0]);

        // 3. Filter by artist name
        let visible = view_indices(&items, "soda", None);
        assert_eq!(visible, vec![1]);

        // 4. Filter by album name
        let visible = view_indices(&items, "mutter", None);
        assert_eq!(visible, vec![3]);

        // 5. Sort descending by title
        let sort = Some(TableSort {
            column: SortColumn::Title,
            ascending: false,
        });
        let visible = view_indices(&items, "", sort);
        assert_eq!(visible, vec![3, 2, 1, 0]);
    }

    #[test]
    fn date_headers_and_album_rows_align_for_missing_epoch_and_mixed_dates() {
        use crate::app::AppOptions;
        use crate::paths::AppDirs;
        use crate::settings::Settings;

        fn painted(shape: &egui::Shape, text: &mut Vec<(String, f32)>) {
            match shape {
                egui::Shape::Text(shape) => text.push((
                    shape.galley.text().to_string(),
                    shape.pos.x + shape.galley.rect.left(),
                )),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        painted(shape, text);
                    }
                }
                _ => {}
            }
        }
        let root = std::env::temp_dir().join(format!("oxidify-date-table-{}", std::process::id()));
        let mut app = App::new(
            &crate::backend::Waker::default(),
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        crate::demo::populate(&mut app);
        for mode in ["missing", "epoch", "mixed"] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut items = make_test_tracks();
            for (index, (_, added_at, _)) in items.iter_mut().enumerate() {
                *added_at = match (mode, index) {
                    ("mixed", 0) => Some("2026-09-30T12:00:00Z".into()),
                    ("epoch", _) | ("mixed", 1) => Some("1970-01-01T00:00:00Z".into()),
                    _ => None,
                };
            }
            let show_added = has_added_dates(&items);
            let mut text = Vec::new();
            for _ in 0..2 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(1200.0, 800.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        table(
                            &mut app,
                            ui,
                            Table {
                                items: &items,
                                positions: None,
                                context: RowContext::Uris(
                                    items
                                        .iter()
                                        .map(|(item, _, _)| item.uri().to_string())
                                        .collect(),
                                ),
                                show_album: true,
                                show_cover: false,
                                show_added,
                                show_added_by: false,
                                page: Page::Playlist("date-test".into()),
                                loading: false,
                                error: None,
                                can_load_more: false,
                                filter: "",
                                items_revision: 0,
                            },
                        )
                    },
                );
                text.clear();
                for shape in &output.shapes {
                    painted(&shape.shape, &mut text);
                }
                output.textures_delta.clear();
            }
            assert_eq!(
                text.iter().any(|(label, _)| label == "DATE ADDED"),
                mode == "mixed"
            );
            let heading = text.iter().find(|(label, _)| label == "ALBUM").unwrap().1;
            for (item, _, _) in &items {
                let PlayableItem::Track(track) = item else {
                    unreachable!()
                };
                let album = &track.album.as_ref().unwrap().name;
                let left = text.iter().find(|(label, _)| label == album).unwrap().1;
                assert!(
                    (left - heading).abs() < 1.0,
                    "{mode}: {album} at {left}, header at {heading}"
                );
            }
        }
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn table_cache_reuses_views_and_invalidates_real_changes() {
        use crate::app::AppOptions;
        use crate::model::PagedList;
        use crate::paths::AppDirs;
        use crate::settings::Settings;

        let root = std::env::temp_dir().join(format!("oxidify-table-cache-{}", std::process::id()));
        let mut app = App::new(
            &crate::backend::Waker::default(),
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            Settings::default(),
            AppOptions {
                media_controls: false,
                tray: false,
            },
        );
        crate::demo::populate(&mut app);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut list = PagedList::default();
            list.set_cached(make_test_tracks());
            let sort = Some(TableSort {
                column: SortColumn::Title,
                ascending: false,
            });
            let view = |ui: &mut egui::Ui, app: &App, list: &PagedList<TableItem>, needle, sort| {
                prepare_table_view(
                    ui,
                    app,
                    &Page::LikedSongs,
                    &list.items,
                    needle,
                    sort,
                    list.revision,
                )
            };
            let first = view(ui, &app, &list, "", sort);
            assert_eq!(&*first.visible, &[3, 2, 1, 0]);
            assert_eq!(first.view_uris.as_ref().unwrap()[0], "spotify:track:t_3");
            assert!(Arc::ptr_eq(&first, &view(ui, &app, &list, "", sort)));

            let filtered = view(ui, &app, &list, "desp", sort);
            assert!(!Arc::ptr_eq(&first, &filtered));
            assert_eq!(&*filtered.visible, &[2]);
            assert_eq!(
                &**filtered.view_uris.as_ref().unwrap(),
                &["spotify:track:t_2"]
            );
            let filtered_natural = view(ui, &app, &list, "desp", None);
            assert_eq!(&*filtered_natural.visible, &[2]);
            assert_eq!(
                &**filtered_natural.view_uris.as_ref().unwrap(),
                &["spotify:track:t_2"]
            );
            let natural = view(ui, &app, &list, "", None);
            assert_eq!(&*natural.visible, &[0, 1, 2, 3]);
            assert!(natural.view_uris.is_none());

            app.set_user_name("adder".into(), Some("New name".into()));
            let renamed = view(ui, &app, &list, "", None);
            assert!(!Arc::ptr_eq(&natural, &renamed));
            app.set_user_name("adder".into(), Some("New name".into()));
            assert!(Arc::ptr_eq(&renamed, &view(ui, &app, &list, "", None)));

            list.reorder(0, 4);
            let reordered = view(ui, &app, &list, "", sort);
            assert_eq!(&*reordered.visible, &[2, 1, 0, 3]);
            list.retain(|item| item.0.uri() != "spotify:track:t_3");
            let removed = view(ui, &app, &list, "", sort);
            assert_eq!(removed.visible.len(), 3);
            assert!(
                removed
                    .view_uris
                    .as_ref()
                    .unwrap()
                    .iter()
                    .all(|uri| uri != "spotify:track:t_3")
            );

            list.reset();
            assert!(view(ui, &app, &list, "", sort).visible.is_empty());
            list.set_cached(make_test_tracks());
            let restored = view(ui, &app, &list, "", sort);
            assert_eq!(restored.visible.len(), 4);
            let mut replacement = PagedList::default();
            replacement.set_cached(Vec::new());
            assert_ne!(list.revision, replacement.revision);
            assert!(view(ui, &app, &replacement, "", sort).visible.is_empty());
        });
        output.textures_delta.clear();
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }
}
