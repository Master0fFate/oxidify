use crate::app::App;
use crate::model::{Action, Page};
use crate::theme::{self, Icon};

use super::widgets;

fn spotify_import_label(app: &App) -> &'static str {
    if app.offline {
        "Spotify import offline"
    } else if app.is_connected() && app.user_id().is_some() {
        "Import using developer app"
    } else {
        "Connect developer app to import"
    }
}

pub(super) fn import_button(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let label = "Import playlists";
    let label_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), theme::medium(13.0), palette.text)
        .size()
        .x;
    let response = if ui.available_width() >= label_width + 24.0 {
        theme::soft_button(ui, &palette, None, label, false).on_hover_text(label)
    } else {
        theme::icon_button(
            ui,
            Icon::ListPlus,
            18.0,
            palette.secondary,
            palette.text,
            label,
        )
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    import_menu(app, &response);
}

fn import_menu(app: &mut App, response: &egui::Response) {
    let palette = app.palette;
    egui::Popup::menu(response)
        .frame(widgets::menu_frame(&palette))
        .show(|ui| {
            ui.set_width(244.0);
            if widgets::menu_item_enabled(
                ui,
                &palette,
                None,
                spotify_import_label(app),
                !app.offline,
            ) {
                app.actions.push(Action::OpenSpotifyPlaylistPicker);
            }
            if widgets::menu_item_enabled(
                ui,
                &palette,
                None,
                "Import with Spotify web sign-in",
                !app.offline,
            ) {
                app.actions.push(Action::OpenSpotifyWebPlaylistPicker);
            }
            if widgets::menu_item_enabled(
                ui,
                &palette,
                None,
                "From a Spotify export file",
                !app.offline,
            ) {
                app.actions.push(Action::ChooseSpotifyExportFile);
            }
            if widgets::menu_item(ui, &palette, None, "Paste Spotify export data") {
                super::local_playlists::open_spotify_export(ui.ctx());
            }
            if widgets::menu_item(ui, &palette, None, "Paste track list or playlist links") {
                super::local_playlists::open_library_paste(ui.ctx());
            }
            if widgets::menu_item_enabled(
                ui,
                &palette,
                None,
                "Import a YouTube playlist",
                !app.offline,
            ) {
                super::local_playlists::open_youtube_import(ui.ctx());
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
            "Import and play here",
            theme::semibold(18.0),
            palette.text,
        );
        wrapped(
            ui,
            &palette,
            "Paste a track list with titles and artists or import a public or unlisted YouTube playlist. Neither needs a Spotify account or Client ID.",
        );
        wrapped(
            ui,
            &palette,
            "Playback uses third-party recordings, not Spotify audio. Matches may be unavailable or need review. Playlists are saved on this device.",
        );
        ui.horizontal_wrapped(|ui| {
            if theme::pill_button(ui, &palette, "Paste track list", true).clicked() {
                super::local_playlists::open_library_paste(ui.ctx());
            }
            if ui
                .add_enabled_ui(!app.offline, |ui| {
                    theme::pill_button(ui, &palette, "Import a YouTube playlist", false)
                })
                .inner
                .clicked()
            {
                super::local_playlists::open_youtube_import(ui.ctx());
            }
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            import_button(app, ui);
            if ui
                .add_enabled_ui(!app.offline, |ui| {
                    theme::pill_button(ui, &palette, "Spotify web import", false)
                })
                .inner
                .clicked()
            {
                app.actions.push(Action::OpenSpotifyWebPlaylistPicker);
            }
        });
        ui.add_space(14.0);
        theme::text(ui, "Connect Spotify", theme::semibold(18.0), palette.text);
        wrapped(
            ui,
            &palette,
            "Connect a Spotify developer app to browse your Spotify library. Spotify Connect playback requires confirmed Premium.",
        );
        if theme::pill_button(ui, &palette, "Connect Spotify", false).clicked() {
            app.actions.push(Action::ShowSignIn);
        }
    } else {
        show_playlists(app, ui, "");
    }
}

fn wrapped(ui: &mut egui::Ui, palette: &theme::Palette, text: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(text)
                .font(theme::regular(13.0))
                .color(palette.secondary),
        )
        .wrap(),
    );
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
