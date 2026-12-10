//! Widgets shared by every view: covers, cards, track rows, menus, sliders.

use std::collections::{HashMap, HashSet};

use egui::{
    Align, Color32, CornerRadius, Layout, Rect, Sense, Stroke, Ui, UiBuilder, Vec2, pos2, vec2,
};

use crate::api::models::*;
use crate::app::App;
use crate::model::{Action, Dialog, DragEntry, DragTrack, Page, RowContext};
use crate::theme::{self, Icon, Palette};
use crate::util;

pub const CARD_WIDTH: f32 = 172.0;
pub const CARD_GAP: f32 = 14.0;
pub const PAGE_PADDING: f32 = 24.0;

/// Draws an image (or a placeholder) in a square.
pub fn cover(
    ui: &mut Ui,
    palette: &Palette,
    url: Option<&str>,
    size: f32,
    radius: f32,
    fallback: Icon,
) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_cover(ui, palette, url, rect, radius, fallback);
    rect
}

pub fn paint_cover(
    ui: &Ui,
    palette: &Palette,
    url: Option<&str>,
    rect: Rect,
    radius: f32,
    fallback: Icon,
) {
    paint_cover_from(ui, palette, &[url], rect, radius, fallback);
}

pub fn paint_cover_from(
    ui: &Ui,
    palette: &Palette,
    urls: &[Option<&str>],
    rect: Rect,
    radius: f32,
    fallback: Icon,
) {
    paint_cover_candidates(ui, palette, urls, rect, radius, fallback, None);
}

pub fn paint_cover_from_after_failure(
    ui: &Ui,
    art: &crate::images::ArtLoader,
    palette: &Palette,
    urls: &[Option<&str>],
    rect: Rect,
    radius: f32,
    fallback: Icon,
) {
    paint_cover_candidates(ui, palette, urls, rect, radius, fallback, Some(art));
}

fn paint_cover_candidates(
    ui: &Ui,
    palette: &Palette,
    urls: &[Option<&str>],
    rect: Rect,
    radius: f32,
    fallback: Icon,
    ordered_art: Option<&crate::images::ArtLoader>,
) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let corner = CornerRadius::same(radius.min(127.0) as u8);
    let mut loaded = false;
    for url in urls.iter().flatten() {
        match paint_cover_image(ui, url, rect, corner) {
            Ok(true) => {
                loaded = true;
                break;
            }
            Ok(false)
                if ordered_art.is_some_and(|art| !art.failed_during_cooldown(ui.ctx(), url)) =>
            {
                break;
            }
            Ok(false) | Err(()) => {}
        }
    }
    if !loaded {
        let fill = if palette.dark {
            palette.surface_hover
        } else {
            palette.surface_active
        };
        let painter = ui.painter();
        if radius >= rect.width() / 2.0 - 0.5 {
            painter.circle_filled(rect.center(), rect.width() / 2.0, fill);
        } else {
            painter.rect_filled(rect, corner, fill);
        }
        let icon_size = (rect.width() * 0.42).clamp(12.0, 64.0);
        theme::paint_icon(ui, fallback, rect, icon_size, palette.dim);
    }
}

fn paint_cover_image(ui: &Ui, url: &str, rect: Rect, corner: CornerRadius) -> Result<bool, ()> {
    let image = egui::Image::new(url).show_loading_spinner(false);
    let texture = match image.load_for_size(ui.ctx(), rect.size()) {
        Ok(egui::load::TexturePoll::Ready { texture }) => texture,
        Ok(egui::load::TexturePoll::Pending { .. }) => return Ok(false),
        Err(_) => return Err(()),
    };

    let image_aspect = texture.size.x / texture.size.y;
    let rect_aspect = rect.width() / rect.height();
    let uv = if image_aspect > rect_aspect {
        let visible_width = rect_aspect / image_aspect;
        let inset = (1.0 - visible_width) / 2.0;
        Rect::from_min_max(pos2(inset, 0.0), pos2(1.0 - inset, 1.0))
    } else {
        let visible_height = image_aspect / rect_aspect;
        let inset = (1.0 - visible_height) / 2.0;
        Rect::from_min_max(pos2(0.0, inset), pos2(1.0, 1.0 - inset))
    };
    egui::Image::new(texture)
        .uv(uv)
        .corner_radius(corner)
        .paint_at(ui, rect);
    Ok(true)
}

/// A soft drop shadow under a cover or card.
pub fn paint_shadow(ui: &Ui, palette: &Palette, rect: Rect, radius: f32) {
    if !palette.dark {
        return;
    }
    let shadow = egui::epaint::Shadow {
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    ui.painter()
        .add(shadow.as_shape(rect, CornerRadius::same(radius as u8)));
}

/// Fills `rect` with a vertical gradient from `top` to `bottom`.
pub fn paint_vertical_gradient(ui: &Ui, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Fills `rect` with a vertical gradient from `top` to `bottom`, its top
/// corners rounded by `radius` so it sits flush inside a panel's top edge.
pub fn paint_rounded_gradient(ui: &Ui, rect: Rect, radius: f32, top: Color32, bottom: Color32) {
    let radius = radius.clamp(0.0, rect.height() / 2.0);
    // The strip holding the corners is as good as one colour; the gradient
    // runs over the plain rectangle beneath it, starting from the colour it
    // would have had there.
    let cap = Rect::from_min_size(rect.min, vec2(rect.width(), radius));
    ui.painter().rect_filled(
        cap,
        CornerRadius {
            nw: radius as u8,
            ne: radius as u8,
            sw: 0,
            se: 0,
        },
        top,
    );
    let t = if rect.height() > 0.0 {
        radius / rect.height()
    } else {
        0.0
    };
    let start = Color32::from(egui::Rgba::from(top) * (1.0 - t) + egui::Rgba::from(bottom) * t);
    paint_vertical_gradient(
        ui,
        Rect::from_min_max(pos2(rect.left(), cap.bottom()), rect.max),
        start,
        bottom,
    );
}

/// Lays out only the rows that intersect the visible area of the enclosing
/// scroll view. Every row must occupy exactly `row_height`.
pub fn virtual_rows(
    ui: &mut Ui,
    count: usize,
    row_height: f32,
    mut row: impl FnMut(&mut Ui, usize),
) {
    if count == 0 {
        return;
    }
    let previous_spacing = ui.spacing().item_spacing;
    ui.spacing_mut().item_spacing.y = 0.0;
    let clip = ui.clip_rect();
    let start_y = ui.cursor().top();
    let width = ui.available_width();
    let first = (((clip.top() - start_y) / row_height).floor().max(0.0) as usize).min(count);
    let last = (((clip.bottom() - start_y) / row_height).ceil().max(0.0) as usize + 1).min(count);
    if first > 0 {
        ui.allocate_space(vec2(width, first as f32 * row_height));
    }
    for index in first..last {
        row(ui, index);
    }
    if last < count {
        ui.allocate_space(vec2(width, (count - last) as f32 * row_height));
    }
    ui.spacing_mut().item_spacing = previous_spacing;
}

/// Asks for the next page when the user scrolls near the end of a list.
pub fn load_more_when_near_end(ui: &Ui, app: &mut App, page: Page, can_load: bool) {
    if !can_load {
        return;
    }
    let clip = ui.clip_rect();
    let cursor = ui.cursor().top();
    if cursor - clip.bottom() < 900.0 {
        app.actions.push(Action::LoadMore(page));
    }
}

/// One entry in a popup menu. Closes the menu when chosen.
pub fn menu_item(ui: &mut Ui, palette: &Palette, icon: Option<Icon>, label: &str) -> bool {
    menu_item_enabled(ui, palette, icon, label, true)
}

pub fn menu_item_enabled(
    ui: &mut Ui,
    palette: &Palette,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
) -> bool {
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, 28.0),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if ui.is_rect_visible(rect) {
        if response.hovered() && enabled {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), palette.surface_hover);
        }
        let color = if enabled { palette.text } else { palette.dim };
        let mut x = rect.left() + 10.0;
        if let Some(icon) = icon {
            let icon_rect =
                Rect::from_center_size(pos2(x + 8.0, rect.center().y), Vec2::splat(16.0));
            icon.image(
                if enabled {
                    palette.secondary
                } else {
                    palette.dim
                },
                16.0,
            )
            .paint_at(ui, icon_rect);
            x += 26.0;
        }
        // A playlist can be named a paragraph; the label ends at the menu's
        // edge instead of running past it.
        let display = crate::bidi::display_text(label);
        let halign = crate::bidi::halign_for(label);
        let mut job = egui::text::LayoutJob::simple_singleline(
            display.into_owned(),
            theme::regular(13.5),
            color,
        );
        job.halign = halign;
        job.wrap = egui::text::TextWrapping {
            max_width: (rect.right() - 10.0 - x).max(0.0),
            max_rows: 1,
            break_anywhere: true,
            overflow_character: Some('\u{2026}'),
        };
        let galley = ui.painter().layout_job(job);
        let pos = match halign {
            Align::RIGHT => pos2(rect.right() - 10.0, rect.center().y - galley.size().y / 2.0),
            _ => pos2(x, rect.center().y - galley.size().y / 2.0),
        };
        ui.painter().galley(pos, galley, color);
    }
    let clicked = enabled && response.clicked();
    if clicked {
        ui.close();
    }
    if enabled {
        response.on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    clicked
}

/// A menu containing a text field must stay open for clicks in that field.
/// Its explicit entries still close it through `menu_item`.
fn menu_with_field<R>(
    ui: &mut Ui,
    label: &str,
    contents: impl FnOnce(&mut Ui) -> R,
) -> (egui::Response, Option<egui::InnerResponse<R>>) {
    let config = egui::menu::MenuConfig::find(ui)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    if egui::menu::is_in_menu(ui) {
        egui::menu::SubMenuButton::new(label)
            .config(config)
            .ui(ui, contents)
    } else {
        egui::menu::MenuButton::new(label)
            .config(config)
            .ui(ui, contents)
    }
}

pub fn menu_separator(ui: &mut Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().shrink(6.0),
        rect.center().y,
        Stroke::new(1.0, palette.outline),
    );
}

/// The frame every popup menu uses.
pub fn menu_frame(palette: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::same(6))
        .shadow(egui::epaint::Shadow {
            offset: [0, 6],
            blur: 20,
            spread: 0,
            color: palette.shadow,
        })
}

pub(super) fn now_playing_menu(ui: &mut Ui, app: &mut App, item: &PlayableItem) {
    let context = app.playing_editable_context(item.uri());
    let recording = app.playback_recording_url(item.uri(), None);
    item_menu_with_recording(ui, app, item, context.as_ref(), None, recording);
}

/// Everything a track (or episode) can be asked to do, as a menu.
pub fn item_menu(
    ui: &mut Ui,
    app: &mut App,
    item: &PlayableItem,
    context: Option<&RowContext>,
    moves: Option<RowMove>,
) {
    item_menu_with_recording(ui, app, item, context, moves, None);
}

