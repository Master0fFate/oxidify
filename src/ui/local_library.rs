use crate::app::App;
use crate::model::{Action, Page};
use crate::theme::{self, Icon};

use super::widgets;

pub(super) fn import_button(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let response =
        theme::soft_button(ui, &palette, None, "Import", false).on_hover_text("Import a playlist");
    egui::Popup::menu(&response)
        .frame(widgets::menu_frame(&palette))
        .show(|ui| {
            ui.set_min_width(188.0);
            if widgets::menu_item(ui, &palette, None, "From Spotify") {
                app.actions.push(Action::OpenSpotifyPlaylistPicker);
            }
            if widgets::menu_item(ui, &palette, None, "From a Spotify data export") {
                super::local_playlists::open_spotify_export(ui.ctx());
            }
            if widgets::menu_item(ui, &palette, None, "Paste track list") {
                super::local_playlists::open_paste(ui.ctx());
            }
        });
}

pub(super) fn home(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    ui.add_space(14.0);
    theme::section_title(ui, &palette, "Home");
    if app.settings.local_playlists.is_empty() {
        ui.add_space(14.0);
        theme::text(
            ui,
            "Bring your playlists to Oxidify",
            theme::semibold(18.0),
            palette.text,
        );
        theme::subtle(
            ui,
            &palette,
            "Imported playlists are saved in Your Library on this device.",
        );
        import_button(app, ui);
    } else {
        show_playlists(app, ui, "");
    }
}

pub(super) fn search(app: &mut App, ui: &mut egui::Ui) {
    let needle = app.search.query.trim().to_lowercase();
    ui.add_space(14.0);
    if app.settings.local_playlists.is_empty() {
        widgets::empty_state(
            ui,
            &app.palette,
            Icon::Search,
            "No playlists yet",
            "Import a playlist to search for it here.",
        );
        return;
    }
    show_playlists(app, ui, &needle);
}

fn show_playlists(app: &mut App, ui: &mut egui::Ui, needle: &str) {
    let palette = app.palette;
    let lists: Vec<_> = app
        .settings
        .local_playlists
        .iter()
        .rev()
        .filter(|list| needle.is_empty() || list.name.to_lowercase().contains(needle))
        .map(|list| (list.id, list.name.clone(), list.cover_url()))
        .collect();
    if lists.is_empty() {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Search,
            "No playlists found",
            "Try a different playlist name.",
        );
        return;
    }
    ui.add_space(12.0);
    theme::section_title(ui, &palette, "Your playlists");
    widgets::grid(ui, |ui| {
        for (id, name, image) in lists {
            let card = widgets::card(ui, app, image.as_deref(), &name, "Imported", false, None);
            if card.clicked {
                app.actions.push(Action::Open(Page::ImportedPlaylist(id)));
            }
        }
    });
}

pub(super) fn unavailable(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    ui.add_space(16.0);
    theme::section_title(ui, &palette, "Spotify library");
    theme::subtle(
        ui,
        &palette,
        "Connect Spotify to browse this part of your library. Imported playlists are available here without signing in.",
    );
    if theme::pill_button(ui, &palette, "Connect Spotify", false).clicked() {
        app.actions.push(Action::ShowSignIn);
    }
}