fn item_menu_with_recording(
    ui: &mut Ui,
    app: &mut App,
    item: &PlayableItem,
    context: Option<&RowContext>,
    moves: Option<RowMove>,
    recording: Option<String>,
) {
    let palette = app.palette;
    ui.set_min_width(220.0);
    ui.set_max_width(300.0);
    let uri = item.uri().to_string();
    let label = item.name().to_string();
    if menu_item(ui, &palette, Some(Icon::ListEnd), "Add to queue") {
        app.actions.push(Action::AddToQueue {
            uri: uri.clone(),
            label: label.clone(),
        });
    }
    if item.is_track() {
        let saved = app.is_saved(&uri).unwrap_or(false);
        let (icon, text) = if saved {
            (Icon::CircleCheck, "Remove from Liked Songs")
        } else {
            (Icon::CirclePlus, "Add to Liked Songs")
        };
        if menu_item(ui, &palette, Some(icon), text) {
            app.actions.push(Action::ToggleSaved(uri.clone()));
        }
        menu_with_field(ui, "Add to playlist", |ui| playlist_picker(ui, app, &uri));
    } else if menu_item(ui, &palette, Some(Icon::Bookmark), "Save episode") {
        app.actions.push(Action::ToggleSaved(uri.clone()));
    }
    // Removal uses URIs; moves use server positions and only belong on
    // the unfiltered context, never on a sorted or filtered view.
    let editable = match context {
        Some(RowContext::Context {
            editable_playlist: Some((playlist_id, _)),
            ..
        }) => Some((playlist_id, true)),
        Some(RowContext::View {
            editable_playlist: Some((playlist_id, _)),
            ..
        }) => Some((playlist_id, false)),
        _ => None,
    };
    if let Some((playlist_id, can_move)) = editable {
        if can_move && let Some(moves) = moves {
            if let Some(to) = moves.up
                && menu_item(ui, &palette, Some(Icon::ChevronUp), "Move up")
            {
                app.actions.push(Action::MoveInPlaylist {
                    playlist_id: playlist_id.clone(),
                    from: moves.from,
                    to,
                });
            }
            if let Some(to) = moves.down
                && menu_item(ui, &palette, Some(Icon::ChevronDown), "Move down")
            {
                app.actions.push(Action::MoveInPlaylist {
                    playlist_id: playlist_id.clone(),
                    from: moves.from,
                    to,
                });
            }
        }
        if menu_item(ui, &palette, Some(Icon::Minus), "Remove from this playlist") {
            app.actions.push(Action::RemoveFromPlaylist {
                playlist_id: playlist_id.clone(),
                uris: vec![uri.clone()],
            });
        }
    }
    menu_separator(ui, &palette);
    match item {
        PlayableItem::Track(track) => {
            let artists: Vec<&ArtistRef> = track
                .artists
                .iter()
                .filter(|artist| artist.id.is_some())
                .collect();
            if artists.len() == 1 {
                if menu_item(ui, &palette, Some(Icon::User), "Go to artist") {
                    app.actions.push(Action::Open(Page::Artist(
                        artists[0].id.clone().unwrap_or_default(),
                    )));
                }
            } else if artists.len() > 1 {
                ui.menu_button("Go to artist", |ui| {
                    ui.set_min_width(200.0);
                    for artist in &artists {
                        if menu_item(ui, &palette, Some(Icon::User), &artist.name) {
                            app.actions.push(Action::Open(Page::Artist(
                                artist.id.clone().unwrap_or_default(),
                            )));
                        }
                    }
                });
            }
            if let Some(album) = &track.album
                && !album.id.is_empty()
                && menu_item(ui, &palette, Some(Icon::Disc), "Go to album")
            {
                app.actions
                    .push(Action::Open(Page::Album(album.id.clone())));
            }
        }
        PlayableItem::Episode(episode) => {
            if let Some(show) = &episode.show
                && menu_item(ui, &palette, Some(Icon::Mic), "Go to podcast")
            {
                app.actions.push(Action::Open(Page::Show(show.id.clone())));
            }
        }
    }
    link_menu_items(ui, app, &uri, recording);
}

fn link_menu_items(ui: &mut Ui, app: &mut App, uri: &str, recording: Option<String>) {
    let (label, url) = if let Some(url) = util::open_spotify_url(uri) {
        ("Open in Spotify", url)
    } else if let Some(url) = recording {
        ("Open in YouTube Music", url)
    } else {
        return;
    };
    let palette = app.palette;
    menu_separator(ui, &palette);
    if menu_item(ui, &palette, Some(Icon::Copy), "Copy link") {
        app.actions.push(Action::CopyLink(url.clone()));
    }
    if menu_item(ui, &palette, Some(Icon::ExternalLink), label) {
        app.actions.push(Action::OpenUrl(url));
    }
}

/// What one row of the Add to playlist sheet stands for.
#[derive(Clone, Debug, PartialEq)]
pub struct PickerRow {
    /// `liked` for Liked Songs, otherwise the playlist id.
    pub key: String,
    pub name: String,
    pub subtitle: String,
    pub image: Option<String>,
    pub liked: bool,
    pub pinned: bool,
    /// The song is in it now, as far as the app knows.
    pub holds: bool,
}

/// Liked Songs, then the playlists the listener can edit, most recently
/// played first, each with whether it holds the song now.
pub fn picker_rows(app: &App, uri: &str) -> Vec<PickerRow> {
    let mut rows = vec![PickerRow {
        key: "liked".into(),
        name: "Liked Songs".into(),
        subtitle: match app.library.liked.total {
            Some(total) => format!("{total} songs"),
            None => "Playlist".into(),
        },
        image: None,
        liked: true,
        pinned: false,
        holds: app.is_saved(uri) == Some(true),
    }];
    let Some(user_id) = app.user_id() else {
        return rows;
    };
    let mut playlists: Vec<&Playlist> = app
        .library
        .playlists
        .get()
        .map(|playlists| {
            playlists
                .iter()
                .filter(|playlist| playlist.owned_by(user_id) || playlist.collaborative)
                .collect()
        })
        .unwrap_or_default();
    // Each recent uri's rank is looked up once: searching the recents for
    // every comparison grew with the library times the recents.
    let recents: HashMap<&str, usize> = app
        .recent_contexts
        .iter()
        .enumerate()
        .map(|(index, uri)| (uri.as_str(), index))
        .collect();
    let recent = |uri: &str| recents.get(uri).copied().unwrap_or(usize::MAX);
    playlists.sort_by_key(|playlist| recent(&playlist.uri));
    let pinned: HashSet<&str> = app
        .settings
        .pinned_contexts
        .iter()
        .map(String::as_str)
        .collect();
    for playlist in playlists {
        rows.push(PickerRow {
            key: playlist.id.clone(),
            name: playlist.name.clone(),
            subtitle: format!("{} songs", playlist.track_total()),
            image: pick_image(&playlist.images, 64).map(str::to_string),
            liked: false,
            pinned: pinned.contains(playlist.uri.as_str()),
            holds: app.playlist_holds(&playlist.id, uri),
        });
    }
    rows
}

/// The actions Done applies: for each row whose choice differs from where
/// the song is now, a like or unlike, an addition, or a removal.
pub fn picker_actions(
    uri: &str,
    rows: &[PickerRow],
    pending: &std::collections::HashMap<String, bool>,
) -> Vec<Action> {
    let mut actions = Vec::new();
    for row in rows {
        let Some(wanted) = pending.get(&row.key) else {
            continue;
        };
        if *wanted == row.holds {
            continue;
        }
        if row.liked {
            actions.push(Action::ToggleSaved(uri.to_string()));
        } else if *wanted {
            actions.push(Action::AddToPlaylist {
                playlist_id: row.key.clone(),
                playlist_name: row.name.clone(),
                uris: vec![uri.to_string()],
                position: None,
                confirmed: true,
            });
        } else {
            actions.push(Action::RemoveFromPlaylist {
                playlist_id: row.key.clone(),
                uris: vec![uri.to_string()],
            });
        }
    }
    actions
}

/// The Add to playlist sheet, as the official client has it: a search,
/// New playlist, then Liked Songs and the playlists you can edit, the ones
/// holding the song under Saved in with a check and the rest under
/// Recently updated with an empty circle. Rows toggle; Done applies every
/// change in one go and Cancel drops them. Enter in the field adds the
/// song to the highlighted playlist and applies the other changes too.
pub fn playlist_picker(ui: &mut Ui, app: &mut App, uri: &str) {
    let palette = app.palette;
    const WIDTH: f32 = 340.0;
    ui.set_width(WIDTH);
    ui.spacing_mut().item_spacing.y = 4.0;
    let picker_id = ui.scope_id().with(("playlist-picker", uri));
    let filter_id = picker_id.with("filter");
    let pending_id = picker_id.with("pending");
    let mut pending = ui
        .data(|data| data.get_temp::<std::collections::HashMap<String, bool>>(pending_id))
        .unwrap_or_default();
    let mut filter = ui
        .data(|data| data.get_temp::<String>(filter_id))
        .unwrap_or_default();
    let mut leave = false;
    let rows = picker_rows(app, uri);
    let field_id = filter_id.with("field");
    let highlight_id = picker_id.with("highlight");
    let frame = ui.ctx().cumulative_frame_nr();
    let (mut highlighted, chosen_for) = ui
        .data(|data| data.get_temp::<(u64, Option<usize>, String)>(highlight_id))
        .filter(|(last_frame, _, _)| frame.saturating_sub(*last_frame) <= 1)
        .map(|(_, highlighted, query)| (highlighted, query))
        .unwrap_or_default();
    let mut moved = false;
    let mut enter = false;
    if ui.memory(|memory| memory.has_focus(field_id)) {
        let count = addable_rows(&rows, &filter).count();
        let (down, up, pressed) = ui.input_mut(|input| {
            (
                input.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                input.count_and_consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                count > 0 && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
            )
        });
        enter = pressed;
        if count > 0 && down + up > 0 {
            moved = true;
            let last = count - 1;
            let mut index = highlighted.map(|index| index.min(last));
            for _ in 0..down {
                index = Some(index.map_or(0, |index| (index + 1).min(last)));
            }
            for _ in 0..up {
                index = Some(index.map_or(last, |index| index.saturating_sub(1)));
            }
            highlighted = index;
        }
    }

    ui.horizontal(|ui| {
        ui.add_space(6.0);
        theme::text(
            ui,
            "Add to playlist",
            theme::semibold(13.0),
            palette.secondary,
        );
    });
    let search = search_field(
        ui,
        &palette,
        field_id,
        &mut filter,
        "Find a playlist",
        WIDTH,
    );
    if search.changed() {
        ui.data_mut(|data| data.insert_temp(filter_id, filter.clone()));
    }
    let focused_id = picker_id.with("focused");
    if !ui
        .data(|data| data.get_temp::<bool>(focused_id))
        .unwrap_or(false)
    {
        search.request_focus();
        ui.data_mut(|data| data.insert_temp(focused_id, true));
    }
    let needle = filter.trim().to_lowercase();
    let shown: Vec<&PickerRow> = rows
        .iter()
        .filter(|row| needle.is_empty() || row.name.to_lowercase().contains(&needle))
        .collect();
    if filter != chosen_for {
        highlighted = (!needle.is_empty()).then_some(0);
    }
    let addable: Vec<&PickerRow> = addable_rows(&rows, &filter).collect();
    highlighted = highlighted.filter(|index| *index < addable.len());
    let highlighted_key = highlighted.map(|index| addable[index].key.as_str());
    // Enter takes the first matching playlist, so a song reaches one with
    // a few letters and a keystroke.
    if enter {
        if let Some(row) = highlighted.and_then(|index| addable.get(index)) {
            pending.insert(row.key.clone(), true);
        }
        if !pending.is_empty() {
            app.actions.extend(picker_actions(uri, &rows, &pending));
            leave = true;
        }
    }
    ui.add_space(2.0);
    if menu_item(ui, &palette, Some(Icon::Plus), "New playlist") {
        app.actions.push(Action::ShowDialog(Dialog::CreatePlaylist {
            name: String::new(),
            public: false,
            add_uris: vec![uri.to_string()],
        }));
        leave = true;
    }
    menu_separator(ui, &palette);
    let (saved_in, others): (Vec<&PickerRow>, Vec<&PickerRow>) =
        shown.iter().partition(|row| row.holds);
    // A popup starts layout at its previous size. Ask for the full list
    // height so clearing a filter can grow a shrunken menu.
    egui::ScrollArea::vertical()
        .max_height(360.0)
        .min_scrolled_height(360.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (label, group) in [("Saved in", &saved_in), ("Recently updated", &others)] {
                if group.is_empty() {
                    continue;
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    theme::text(ui, label, theme::semibold(13.0), palette.secondary);
                });
                for row in group {
                    let wanted = pending.get(&row.key).copied().unwrap_or(row.holds);
                    let chosen = highlighted_key == Some(row.key.as_str());
                    let response = picker_row(ui, &palette, row, wanted, chosen);
                    if chosen && moved {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        if !wanted == row.holds {
                            pending.remove(&row.key);
                        } else {
                            pending.insert(row.key.clone(), !wanted);
                        }
                    }
                }
            }
            if shown.is_empty() {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    theme::text(
                        ui,
                        "No playlist by that name",
                        theme::regular(13.0),
                        palette.secondary,
                    );
                });
            }
        });
    menu_separator(ui, &palette);
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.0);
            if !pending.is_empty() && theme::pill_button(ui, &palette, "Done", true).clicked() {
                app.actions.extend(picker_actions(uri, &rows, &pending));
                leave = true;
            }
            if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                leave = true;
            }
        });
    });
    if leave {
        ui.data_mut(|data| {
            data.remove::<std::collections::HashMap<String, bool>>(pending_id);
            data.remove::<String>(filter_id);
            data.remove::<bool>(focused_id);
            data.remove::<(u64, Option<usize>, String)>(highlight_id);
        });
        ui.close();
    } else {
        ui.data_mut(|data| {
            data.insert_temp(pending_id, pending);
            data.insert_temp(highlight_id, (frame, highlighted, filter));
        });
    }
}

fn addable_rows<'a>(rows: &'a [PickerRow], filter: &str) -> impl Iterator<Item = &'a PickerRow> {
    let needle = filter.trim().to_lowercase();
    rows.iter().filter(move |row| {
        !row.liked && !row.holds && (needle.is_empty() || row.name.to_lowercase().contains(&needle))
    })
}

/// One row of the sheet: cover, name, pin and count, and a check in a
/// filled circle when the song is (or is about to be) in it, an empty
/// circle otherwise.
fn picker_row(
    ui: &mut Ui,
    palette: &Palette,
    row: &PickerRow,
    wanted: bool,
    highlighted: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 50.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, highlighted, &row.name)
    });
    if ui.is_rect_visible(rect) {
        if response.hovered() || highlighted {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(6), palette.surface_hover);
        }
        let cover = Rect::from_min_size(
            pos2(rect.left() + 6.0, rect.center().y - 20.0),
            Vec2::splat(40.0),
        );
        if row.liked {
            super::sidebar::liked_cover(ui, cover, 4.0);
        } else {
            paint_cover(
                ui,
                palette,
                row.image.as_deref(),
                cover,
                4.0,
                Icon::ListMusic,
            );
        }
        let mark = pos2(rect.right() - 22.0, rect.center().y);
        if wanted {
            ui.painter().circle_filled(mark, 9.0, palette.accent);
            Icon::Check
                .image(palette.on_accent, 11.0)
                .paint_at(ui, Rect::from_center_size(mark, Vec2::splat(11.0)));
        } else {
            ui.painter()
                .circle_stroke(mark, 9.0, Stroke::new(1.5, palette.secondary));
        }
        let text_left = cover.right() + 12.0;
        let text_width = (mark.x - 20.0 - text_left).max(40.0);
        let name = ellipsized(
            ui,
            &row.name,
            theme::medium(14.0),
            palette.text,
            text_width,
            1,
        );
        ui.painter()
            .galley(pos2(text_left, rect.top() + 7.0), name, palette.text);
        let mut sub_left = text_left;
        if row.pinned {
            Icon::Pin.image(palette.accent, 11.0).paint_at(
                ui,
                Rect::from_min_size(pos2(sub_left, rect.top() + 28.0), Vec2::splat(11.0)),
            );
            sub_left += 15.0;
        }
        let subtitle = ellipsized(
            ui,
            &row.subtitle,
            theme::regular(12.0),
            palette.secondary,
            (mark.x - 20.0 - sub_left).max(20.0),
            1,
        );
        ui.painter().galley(
            pos2(sub_left, rect.top() + 26.0),
            subtitle,
            palette.secondary,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The add-to-Liked-Songs control with the official client's second
/// press: until the song is saved, the plus saves it; once it is, the
/// check opens the Add to playlist sheet, where Liked Songs is a row that
/// can be unticked like any playlist, instead of silently removing it.
pub fn liked_control(ui: &mut Ui, app: &mut App, item: &PlayableItem, size: f32, quiet: Color32) {
    let palette = app.palette;
    let uri = item.uri().to_string();
    let in_library = app.in_library(&uri);
    let response = theme::liked_button(ui, &palette, in_library, size, quiet);
    if in_library {
        egui::Popup::menu(&response)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .frame(menu_frame(&palette))
            .show(|ui| playlist_picker(ui, app, &uri));
    } else if response.clicked() {
        app.actions.push(Action::ToggleSaved(uri));
    }
}

/// A colour eased towards `target` over `seconds`, so a change of tint
/// fades instead of jumping.
pub fn animate_color(ctx: &egui::Context, id: egui::Id, target: Color32, seconds: f32) -> Color32 {
    let channel = |index: usize, value: u8| {
        ctx.animate_value_with_time(
            id.with(index),
            f32::from(value),
            crate::motion::seconds(ctx, seconds),
        )
        .round()
        .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(
        channel(0, target.r()),
        channel(1, target.g()),
        channel(2, target.b()),
    )
}

/// Menu for a context (playlist, album, artist, show).
pub fn context_menu_items(
    ui: &mut Ui,
    app: &mut App,
    uri: &str,
    name: &str,
    owned_playlist: Option<&Playlist>,
) {
    let palette = app.palette;
    ui.set_min_width(200.0);
    ui.set_max_width(300.0);
    let kind = util::uri_kind(uri).unwrap_or("");
    if menu_item(ui, &palette, Some(Icon::Play), "Play") {
        app.actions.push(Action::PlayContext {
            uri: uri.to_string(),
            offset_uri: None,
            offset_index: None,
        });
    }
    if kind != "artist" && menu_item(ui, &palette, Some(Icon::Shuffle), "Shuffle play") {
        app.actions.push(Action::ShufflePlay(uri.to_string()));
    }
    if kind == "album" && menu_item(ui, &palette, Some(Icon::ListEnd), "Add to queue") {
        app.actions.push(Action::AddToQueue {
            uri: uri.to_string(),
            label: name.to_string(),
        });
    }
    let saved = app.is_saved(uri).unwrap_or(false);
    let (icon, text) = match (kind, saved) {
        ("artist", true) => (Icon::CircleX, "Unfollow"),
        ("artist", false) => (Icon::CirclePlus, "Follow"),
        (_, true) => (Icon::CircleX, "Remove from Your Library"),
        (_, false) => (Icon::CirclePlus, "Add to Your Library"),
    };
    if owned_playlist.is_none() && menu_item(ui, &palette, Some(icon), text) {
        app.actions.push(Action::ToggleSaved(uri.to_string()));
    }
    if let Some(playlist) = owned_playlist {
        if menu_item(ui, &palette, Some(Icon::Pencil), "Edit details") {
            app.actions.push(Action::ShowDialog(Dialog::EditPlaylist {
                id: playlist.id.clone(),
                name: playlist.name.clone(),
                description: playlist
                    .description
                    .clone()
                    .map(|d| util::strip_html(&d))
                    .unwrap_or_default(),
                public: playlist.public.unwrap_or(false),
            }));
        }
        if menu_item(ui, &palette, Some(Icon::Trash), "Delete") {
            app.actions
                .push(Action::ShowDialog(Dialog::ConfirmDeletePlaylist {
                    id: playlist.id.clone(),
                    name: playlist.name.clone(),
                    owned: true,
                }));
        }
    }
    link_menu_items(ui, app, uri, None);
}

/// Describes one row of a track table.
pub struct TrackRow<'a> {
    pub index: usize,
    pub number: Option<usize>,
    pub item: &'a PlayableItem,
    pub context: &'a RowContext,
    pub show_cover: bool,
    pub show_album: bool,
    pub added_at: Option<&'a str>,
    /// Who put the song here, on playlists made together.
    pub added_by: Option<&'a str>,
    pub show_added_by: bool,
    pub compact: bool,
    /// Vertical offset while rows part around the slot a dragged row
    /// would land in; 0.0 everywhere else.
    pub shift: f32,
    pub moves: Option<RowMove>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowMove {
    pub from: u32,
    pub up: Option<u32>,
    pub down: Option<u32>,
}

/// Column widths of the track table, computed from the available width.
struct Columns {
    number: f32,
    cover: f32,
    album: f32,
    added_by: f32,
    added: f32,
    heart: f32,
    duration: f32,
    more: f32,
}

fn columns(width: f32, row: &TrackRow<'_>) -> Columns {
    let extra_wide = width > 920.0;
    let wide = width > 760.0;
    let medium = width > 560.0;
    Columns {
        number: if row.compact { 0.0 } else { 44.0 },
        cover: if row.show_cover {
            if row.compact { 44.0 } else { 52.0 }
        } else {
            0.0
        },
        album: if row.show_album && medium {
            (width * 0.28).clamp(140.0, 360.0)
        } else {
            0.0
        },
        added_by: if row.show_added_by && extra_wide {
            130.0
        } else {
            0.0
        },
        added: if row.added_at.is_some() && wide {
            120.0
        } else {
            0.0
        },
        heart: if row.compact { 0.0 } else { 36.0 },
        duration: if row.compact { 44.0 } else { 56.0 },
        more: if row.compact { 0.0 } else { 36.0 },
    }
}

fn play_from_row(app: &mut App, row: &TrackRow<'_>) {
    let resume_ms = match row.item {
        PlayableItem::Episode(episode) => episode.resume_ms(),
        PlayableItem::Track(track) => {
            app.remember_track(track);
            None
        }
    };
    app.actions.push(Action::PlayFromRow {
        context: row.context.clone(),
        uri: row.item.uri().to_string(),
        index: row.index as u32,
        resume_ms,
    });
}

fn artist_links(
    ui: &mut Ui,
    app: &mut App,
    artists: &[ArtistRef],
    font: egui::FontId,
    color: Color32,
) {
    for (index, artist) in artists.iter().enumerate() {
        if index > 0 {
            theme::text(ui, ", ", font.clone(), color);
        }
        let response = theme::link(ui, artist.name.clone(), font.clone(), color);
        if response.clicked()
            && let Some(id) = artist.id.clone()
        {
            app.actions.push(Action::Open(Page::Artist(id)));
        }
    }
}

/// Draws a track row; pushes actions for what the user did.
pub fn track_row(ui: &mut Ui, app: &mut App, row: TrackRow<'_>) {
    draw_track_row(ui, app, row, None, true, None);
}

pub(super) fn queue_preview_row(ui: &mut Ui, app: &mut App, row: TrackRow<'_>, queue_index: usize) {
    let queued = app
        .alternate_queue_revision()
        .map(|revision| (revision, queue_index));
    draw_track_row(ui, app, row, None, true, queued);
}

pub(super) fn queue_track_row(
    ui: &mut Ui,
    app: &mut App,
    row: TrackRow<'_>,
    alternate_cover: Option<&str>,
) {
    let queued = match row.context {
        RowContext::AlternateQueue {
            revision,
            current: false,
        } => Some((*revision, row.index)),
        _ => None,
    };
    draw_track_row(ui, app, row, alternate_cover, false, queued);
}

fn draw_track_row(
    ui: &mut Ui,
    app: &mut App,
    row: TrackRow<'_>,
    alternate_cover: Option<&str>,
    show_subtitle: bool,
    queued: Option<(u64, usize)>,
) {
    let palette = app.palette;
    let row_height = if row.compact {
        theme::COMPACT_ROW_HEIGHT
    } else {
        theme::ROW_HEIGHT
    };
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(vec2(width, row_height), Sense::click_and_drag());
    let rect = rect.translate(vec2(0.0, row.shift));
    if !ui.is_rect_visible(rect) {
        return;
    }
    // Moving past the drag threshold puts the track in hand for the sidebar
    // to catch. egui tells clicks and drags apart by that threshold, so
    // single click, double click, and the context menu stay as they were.
    if row.item.is_track() && response.drag_started_by(egui::PointerButton::Primary) {
        // A drag that begins on an editable playlist's own row remembers
        // where, so that playlist's table can move the row while every
        // other target keeps treating the drop as a copy.
        let from = match row.context {
            RowContext::Context {
                editable_playlist: Some((id, _)),
                ..
            } => Some((id.clone(), row.index as u32)),
            _ => None,
        };
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragTrack {
                uri: row.item.uri().to_string(),
                title: row.item.name().to_string(),
                image: row.item.image(64).map(str::to_string),
                from,
            },
        );
    }
    let played_copy = app.row_is_played_copy(row.context, row.index, row.item.uri());
    let is_current = played_copy
        && app
            .current_track_uri_str()
            .is_some_and(|uri| uri == row.item.uri());
    let pending = played_copy && app.play_pending(row.item.uri());
    let playing = is_current && app.believed_playing();
    let hovered = ui.rect_contains_pointer(rect);
    let alternate_queue = matches!(row.context, RowContext::AlternateQueue { .. });
    let unavailable = !alternate_queue
        && matches!(row.item, PlayableItem::Track(track) if track.is_playable == Some(false) || track.is_local);
    if alternate_queue && hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    if hovered {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            palette
                .surface_hover
                .gamma_multiply(if palette.dark { 0.7 } else { 1.0 }),
        );
    }
    let queue_menu = (!show_subtitle).then_some(queued).flatten();
    let mut cols = columns(width, &row);
    if row.compact && queue_menu.is_some() {
        cols.more = 36.0;
    }
    let painter = ui.painter().clone();
    let mut x = rect.left() + 8.0;

    // Number / play.
    if cols.number > 0.0 {
        let cell = Rect::from_min_size(pos2(x, rect.top()), vec2(cols.number, row_height));
        if pending {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(cell)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            theme::spinner(&mut child, 16.0, palette.accent);
        } else if hovered && !unavailable {
            let icon = if playing {
                Icon::PauseFilled
            } else {
                Icon::PlayFilled
            };
            theme::paint_icon(ui, icon, cell, 14.0, palette.text);
        } else if playing {
            theme::paint_icon(ui, Icon::AudioLines, cell, 16.0, palette.accent);
        } else {
            let color = if is_current {
                palette.accent
            } else {
                palette.secondary
            };
            let label = row.number.unwrap_or(row.index + 1).to_string();
            painter.text(
                cell.center(),
                egui::Align2::CENTER_CENTER,
                label,
                theme::regular(14.0),
                color,
            );
        }
        x += cols.number;
    }
    // Cover.
    if cols.cover > 0.0 {
        let size = if row.compact { 36.0 } else { 40.0 };
        let cover_rect = Rect::from_center_size(
            pos2(x + size / 2.0 + 2.0, rect.center().y),
            Vec2::splat(size),
        );
        paint_cover(
            ui,
            &palette,
            row.item
                .image(64)
                .filter(|url| !url.is_empty())
                .or(alternate_cover),
            cover_rect,
            4.0,
            if row.item.is_track() {
                Icon::Music
            } else {
                Icon::Mic
            },
        );
        x += cols.cover;
    }
    let right_fixed = cols.heart + cols.duration + cols.more + 8.0;
    let text_right = rect.right() - right_fixed - cols.added - cols.added_by - cols.album;
    let title_rect = Rect::from_min_max(
        pos2(x, rect.top()),
        pos2((text_right - 12.0).max(x), rect.bottom()),
    );

    // Title and artists.
    let title_color = if unavailable {
        palette.dim
    } else if is_current {
        palette.accent
    } else {
        palette.text
    };
    let subtitle_color = if hovered {
        palette.text
    } else {
        palette.secondary
    };
    let title_layout = if show_subtitle {
        Layout::top_down(Align::LEFT)
    } else {
        Layout::left_to_right(Align::Center)
    };
    let mut child = ui.new_child(UiBuilder::new().max_rect(title_rect).layout(title_layout));
    // Loose vertically: the clip is there to stop a long title running into
    // the next column, not to cut a row that rounds up a pixel.
    child.set_clip_rect(title_rect.expand2(vec2(0.0, 4.0)).intersect(ui.clip_rect()));
    if show_subtitle {
        child.spacing_mut().item_spacing = vec2(6.0, 1.0);
        let (title_height, names_height) = ui.ctx().fonts_mut(|fonts| {
            (
                fonts.row_height(&theme::medium(14.5)),
                fonts.row_height(&theme::regular(12.5)),
            )
        });
        child.spacing_mut().interact_size.y = names_height;
        let block = title_height + 1.0 + names_height;
        let vertical_pad = ((row_height - block) / 2.0).max(4.0);
        child.add_space(vertical_pad);
        child.horizontal_top(|ui| {
            ui.set_max_width(title_rect.width());
            theme::text(ui, row.item.name(), theme::medium(14.5), title_color);
        });
        child.horizontal_top(|ui| {
            ui.set_max_width(title_rect.width());
            match row.item {
                PlayableItem::Track(track) => {
                    if track.explicit {
                        explicit_badge(ui, &palette);
                    }
                    artist_links(
                        ui,
                        app,
                        &track.artists,
                        theme::regular(12.5),
                        subtitle_color,
                    );
                }
                PlayableItem::Episode(episode) => {
                    let subtitle = episode
                        .show
                        .as_ref()
                        .map(|show| show.name.clone())
                        .unwrap_or_default();
                    let show_id = episode.show.as_ref().map(|show| show.id.clone());
                    let response = theme::link(ui, subtitle, theme::regular(12.5), subtitle_color);
                    if response.clicked()
                        && let Some(id) = show_id
                    {
                        app.actions.push(Action::Open(Page::Show(id)));
                    }
                }
            }
        });
    } else {
        theme::text(
            &mut child,
            row.item.name(),
            theme::medium(14.5),
            title_color,
        );
    }
    x = text_right;

    // Album.
    if cols.album > 0.0 {
        if let PlayableItem::Track(track) = row.item
            && let Some(album) = &track.album
        {
            let album_rect = Rect::from_min_max(
                pos2(x, rect.top()),
                pos2(x + cols.album - 12.0, rect.bottom()),
            );
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(album_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            child.set_clip_rect(album_rect.intersect(ui.clip_rect()));
            let response = theme::link(
                &mut child,
                album.name.clone(),
                theme::regular(13.0),
                subtitle_color,
            );
            if response.clicked() && !album.id.is_empty() {
                app.actions
                    .push(Action::Open(Page::Album(album.id.clone())));
            }
        }
        x += cols.album;
    }
    // Added by.
    if cols.added_by > 0.0 {
        if let Some(adder) = row.added_by {
            let cell = Rect::from_min_max(
                pos2(x, rect.top()),
                pos2(x + cols.added_by - 12.0, rect.bottom()),
            );
            let clipped = painter.with_clip_rect(cell.intersect(ui.clip_rect()));
            clipped.text(
                pos2(cell.left(), cell.center().y),
                egui::Align2::LEFT_CENTER,
                adder,
                theme::regular(13.0),
                palette.secondary,
            );
        }
        x += cols.added_by;
    }
    // Date added.
    if cols.added > 0.0 {
        // Spotify stamps the epoch on dates it never recorded; an empty
        // cell is truer than January 1970.
        if let Some(added) = row
            .added_at
            .filter(|added| !added.is_empty() && !added.starts_with("1970-01-01"))
        {
            let cell = Rect::from_min_size(pos2(x, rect.top()), vec2(cols.added, row_height));
            painter.text(
                pos2(cell.left(), cell.center().y),
                egui::Align2::LEFT_CENTER,
                util::format_added_at(added),
                theme::regular(13.0),
                palette.secondary,
            );
        }
        x += cols.added;
    }

    // Add to Liked Songs: a plus on hover, a filled check once saved.
    if cols.heart > 0.0 {
        let saved = app.is_saved(row.item.uri());
        let heart_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(cols.heart, row_height));
        if row.item.is_track() && (hovered || saved == Some(true)) {
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(heart_rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            liked_control(&mut child, app, row.item, 16.0, palette.secondary);
        }
        x += cols.heart;
    }

    // Duration.
    let duration_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(cols.duration, row_height));
    painter.text(
        pos2(duration_rect.right() - 6.0, duration_rect.center().y),
        egui::Align2::RIGHT_CENTER,
        util::format_duration_ms(row.item.duration_ms()),
        theme::regular(13.0),
        palette.secondary,
    );
    x += cols.duration;

    let draw_menu = |ui: &mut Ui, app: &mut App| {
        if let Some((revision, index)) = queue_menu
            && let Ok(index) = u32::try_from(index)
        {
            ui.set_min_width(220.0);
            ui.set_max_width(300.0);
            if menu_item(ui, &palette, Some(Icon::ListEnd), "Play next") {
                app.actions.push(Action::MoveQueueRowNext {
                    revision,
                    index,
                    uri: row.item.uri().to_string(),
                });
            }
            if menu_item(ui, &palette, Some(Icon::Minus), "Remove") {
                app.actions.push(Action::RemoveQueueRow {
                    revision,
                    index,
                    uri: row.item.uri().to_string(),
                });
            }
            menu_separator(ui, &palette);
        }
        let current = matches!(row.context, RowContext::AlternateQueue { revision, current: true }
            if app.alternate_queue_revision() == Some(*revision) && app.local.queue_revision == *revision);
        let recording = if current || queued.is_some() {
            app.playback_recording_url(row.item.uri(), queued)
        } else {
            None
        };
        item_menu_with_recording(ui, app, row.item, Some(row.context), row.moves, recording);
    };
    // More.
    // The row's menu stays alive while it is open: when the button existed
    // only on a hovered row, the pointer's trip to the menu could leave
    // the row and close it before anything was clicked.
    let menu_id = ui.scope_id().with(("row-menu", row.index));
    if cols.more > 0.0
        && (queue_menu.is_some() || hovered || egui::Popup::is_id_open(ui.ctx(), menu_id))
    {
        let more_rect = Rect::from_min_size(pos2(x, rect.top()), vec2(cols.more, row_height));
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(more_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        let more = theme::icon_button(
            &mut child,
            Icon::Ellipsis,
            18.0,
            palette.secondary,
            palette.text,
            "More",
        );
        egui::Popup::menu(&more)
            .id(menu_id)
            .frame(menu_frame(&palette))
            .show(|ui| draw_menu(ui, app));
    }

    // Row interactions.
    if alternate_queue {
        if response.clicked() && !response.double_clicked() && !response.triple_clicked() {
            if is_current {
                app.actions.push(Action::TogglePlay);
            } else {
                play_from_row(app, &row);
            }
        }
    } else if response.double_clicked() && !unavailable {
        play_from_row(app, &row);
    } else if response.clicked() && cols.number > 0.0 {
        let number_rect = Rect::from_min_size(
            pos2(rect.left() + 8.0, rect.top()),
            vec2(cols.number, row_height),
        );
        if response
            .interact_pointer_pos()
            .is_some_and(|pos| number_rect.contains(pos))
            && !unavailable
        {
            if is_current {
                app.actions.push(Action::TogglePlay);
            } else {
                play_from_row(app, &row);
            }
        }
    }
    egui::Popup::context_menu(&response)
        .frame(menu_frame(&palette))
        .show(|ui| draw_menu(ui, app));
}

/// The chip that rides the pointer while a song is being dragged.
pub fn drag_ghost(ctx: &egui::Context, palette: &Palette) {
    // A song and a sidebar row ride the pointer the same way.
    let chip = egui::DragAndDrop::payload::<DragTrack>(ctx)
        .map(|track| (track.title.clone(), track.image.clone()))
        .or_else(|| {
            egui::DragAndDrop::payload::<DragEntry>(ctx)
                .map(|entry| (entry.title.clone(), entry.image.clone()))
        });
    let Some((title, image)) = chip else {
        return;
    };
    // The payload lives through the release frame; the chip should not.
    if !ctx.input(|input| input.pointer.any_down()) {
        return;
    }
    let Some(pos) = ctx.pointer_latest_pos() else {
        return;
    };
    egui::Area::new(egui::Id::unique("drag-ghost"))
        .order(egui::Order::Tooltip)
        .interactable(false)
        .fixed_pos(pos + vec2(16.0, 6.0))
        .show(ctx, |ui| {
            ui.set_opacity(0.9);
            egui::Frame::new()
                .fill(palette.overlay)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(egui::Margin::symmetric(10, 6))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 4],
                    blur: 16,
                    spread: 0,
                    color: palette.shadow,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_max_width(280.0);
                        ui.spacing_mut().item_spacing.x = 8.0;
                        cover(ui, palette, image.as_deref(), 24.0, 4.0, Icon::Music);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&title)
                                    .font(theme::medium(13.0))
                                    .color(palette.text),
                            )
                            .truncate()
                            .selectable(false),
                        );
                    });
                });
        });
}

pub fn explicit_badge(ui: &mut Ui, palette: &Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(15.0, 15.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(2), palette.secondary);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "E",
        theme::bold(9.5),
        palette.window,
    );
}

/// The header row above a track table.
/// The column headings above a track table. Answers with the heading that
/// was clicked, so the table can sort by it.
#[expect(clippy::fn_params_excessive_bools)]
pub fn table_header(
    ui: &mut Ui,
    palette: &Palette,
    show_album: bool,
    show_added: bool,
    show_added_by: bool,
    show_cover: bool,
    sort: Option<crate::model::TableSort>,
) -> Option<crate::model::SortColumn> {
    use crate::model::SortColumn;
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
    let font = theme::regular(12.0);
    let color = palette.secondary;
    let mut clicked = None;
    let mut heading = |ui: &mut Ui, x: f32, text: &str, column: SortColumn| {
        let active = sort.filter(|sort| sort.column == column);
        let galley =
            ui.painter()
                .layout_no_wrap(text.to_string(), font.clone(), egui::Color32::PLACEHOLDER);
        let size = galley.size();
        let arrow_room = if active.is_some() { 13.0 } else { 0.0 };
        let top_left = pos2(x, rect.center().y - size.y / 2.0);
        let head =
            Rect::from_min_size(top_left, size + vec2(arrow_room, 0.0)).expand2(vec2(4.0, 8.0));
        let response = ui.interact(
            head,
            ui.scope_id().with(("table-header", text)),
            Sense::click(),
        );
        let color = if active.is_some() {
            palette.accent
        } else if response.hovered() {
            palette.text
        } else {
            color
        };
        ui.painter().galley(top_left, galley, color);
        if let Some(sort) = active {
            // Drawn, not typed: an arrow glyph relies on the loaded fonts
            // and rendered as a hollow box on some machines.
            let center = pos2(top_left.x + size.x + 8.0, rect.center().y);
            let (wing, tip) = if sort.ascending {
                (2.8, -3.2)
            } else {
                (-2.8, 3.2)
            };
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    center + vec2(-4.0, wing),
                    center + vec2(4.0, wing),
                    center + vec2(0.0, tip),
                ],
                color,
                egui::Stroke::NONE,
            ));
        }
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            clicked = Some(column);
        }
    };
    let mut number_clicked = false;
    let mut x = rect.left() + 8.0;
    {
        let number = Rect::from_center_size(pos2(x + 22.0, rect.center().y), vec2(30.0, 22.0));
        // With no sort chosen the list already plays its own order, and
        // the # says so: lit, arrow pointing down the list.
        let natural = sort.is_none();
        let active = sort.filter(|sort| sort.column == SortColumn::Index);
        let response = ui.interact(
            number,
            ui.scope_id().with("table-header-number"),
            Sense::click(),
        );
        let number_color = if natural || active.is_some() {
            palette.accent
        } else if response.hovered() {
            palette.text
        } else {
            color
        };
        ui.painter().text(
            number.center(),
            egui::Align2::CENTER_CENTER,
            "#",
            font.clone(),
            number_color,
        );
        if let Some(ascending) = active
            .map(|sort| sort.ascending)
            .or(natural.then_some(true))
        {
            let center = pos2(number.center().x + 12.0, rect.center().y);
            let (wing, tip) = if ascending { (2.8, -3.2) } else { (-2.8, 3.2) };
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    center + vec2(-4.0, wing),
                    center + vec2(4.0, wing),
                    center + vec2(0.0, tip),
                ],
                number_color,
                egui::Stroke::NONE,
            ));
        }
        if response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("The list's own order, reversed")
            .clicked()
        {
            number_clicked = true;
        }
    }
    x += 44.0;
    if show_cover {
        x += 52.0;
    }
    heading(ui, x, "TITLE", SortColumn::Title);
    let medium = width > 560.0;
    let wide = width > 760.0;
    let album_width = if show_album && medium {
        (width * 0.28).clamp(140.0, 360.0)
    } else {
        0.0
    };
    let added_width = if show_added && wide { 120.0 } else { 0.0 };
    let extra_wide = width > 920.0;
    let added_by_width = if show_added_by && extra_wide {
        130.0
    } else {
        0.0
    };
    let right_fixed = 36.0 + 56.0 + 36.0 + 8.0;
    let mut cx = rect.right() - right_fixed - added_width - added_by_width - album_width;
    if album_width > 0.0 {
        heading(ui, cx, "ALBUM", SortColumn::Album);
        cx += album_width;
    }
    if added_by_width > 0.0 {
        heading(ui, cx, "ADDED BY", SortColumn::AddedBy);
        cx += added_by_width;
    }
    if added_width > 0.0 {
        heading(ui, cx, "DATE ADDED", SortColumn::Added);
    }
    if number_clicked {
        clicked = Some(SortColumn::Index);
    }
    let clock = Rect::from_center_size(
        pos2(rect.right() - 36.0 - 56.0 / 2.0 - 6.0, rect.center().y),
        Vec2::splat(15.0),
    );
    let duration_active = sort.is_some_and(|sort| sort.column == SortColumn::Duration);
    let response = ui.interact(
        clock.expand(8.0),
        ui.scope_id().with("table-header-duration"),
        Sense::click(),
    );
    let clock_color = if duration_active {
        palette.accent
    } else if response.hovered() {
        palette.text
    } else {
        color
    };
    Icon::Clock.image(clock_color, 15.0).paint_at(ui, clock);
    if let Some(sort) = sort.filter(|sort| sort.column == SortColumn::Duration) {
        let center = pos2(clock.right() + 9.0, rect.center().y);
        let (wing, tip) = if sort.ascending {
            (2.8, -3.2)
        } else {
            (-2.8, 3.2)
        };
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                center + vec2(-4.0, wing),
                center + vec2(4.0, wing),
                center + vec2(0.0, tip),
            ],
            clock_color,
            egui::Stroke::NONE,
        ));
    }
    if response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Sort by duration")
        .clicked()
    {
        clicked = Some(SortColumn::Duration);
    }
    ui.painter().hline(
        rect.x_range().shrink(8.0),
        rect.bottom() - 0.5,
        Stroke::new(1.0, palette.outline),
    );
    ui.add_space(6.0);
    clicked
}

/// Lays out text limited to `max_rows` lines, ending with an ellipsis.
pub fn ellipsized(
    ui: &Ui,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
    max_rows: usize,
) -> std::sync::Arc<egui::Galley> {
    let display = crate::bidi::display_text(text);
    let halign = crate::bidi::halign_for(text);
    let mut job = egui::text::LayoutJob::simple(display.into_owned(), font, color, width);
    job.halign = halign;
    job.wrap.max_rows = max_rows;
    job.wrap.break_anywhere = false;
    job.wrap.overflow_character = Some('…');
    ui.painter().layout_job(job)
}

pub struct CardResponse {
    pub clicked: bool,
    pub play: bool,
    pub response: egui::Response,
}

/// A cover-and-title card for grids and shelves.
/// A cover card. `context` is what its play button plays; a card whose
/// context is playing shows pause instead, and toggles playback rather
/// than starting the context over.
const CARD_PAD: f32 = 12.0;
const CARD_TITLE_GAP: f32 = 10.0;
const CARD_SUBTITLE_GAP: f32 = 2.0;
const CARD_BOTTOM_PAD: f32 = 8.0;
const CARD_ART: f32 = CARD_WIDTH - 2.0 * CARD_PAD;

fn card_title_font() -> egui::FontId {
    theme::semibold(14.0)
}

fn card_subtitle_font() -> egui::FontId {
    theme::regular(12.5)
}

fn card_text_rows(ui: &mut Ui) -> (f32, f32) {
    ui.fonts_mut(|fonts| {
        (
            fonts.row_height(&card_title_font()),
            fonts.row_height(&card_subtitle_font()),
        )
    })
}

fn card_height(title_row: f32, subtitle_row: f32) -> f32 {
    CARD_PAD
        + CARD_ART
        + CARD_TITLE_GAP
        + title_row
        + CARD_SUBTITLE_GAP
        + 2.0 * subtitle_row
        + CARD_BOTTOM_PAD
}

pub fn card(
    ui: &mut Ui,
    app: &mut App,
    image: Option<&str>,
    title: &str,
    subtitle: &str,
    round: bool,
    context: Option<&str>,
) -> CardResponse {
    let palette = app.palette;
    let playable = context.is_some();
    let current = context.is_some_and(|uri| app.is_current_context(uri));
    let playing = current && app.believed_playing();
    let image_size = CARD_ART;
    let text_width = image_size;
    let title_font = card_title_font();
    let subtitle_font = card_subtitle_font();
    // Every card reserves the title row and two subtitle rows, whatever its
    // own subtitle needs: a two-line subtitle then sits inside the hover
    // background, and a shelf that mixes one- and two-line subtitles keeps
    // its covers on one line instead of centring cards of different heights.
    let (title_row, subtitle_row) = card_text_rows(ui);
    let height = card_height(title_row, subtitle_row);
    let (rect, response) = ui.allocate_exact_size(vec2(CARD_WIDTH, height), Sense::click());
    let mut play = false;
    if ui.is_rect_visible(rect) {
        let hovered = ui.rect_contains_pointer(rect);
        if hovered {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(theme::RADIUS),
                palette
                    .surface_hover
                    .gamma_multiply(if palette.dark { 0.8 } else { 1.0 }),
            );
        }
        let image_rect =
            Rect::from_min_size(rect.min + vec2(CARD_PAD, CARD_PAD), Vec2::splat(image_size));
        let radius = if round { image_size / 2.0 } else { 6.0 };
        paint_shadow(ui, &palette, image_rect, radius);
        paint_cover(
            ui,
            &palette,
            image,
            image_rect,
            radius,
            if round { Icon::User } else { Icon::Music },
        );
        let text_left = rect.left() + CARD_PAD;
        let title_galley = ellipsized(ui, title, title_font, palette.text, text_width, 1);
        let title_rect = Rect::from_min_size(
            pos2(text_left, image_rect.bottom() + CARD_TITLE_GAP),
            vec2(text_width, title_row),
        );
        let title_pos = match title_galley.job.halign {
            Align::RIGHT => pos2(title_rect.right(), title_rect.top()),
            Align::Center => pos2(title_rect.center().x, title_rect.top()),
            _ => title_rect.min,
        };
        ui.painter().galley(title_pos, title_galley, palette.text);
        let subtitle_galley = ellipsized(
            ui,
            subtitle,
            subtitle_font,
            palette.secondary,
            text_width,
            2,
        );
        let subtitle_rect = Rect::from_min_size(
            pos2(text_left, title_rect.bottom() + CARD_SUBTITLE_GAP),
            vec2(text_width, 2.0 * subtitle_row),
        );
        let subtitle_pos = match subtitle_galley.job.halign {
            Align::RIGHT => pos2(subtitle_rect.right(), subtitle_rect.top()),
            Align::Center => pos2(subtitle_rect.center().x, subtitle_rect.top()),
            _ => subtitle_rect.min,
        };
        ui.painter()
            .galley(subtitle_pos, subtitle_galley, palette.secondary);

        // The playing context keeps its button up, as Spotify's cards do.
        if playable && (hovered || playing) {
            let button_rect = Rect::from_center_size(
                pos2(image_rect.right() - 26.0, image_rect.bottom() - 26.0),
                Vec2::splat(44.0),
            );
            let mut child = ui.new_child(
                UiBuilder::new()
                    .max_rect(button_rect)
                    .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
            );
            let (icon, tooltip) = if playing {
                (Icon::PauseFilled, "Pause")
            } else {
                (Icon::PlayFilled, "Play")
            };
            play = theme::accent_button(&mut child, &palette, icon, 44.0, tooltip).clicked();
        }
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let clicked = response.clicked() && !play;
    if play && current {
        // Already on this context: pause it, or carry on with it.
        app.actions.push(Action::TogglePlay);
        play = false;
    }
    CardResponse {
        clicked,
        play,
        response,
    }
}

/// Right-click actions for a library card.
pub fn card_context_menu(app: &mut App, card: &CardResponse, uri: &str, name: &str) {
    egui::Popup::context_menu(&card.response)
        .frame(menu_frame(&app.palette))
        .show(|ui| context_menu_items(ui, app, uri, name, None));
}

/// A horizontal shelf of cards with a title.
pub fn shelf(
    ui: &mut Ui,
    palette: &Palette,
    id: &str,
    title: &str,
    add_contents: impl FnOnce(&mut Ui),
) {
    ui.add_space(8.0);
    theme::section_title(ui, palette, title);
    ui.add_space(4.0);
    shelf_body(ui, id, add_contents);
}

/// A shelf whose title row ends in a Show all link; `show_all` is set
/// when the link is clicked.
pub fn shelf_with_all(
    ui: &mut Ui,
    palette: &Palette,
    id: &str,
    title: &str,
    show_all: &mut bool,
    add_contents: impl FnOnce(&mut Ui),
) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        theme::section_title(ui, palette, title);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if theme::link(ui, "Show all", theme::semibold(13.0), palette.secondary).clicked() {
                *show_all = true;
            }
        });
    });
    ui.add_space(4.0);
    shelf_body(ui, id, add_contents);
}

fn shelf_body(ui: &mut Ui, id: &str, add_contents: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::horizontal()
        .id_salt(id)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = CARD_GAP / 2.0;
                add_contents(ui);
            });
        });
    ui.add_space(12.0);
}

/// A wrapping grid of cards.
pub fn grid(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(CARD_GAP / 2.0, CARD_GAP);
        add_contents(ui);
    });
}

fn skeleton_fill(palette: &Palette) -> egui::Color32 {
    palette
        .surface_hover
        .gamma_multiply(if palette.dark { 0.9 } else { 1.0 })
}

fn skeleton_share(index: usize, line: usize) -> f32 {
    const SHARES: [f32; 5] = [0.62, 0.48, 0.71, 0.55, 0.4];
    SHARES[(index * 2 + line) % SHARES.len()] * if line == 0 { 1.0 } else { 0.7 }
}

pub fn skeleton_rows(ui: &mut Ui, palette: &Palette, count: usize) {
    let fill = skeleton_fill(palette);
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), theme::ROW_HEIGHT * count as f32),
        Sense::hover(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Loading…"));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter_at(rect);
    for index in 0..count {
        let top = rect.top() + theme::ROW_HEIGHT * index as f32;
        let cover = Rect::from_min_size(
            pos2(rect.left() + 12.0, top + (theme::ROW_HEIGHT - 40.0) / 2.0),
            Vec2::splat(40.0),
        );
        painter.rect_filled(cover, CornerRadius::same(4), fill);
        let room = (rect.right() - cover.right() - 32.0).clamp(0.0, 420.0);
        for (line, (y, height)) in [(top + 18.0, 10.0), (top + 34.0, 8.0)]
            .into_iter()
            .enumerate()
        {
            let bar = Rect::from_min_size(
                pos2(cover.right() + 14.0, y),
                vec2(room * skeleton_share(index, line), height),
            );
            painter.rect_filled(bar, CornerRadius::same(4), fill);
        }
    }
}

pub fn skeleton_cards(ui: &mut Ui, palette: &Palette, count: usize, round: bool) {
    let fill = skeleton_fill(palette);
    let (title_row, subtitle_row) = card_text_rows(ui);
    let height = card_height(title_row, subtitle_row);
    for index in 0..count {
        let (rect, response) = ui.allocate_exact_size(vec2(CARD_WIDTH, height), Sense::hover());
        if index == 0 {
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Loading…"));
        }
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let painter = ui.painter();
        let art = Rect::from_min_size(rect.min + vec2(CARD_PAD, CARD_PAD), Vec2::splat(CARD_ART));
        let radius = if round { CARD_ART / 2.0 } else { 6.0 };
        painter.rect_filled(art, CornerRadius::same(radius as u8), fill);
        let title = Rect::from_min_size(
            pos2(art.left(), art.bottom() + CARD_TITLE_GAP + 2.0),
            vec2(CARD_ART * skeleton_share(index, 0), 12.0),
        );
        painter.rect_filled(title, CornerRadius::same(4), fill);
        let subtitle = Rect::from_min_size(
            pos2(art.left(), title.bottom() + 8.0),
            vec2(CARD_ART * skeleton_share(index, 1), 9.0),
        );
        painter.rect_filled(subtitle, CornerRadius::same(4), fill);
    }
}

pub fn loading_row(ui: &mut Ui, palette: &Palette) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        theme::spinner(ui, 18.0, palette.accent);
        theme::subtle(ui, palette, "Loading…");
    });
}

pub fn error_row(ui: &mut Ui, app: &mut App, message: &str, retry: Option<Page>) {
    let palette = app.palette;
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        theme::icon(ui, Icon::CircleAlert, 16.0, palette.danger);
        theme::text(ui, message, theme::regular(13.0), palette.secondary);
        if let Some(page) = retry
            && theme::soft_button(ui, &palette, Some(Icon::Refresh), "Retry", false).clicked()
        {
            app.actions.push(Action::Reload(page));
        }
    });
}

pub fn empty_state(ui: &mut Ui, palette: &Palette, icon: Icon, title: &str, body: &str) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        theme::icon(ui, icon, 40.0, palette.dim);
        ui.add_space(8.0);
        theme::text(ui, title, theme::semibold(16.0), palette.text);
        ui.add_space(2.0);
        theme::text(ui, body, theme::regular(13.5), palette.secondary);
    });
}

const SCROLL_STEP: f32 = 0.05;
const POINTS_PER_SCROLL_STEP: f32 = 50.0;

fn wheel_steps(ui: &Ui, id: egui::Id) -> f32 {
    let moved = ui.input(|input| {
        input.events.iter().fold(0.0, |sum, event| match event {
            egui::Event::MouseWheel { unit, delta, .. } => {
                sum + match unit {
                    egui::MouseWheelUnit::Line => delta.y,
                    egui::MouseWheelUnit::Point => delta.y / POINTS_PER_SCROLL_STEP,
                    egui::MouseWheelUnit::Page => delta.y / SCROLL_STEP,
                }
            }
            _ => sum,
        })
    });
    if moved == 0.0 {
        return 0.0;
    }
    let total = ui.data(|data| data.get_temp::<f32>(id).unwrap_or(0.0)) + moved;
    let steps = total.trunc();
    ui.data_mut(|data| data.insert_temp(id, total - steps));
    steps
}

pub enum SliderEvent {
    None,
    Dragging(f32),
    Committed(f32),
}

/// A thin horizontal slider whose handle appears on hover, for seeking and
/// volume. `value` is 0..=1.
pub fn thin_slider(
    ui: &mut Ui,
    palette: &Palette,
    id: egui::Id,
    value: f32,
    width: f32,
) -> SliderEvent {
    thin_slider_with_scroll(ui, palette, id, value, width, false)
}

/// A thin slider; when `scroll` is set, the wheel moves it in five-percent steps.
pub fn thin_slider_with_scroll(
    ui: &mut Ui,
    palette: &Palette,
    id: egui::Id,
    value: f32,
    width: f32,
    scroll: bool,
) -> SliderEvent {
    let (rect, response) = ui.allocate_exact_size(vec2(width, 16.0), Sense::click_and_drag());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let dragging_value = ui.data(|data| data.get_temp::<f32>(id));
    let pointer_value = response
        .interact_pointer_pos()
        .map(|pos| ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0));
    let mut event = SliderEvent::None;
    if scroll && response.hovered() && !response.dragged() {
        ui.input_mut(|input| input.smooth_scroll_delta.y = 0.0);
        let steps = wheel_steps(ui, id.with("wheel"));
        if steps != 0.0 {
            event = SliderEvent::Committed((value + steps * SCROLL_STEP).clamp(0.0, 1.0));
        }
    }
    if (response.is_pointer_button_down_on() || response.drag_started() || response.dragged())
        && let Some(v) = pointer_value
    {
        ui.data_mut(|data| data.insert_temp(id, v));
        event = SliderEvent::Dragging(v);
    }
    if response.drag_stopped() {
        let v = dragging_value.or(pointer_value).unwrap_or(value);
        ui.data_mut(|data| data.remove::<f32>(id));
        event = SliderEvent::Committed(v);
    } else if response.clicked()
        && let Some(v) = pointer_value
    {
        ui.data_mut(|data| data.remove::<f32>(id));
        event = SliderEvent::Committed(v);
    }
    let shown = match &event {
        SliderEvent::Dragging(v) => *v,
        SliderEvent::Committed(v) => *v,
        SliderEvent::None => dragging_value.unwrap_or(value),
    };
    if ui.is_rect_visible(rect) {
        let active = response.hovered() || response.dragged() || dragging_value.is_some();
        let bar = Rect::from_center_size(rect.center(), vec2(rect.width(), 4.0));
        let track_color = if palette.dark {
            Color32::from_white_alpha(50)
        } else {
            Color32::from_black_alpha(40)
        };
        ui.painter().rect_filled(bar, 2.0, track_color);
        let filled = Rect::from_min_max(
            bar.min,
            pos2(bar.left() + bar.width() * shown.clamp(0.0, 1.0), bar.max.y),
        );
        theme::paint_gradient(ui, palette.gradient(), filled, bar, 2.0);
        if active {
            ui.painter()
                .circle_filled(pos2(filled.right(), bar.center().y), 6.0, palette.text);
        }
    }
    event
}

/// A tab-like chip row: returns the newly selected index, if any.
pub fn chips<T: PartialEq + Copy>(
    ui: &mut Ui,
    palette: &Palette,
    options: &[(T, &str)],
    current: T,
) -> Option<T> {
    let mut selected = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (value, label) in options {
            if theme::soft_button(ui, palette, None, label, *value == current).clicked() {
                selected = Some(*value);
            }
        }
    });
    selected
}

/// A text field with a leading search icon.
pub fn search_field(
    ui: &mut Ui,
    palette: &Palette,
    id: egui::Id,
    text: &mut String,
    hint: &str,
    width: f32,
) -> egui::Response {
    let height = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let has_focus = ui.memory(|memory| memory.has_focus(id));
    let fill = if has_focus {
        palette.surface_hover
    } else {
        palette.surface
    };
    ui.painter().rect_filled(rect, height / 2.0, fill);
    if has_focus {
        ui.painter().rect_stroke(
            rect,
            height / 2.0,
            Stroke::new(1.5, palette.text.gamma_multiply(0.6)),
            egui::StrokeKind::Inside,
        );
    }
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(16.0));
    Icon::Search
        .image(palette.secondary, 16.0)
        .paint_at(ui, icon_rect);
    let field_rect = Rect::from_min_max(
        pos2(rect.left() + 34.0, rect.top() + 1.0),
        pos2(rect.right() - 30.0, rect.bottom() - 1.0),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(field_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let mut response = child.add(
        egui::TextEdit::singleline(text)
            .id(id)
            .hint_text(egui::RichText::new(hint).color(palette.dim))
            .font(theme::regular(14.0))
            .text_color(palette.text)
            .frame(egui::Frame::NONE)
            .desired_width(field_rect.width())
            .align(egui::Align2::LEFT_CENTER),
    );
    if !text.is_empty() {
        let clear_size = 15.0;
        let clear_rect = Rect::from_center_size(
            pos2(rect.right() - 17.0, rect.center().y),
            Vec2::splat(clear_size + theme::ICON_BUTTON_PAD),
        );
        let mut clear = ui.new_child(
            UiBuilder::new()
                .max_rect(clear_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        if theme::icon_button(
            &mut clear,
            Icon::X,
            clear_size,
            palette.secondary,
            palette.text,
            "Clear",
        )
        .clicked()
        {
            text.clear();
            ui.memory_mut(|memory| memory.request_focus(id));
            response.mark_changed();
        }
    }
    response
}

/// A toggle drawn as a switch.
pub fn switch(ui: &mut Ui, palette: &Palette, on: &mut bool) -> egui::Response {
    let size = vec2(40.0, 22.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool(response.id, *on);
        let fill = egui::lerp(
            egui::Rgba::from(palette.surface_active)..=egui::Rgba::from(palette.accent),
            t,
        );
        ui.painter()
            .rect_filled(rect, rect.height() / 2.0, Color32::from(fill));
        let knob_x = egui::lerp(rect.left() + 11.0..=rect.right() - 11.0, t);
        ui.painter()
            .circle_filled(pos2(knob_x, rect.center().y), 8.0, Color32::WHITE);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A labelled row in a settings section.
pub fn setting_row(
    ui: &mut Ui,
    palette: &Palette,
    label: &str,
    description: &str,
    control: impl FnOnce(&mut Ui),
) {
    const CONTROL_GAP: f32 = 16.0;
    const MIN_TEXT_WIDTH: f32 = 240.0;
    let text = |ui: &mut Ui| {
        theme::text(ui, label, theme::medium(14.0), palette.text);
        if !description.is_empty() {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(description)
                        .font(theme::regular(12.5))
                        .color(palette.secondary),
                )
                .wrap(),
            );
        }
    };
    let width_id = ui.scope_id().with(("setting-control-width", label));
    let remembered = ui.data(|data| data.get_temp::<f32>(width_id));
    let control_width = remembered.unwrap_or(0.0);
    let text_width =
        ui.available_width() - control_width - CONTROL_GAP - ui.spacing().item_spacing.x * 2.0;
    let measured = if text_width < MIN_TEXT_WIDTH {
        ui.vertical(|ui| {
            text(ui);
            ui.add_space(6.0);
            ui.horizontal(control).response.rect.width()
        })
        .inner
    } else {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(text_width);
                text(ui);
            });
            ui.add_space(CONTROL_GAP);
            ui.horizontal(control).response.rect.width()
        })
        .inner
    };
    if remembered.is_none_or(|width| (width - measured).abs() > 0.5) {
        ui.data_mut(|data| data.insert_temp(width_id, measured));
        ui.ctx().request_discard("setting row control width");
    }
    ui.add_space(10.0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppOptions;
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    fn with_app(name: &str, check: impl FnOnce(&mut App)) {
        let root =
            std::env::temp_dir().join(format!("oxidify-widgets-{name}-{}", std::process::id()));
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
        check(&mut app);
        app.backend.shutdown();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn picker_rows_follow_the_recents_and_mark_the_pinned() {
        with_app("picker-order", |app| {
            app.recent_contexts = vec![
                "spotify:playlist:pl3".into(),
                "spotify:playlist:pl0".into(),
                "spotify:playlist:pl1".into(),
            ];
            app.settings.pinned_contexts = vec!["spotify:playlist:pl1".into()];
            let rows = picker_rows(app, "spotify:track:t0");
            assert!(rows[0].liked);
            let keys: Vec<&str> = rows[1..].iter().map(|row| row.key.as_str()).collect();
            // Recently played first (Spotify's own pl0 is not offered),
            // then the rest in the library's order.
            assert_eq!(&keys[..2], ["pl3", "pl1"]);
            assert_eq!(&keys[2..5], ["pl2", "pl5", "pl6"]);
            assert!(!keys.contains(&"pl0") && !keys.contains(&"pl4"));
            let pinned: Vec<&str> = rows
                .iter()
                .filter(|row| row.pinned)
                .map(|row| row.key.as_str())
                .collect();
            assert_eq!(pinned, ["pl1"]);
        });
    }

    fn painted_text(shape: &egui::Shape, text: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Text(shape) => text.push((
                shape.galley.text().to_string(),
                shape.galley.rect.translate(shape.pos.to_vec2()),
            )),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    painted_text(shape, text);
                }
            }
            _ => {}
        }
    }

    fn menu_frame_for_test(
        ctx: &egui::Context,
        app: &mut App,
        item: &PlayableItem,
        context: Option<&RowContext>,
        nested: bool,
        events: Vec<egui::Event>,
    ) -> (Rect, Vec<(String, Rect)>) {
        let mut root = Rect::NOTHING;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1000.0, 800.0))),
                events,
                ..Default::default()
            },
            |ui| {
                if nested {
                    root = ui
                        .menu_button("Track menu", |ui| {
                            item_menu(
                                ui,
                                app,
                                item,
                                context,
                                Some(RowMove {
                                    from: 2,
                                    up: Some(1),
                                    down: Some(4),
                                }),
                            );
                        })
                        .response
                        .rect;
                } else {
                    item_menu(
                        ui,
                        app,
                        item,
                        context,
                        Some(RowMove {
                            from: 2,
                            up: Some(1),
                            down: Some(4),
                        }),
                    );
                }
            },
        );
        let mut painted = Vec::new();
        for shape in &output.shapes {
            painted_text(&shape.shape, &mut painted);
        }
        output.textures_delta.clear();
        (root, painted)
    }

    fn click(pos: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn playlist_view_menu_can_remove_but_cannot_move_by_display_index() {
        with_app("view-menu", |app| {
            let item = PlayableItem::Track(app.track_cache["trk0"].clone());
            for editable in [false, true] {
                let ctx = egui::Context::default();
                theme::install(&ctx);
                let context = RowContext::View {
                    uris: std::sync::Arc::from([item.uri().to_string()]),
                    context_uri: "spotify:playlist:pl1".into(),
                    editable_playlist: editable.then(|| ("pl1".into(), None)),
                };
                let (_, painted) =
                    menu_frame_for_test(&ctx, app, &item, Some(&context), false, vec![]);
                assert!(
                    !painted
                        .iter()
                        .any(|(text, _)| text == "Move up" || text == "Move down")
                );
                let remove = painted
                    .iter()
                    .find(|(text, _)| text == "Remove from this playlist");
                assert_eq!(remove.is_some(), editable);
                if let Some((_, rect)) = remove {
                    for pressed in [true, false] {
                        menu_frame_for_test(
                            &ctx,
                            app,
                            &item,
                            Some(&context),
                            false,
                            click(rect.center(), pressed),
                        );
                    }
                    assert!(matches!(app.actions.as_slice(),
                        [Action::RemoveFromPlaylist { playlist_id, uris }]
                        if playlist_id == "pl1" && uris == &["spotify:track:trk0"]));
                    app.actions.clear();
                }
            }
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let context = RowContext::Context {
                uri: "spotify:playlist:pl1".into(),
                editable_playlist: Some(("pl1".into(), None)),
            };
            let (_, painted) = menu_frame_for_test(&ctx, app, &item, Some(&context), false, vec![]);
            assert!(painted.iter().any(|(text, _)| text == "Move up"));
            assert!(painted.iter().any(|(text, _)| text == "Move down"));
        });
    }

    #[test]
    fn playlist_filter_click_stays_open_and_clearing_restores_its_height() {
        with_app("picker", |app| {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let item = PlayableItem::Track(app.track_cache["trk0"].clone());
            let frame =
                |app: &mut App, events| menu_frame_for_test(&ctx, app, &item, None, true, events);
            let (root, _) = frame(app, vec![]);
            for pressed in [true, false] {
                frame(app, click(root.center(), pressed));
            }
            frame(app, vec![]);
            let (_, painted) = frame(app, vec![]);
            let add = painted
                .iter()
                .find(|(text, _)| text == "Add to playlist")
                .unwrap()
                .1
                .center();
            for pressed in [true, false] {
                frame(app, click(add, pressed));
            }
            frame(app, vec![]);
            let (_, painted) = frame(app, vec![]);
            let field_rect = painted
                .iter()
                .find(|(text, _)| text == "Find a playlist")
                .expect("the playlist filter is visible")
                .1;
            let height = || {
                let layer = ctx
                    .layer_id_at(field_rect.center())
                    .expect("the submenu layer");
                ctx.memory(|memory| memory.area_rect(layer.id))
                    .expect("the submenu area")
                    .height()
            };
            let full_height = height();
            for pressed in [true, false] {
                frame(app, click(field_rect.center(), pressed));
            }
            let (_, painted) = frame(app, vec![]);
            assert!(egui::Popup::is_any_open(&ctx));
            assert!(
                ctx.text_edit_focused(),
                "clicking the filter gives it text focus"
            );
            assert!(painted.iter().any(|(text, _)| text == "Sunday morning"));
            frame(app, vec![egui::Event::Text("night".into())]);
            frame(app, vec![]);
            assert!(
                height() < full_height,
                "filtering shrinks the playlist menu"
            );
            for _ in 0..5 {
                frame(
                    app,
                    vec![egui::Event::Key {
                        key: egui::Key::Backspace,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            frame(app, vec![]);
            let (_, painted) = frame(app, vec![]);
            assert_eq!(
                height(),
                full_height,
                "clearing restores the full list height"
            );
            let playlist = painted
                .iter()
                .find(|(text, _)| text == "Sunday morning")
                .unwrap()
                .1
                .center();
            for pressed in [true, false] {
                frame(app, click(playlist, pressed));
            }
            let (_, painted) = frame(app, vec![]);
            assert!(
                egui::Popup::is_any_open(&ctx),
                "ticking a row keeps the sheet open until Done"
            );
            assert!(app.actions.is_empty());
            let done = painted
                .iter()
                .find(|(text, _)| text == "Done")
                .expect("a change offers Done")
                .1
                .center();
            for pressed in [true, false] {
                frame(app, click(done, pressed));
            }
            frame(app, vec![]);
            assert!(!egui::Popup::is_any_open(&ctx));
            assert!(
                matches!(
                    app.actions.as_slice(),
                    [Action::AddToPlaylist { playlist_name, confirmed: true, .. }]
                        if playlist_name == "Sunday morning"
                ),
                "Done adds the song, got {:?}",
                app.actions
            );
        });
    }

    /// The liked control has two presses: the plus saves the song, and the
    /// check that replaces it opens the menu of places the song can go,
    /// rather than quietly taking it out of Liked Songs.
    #[test]
    fn the_liked_control_saves_first_and_offers_the_menu_once_saved() {
        with_app("liked-control", |app| {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let item = PlayableItem::Track(Track {
                id: Some("isolated".into()),
                name: "Isolated".into(),
                uri: "spotify:track:isolated".into(),
                ..Track::default()
            });
            let frame = |app: &mut App, events: Vec<egui::Event>| {
                app.actions.clear();
                let mut rect = Rect::NOTHING;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(900.0, 700.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        ui.add_space(40.0);
                        ui.horizontal(|ui| {
                            ui.add_space(40.0);
                            let before = ui.cursor().min;
                            liked_control(ui, app, &item, 16.0, egui::Color32::GRAY);
                            rect = Rect::from_min_size(before, vec2(28.0, 28.0));
                        });
                    },
                );
                let mut painted = Vec::new();
                for shape in &output.shapes {
                    painted_text(&shape.shape, &mut painted);
                }
                output.textures_delta.clear();
                (rect, painted)
            };
            app.saved.insert("spotify:track:isolated".into(), false);
            let (rect, _) = frame(app, vec![]);
            let center = rect.center();
            for pressed in [true, false] {
                frame(app, click(center, pressed));
            }
            assert!(
                matches!(app.actions.as_slice(), [Action::ToggleSaved(uri)] if uri == "spotify:track:isolated"),
                "the first press saves the song, got {:?}",
                app.actions
            );
            assert!(!egui::Popup::is_any_open(&ctx));

            app.saved.insert("spotify:track:isolated".into(), true);
            frame(app, vec![]);
            for pressed in [true, false] {
                frame(app, click(center, pressed));
            }
            let (_, painted) = frame(app, vec![]);
            assert!(
                app.actions.is_empty(),
                "the second press must open the menu, not toggle, got {:?}",
                app.actions
            );
            assert!(egui::Popup::is_any_open(&ctx), "the menu did not open");
            assert!(
                painted.iter().any(|(text, _)| text == "Liked Songs"),
                "the sheet lists Liked Songs as a row that can be unticked"
            );
            assert!(painted.iter().any(|(text, _)| text == "Saved in"));
            assert!(painted.iter().any(|(text, _)| text == "Sunday morning"));
            assert!(painted.iter().any(|(text, _)| text == "Cancel"));
        });
    }

    /// Done applies only what changed: unticking Liked Songs unlikes,
    /// ticking a playlist adds without asking again, unticking one that
    /// holds the song removes it, and a row toggled back does nothing.
    #[test]
    fn the_sheet_s_done_turns_its_choices_into_actions() {
        let row = |key: &str, liked: bool, holds: bool| PickerRow {
            key: key.into(),
            name: key.to_uppercase(),
            subtitle: String::new(),
            image: None,
            liked,
            pinned: false,
            holds,
        };
        let rows = vec![
            row("liked", true, true),
            row("p1", false, true),
            row("p2", false, false),
            row("p3", false, false),
        ];
        let pending: std::collections::HashMap<String, bool> = [
            ("liked".to_string(), false),
            ("p1".to_string(), false),
            ("p2".to_string(), true),
            ("p3".to_string(), false),
        ]
        .into_iter()
        .collect();
        let actions = picker_actions("spotify:track:t", &rows, &pending);
        assert_eq!(actions.len(), 3);
        assert!(matches!(&actions[0], Action::ToggleSaved(uri) if uri == "spotify:track:t"));
        assert!(matches!(
            &actions[1],
            Action::RemoveFromPlaylist { playlist_id, uris }
                if playlist_id == "p1" && uris == &vec!["spotify:track:t".to_string()]
        ));
        assert!(matches!(
            &actions[2],
            Action::AddToPlaylist { playlist_id, confirmed: true, .. } if playlist_id == "p2"
        ));
    }

    #[test]
    fn episode_rows_preserve_the_resume_position_and_track_rows_keep_their_context() {
        with_app("row-play", |app| {
            let context = RowContext::View {
                uris: std::sync::Arc::from([
                    "spotify:track:before".into(),
                    "spotify:episode:episode".into(),
                    "spotify:track:after".into(),
                ]),
                context_uri: "spotify:playlist:mixed".into(),
                editable_playlist: Some(("mixed".into(), None)),
            };
            let episode = PlayableItem::Episode(crate::api::models::Episode {
                uri: "spotify:episode:episode".into(),
                duration_ms: 100_000,
                resume_point: Some(crate::api::models::ResumePoint {
                    fully_played: false,
                    resume_position_ms: 42_000,
                }),
                ..Default::default()
            });
            let row = |item| TrackRow {
                item,
                context: &context,
                index: 1,
                number: None,
                show_cover: false,
                show_album: false,
                added_at: None,
                added_by: None,
                show_added_by: false,
                compact: false,
                shift: 0.0,
                moves: None,
            };
            play_from_row(app, &row(&episode));
            assert!(
                matches!(app.actions.as_slice(), [Action::PlayFromRow { uri, index: 1, resume_ms: Some(42_000), context: actual }] if uri == "spotify:episode:episode" && actual == &context)
            );
            app.actions.clear();
            let track = PlayableItem::Track(app.track_cache["trk0"].clone());
            play_from_row(app, &row(&track));
            assert!(
                matches!(app.actions.as_slice(), [Action::PlayFromRow { uri, index: 1, resume_ms: None, context: actual }] if uri == "spotify:track:trk0" && actual == &context)
            );
        });
    }
}
