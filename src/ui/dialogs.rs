//! Modal dialogs: playlist details, confirmations, shortcuts.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Stroke};

use crate::app::App;
use crate::model::{Action, Dialog};
use crate::theme;

use super::widgets;

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(dialog) = app.dialog.clone() else {
        return;
    };
    if let Dialog::CoverArt { url, shown, title } = &dialog {
        cover_art(app, ctx, url, shown.as_deref(), title);
        return;
    }
    let confirming_refresh = matches!(dialog, Dialog::ConfirmRefreshLocalPlaylist { .. });
    let palette = app.palette;
    let frame = Frame::new()
        .fill(palette.overlay)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 4))
        .inner_margin(Margin::same(24))
        .shadow(egui::epaint::Shadow {
            offset: [0, 10],
            blur: 40,
            spread: 0,
            color: palette.shadow,
        });
    let response = egui::Modal::new(egui::Id::unique("dialog"))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(if palette.dark { 150 } else { 80 }))
        .show(ctx, |ui| {
            ui.set_width(if dialog == Dialog::Jump { 600.0 } else { 420.0 });
            match dialog {
                Dialog::CoverArt { .. } => {}
                Dialog::Jump => super::jump::show(app, ui),
                Dialog::CreatePlaylist { .. } => create_playlist(app, ui),
                Dialog::EditPlaylist { .. } => edit_playlist(app, ui),
                Dialog::ConfirmAddToPlaylist {
                    playlist_id,
                    playlist_name,
                    uris,
                    title,
                    position,
                } => {
                    theme::text(ui, "Already in this playlist", theme::bold(20.0), palette.text);
                    ui.add_space(8.0);
                    let body = format!(
                        "“{title}” is already in “{playlist_name}”. Add it anyway?"
                    );
                    ui.add(egui::Label::new(egui::RichText::new(body).font(theme::regular(14.0)).color(palette.secondary)).wrap());
                    ui.add_space(20.0);
                    buttons(ui, |ui| {
                        if theme::pill_button(ui, &palette, "Add anyway", true).clicked() {
                            app.actions.push(Action::AddToPlaylist {
                                playlist_id,
                                playlist_name,
                                uris,
                                position,
                                confirmed: true,
                            });
                        }
                        if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                            app.actions.push(Action::CloseDialog);
                        }
                    });
                }
                Dialog::ConfirmDeletePlaylist { id, name, owned } => {
                    theme::text(ui, if owned { "Delete playlist?" } else { "Remove from Your Library?" }, theme::bold(20.0), palette.text);
                    ui.add_space(8.0);
                    let body = if owned {
                        format!("This will delete “{name}” from Your Library. Spotify keeps deleted playlists recoverable for 90 days.")
                    } else {
                        format!("“{name}” will no longer appear in Your Library.")
                    };
                    ui.add(egui::Label::new(egui::RichText::new(body).font(theme::regular(14.0)).color(palette.secondary)).wrap());
                    ui.add_space(20.0);
                    buttons(ui, |ui| {
                        if theme::pill_button(ui, &palette, if owned { "Delete" } else { "Remove" }, true).clicked() {
                            app.actions.push(Action::DeletePlaylist(id.clone()));
                        }
                        if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                            app.actions.push(Action::CloseDialog);
                        }
                    });
                }
                Dialog::ConfirmRefreshLocalPlaylist { name, .. } => {
                    theme::text(ui, "Replace local playlist?", theme::bold(20.0), palette.text);
                    ui.add_space(8.0);
                    let body = format!("Refreshing “{name}” replaces its local song list with the current Spotify version and may update its name. Local-only songs will be removed, and local removals or changes to song order will be undone. This won’t change the playlist on Spotify.");
                    ui.add(egui::Label::new(egui::RichText::new(body).font(theme::regular(14.0)).color(palette.secondary)).wrap());
                    ui.add_space(20.0);
                    buttons(ui, |ui| {
                        if theme::pill_button(ui, &palette, "Replace from Spotify", true).clicked() {
                            app.actions.push(Action::ConfirmRefreshLocalPlaylist);
                        }
                        if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                            app.actions.push(Action::CloseDialog);
                        }
                    });
                }
                Dialog::ConfirmRemoveLocalPlaylist { id, name } => {
                    theme::text(ui, "Remove imported playlist?", theme::bold(20.0), palette.text);
                    ui.add_space(8.0);
                    let body = format!("This removes the imported copy of “{name}” from this device. It won’t delete any playlist on Spotify.");
                    ui.add(egui::Label::new(egui::RichText::new(body).font(theme::regular(14.0)).color(palette.secondary)).wrap());
                    ui.add_space(20.0);
                    buttons(ui, |ui| {
                        if theme::pill_button(ui, &palette, "Remove", true).clicked() {
                            app.actions.push(Action::CloseDialog);
                            app.actions.push(Action::RemoveLocalPlaylist(id));
                        }
                        if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                            app.actions.push(Action::CloseDialog);
                        }
                    });
                }
                Dialog::Shortcuts => {
                    theme::text(ui, "Keyboard shortcuts", theme::bold(20.0), palette.text);
                    ui.add_space(12.0);
                    // `theme::text` truncates, which in a grid makes each cell
                    // claim almost no width and turns "Ctrl+Shift+A" into
                    // "Ctrl…". A shortcut is unusable when abbreviated, so
                    // these cells are sized to their content.
                    let cell = |ui: &mut egui::Ui, text: &str, font: egui::FontId, color| {
                        ui.add(
                            egui::Label::new(egui::RichText::new(text).font(font).color(color))
                                .extend()
                                .selectable(false),
                        );
                    };
                    egui::Grid::new("shortcuts")
                        .num_columns(2)
                        .spacing([24.0, 8.0])
                        .show(ui, |ui| {
                            for (keys, description) in super::keys::shortcuts() {
                                cell(ui, &keys, theme::semibold(13.0), palette.text);
                                cell(ui, description, theme::regular(13.5), palette.secondary);
                                ui.end_row();
                            }
                        });
                    ui.add_space(16.0);
                    buttons(ui, |ui| {
                        if theme::pill_button(ui, &palette, "Done", true).clicked() {
                            app.actions.push(Action::CloseDialog);
                        }
                    });
                }
            }
        });
    if response.should_close()
        || (confirming_refresh
            && !response.is_top_modal
            && !response.any_popup_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)))
    {
        app.actions.push(Action::CloseDialog);
    }
}

fn cover_art(app: &mut App, ctx: &egui::Context, url: &str, shown: Option<&str>, title: &str) {
    let palette = app.palette;
    let side = cover_art_side(ctx.content_rect().size());
    let response = egui::Modal::new(egui::Id::unique("cover-art"))
        .frame(Frame::new().shadow(egui::epaint::Shadow {
            offset: [0, 10],
            blur: 40,
            spread: 0,
            color: palette.shadow,
        }))
        .backdrop_color(egui::Color32::from_black_alpha(if palette.dark {
            190
        } else {
            150
        }))
        .show(ctx, |ui| {
            let (rect, cover) =
                ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::click());
            cover.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, title));
            widgets::paint_cover_from(
                ui,
                &palette,
                &[Some(url), shown],
                rect,
                8.0,
                theme::Icon::Music,
            );
            cover.clicked()
        });
    if response.inner || response.should_close() {
        app.actions.push(Action::CloseDialog);
    }
}

fn cover_art_side(window: egui::Vec2) -> f32 {
    (window.x.min(window.y) - 96.0).clamp(120.0, 640.0)
}

fn buttons(ui: &mut egui::Ui, add_buttons: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
        Layout::right_to_left(Align::Center),
        add_buttons,
    );
}

fn text_field(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    id: &str,
    text: &mut String,
    hint: &str,
    focus: bool,
) -> egui::Response {
    let response = Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::singleline(text)
                    .id(egui::Id::unique(id))
                    .hint_text(egui::RichText::new(hint).color(palette.dim))
                    .font(theme::regular(14.0))
                    .frame(egui::Frame::NONE)
                    .desired_width(f32::INFINITY),
            )
        })
        .inner;
    if focus && ui.memory(|memory| memory.focused().is_none()) {
        response.request_focus();
    }
    response
}

fn create_playlist(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let busy = app.playlist_busy;
    let Some(Dialog::CreatePlaylist {
        name,
        public,
        add_uris,
    }) = &mut app.dialog
    else {
        return;
    };
    theme::text(ui, "New playlist", theme::bold(20.0), palette.text);
    ui.add_space(12.0);
    theme::text(ui, "Name", theme::medium(13.0), palette.secondary);
    let field = text_field(ui, &palette, "playlist-name", name, "My playlist", true);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        super::widgets::switch(ui, &palette, public);
        theme::text(ui, "Public playlist", theme::regular(14.0), palette.text);
    });
    if !add_uris.is_empty() {
        ui.add_space(6.0);
        let count = add_uris.len();
        theme::text(
            ui,
            format!(
                "{count} song{} will be added.",
                if count == 1 { "" } else { "s" }
            ),
            theme::regular(13.0),
            palette.secondary,
        );
    }
    ui.add_space(20.0);
    let submit = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    let name_value = name.trim().to_string();
    let public_value = *public;
    let uris = add_uris.clone();
    buttons(ui, |ui| {
        if busy {
            theme::spinner(ui, 18.0, palette.accent);
        } else {
            let create = ui
                .add_enabled_ui(!name_value.is_empty(), |ui| {
                    theme::pill_button(ui, &palette, "Create", true)
                })
                .inner
                .clicked()
                || submit;
            if create && !name_value.is_empty() {
                app.actions.push(Action::CreatePlaylist {
                    name: name_value.clone(),
                    public: public_value,
                    add_uris: uris.clone(),
                });
            }
            if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        }
    });
}

fn edit_playlist(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let busy = app.playlist_busy;
    let Some(Dialog::EditPlaylist {
        id,
        name,
        description,
        public,
    }) = &mut app.dialog
    else {
        return;
    };
    theme::text(ui, "Edit details", theme::bold(20.0), palette.text);
    ui.add_space(12.0);
    theme::text(ui, "Name", theme::medium(13.0), palette.secondary);
    text_field(ui, &palette, "edit-name", name, "Playlist name", true);
    ui.add_space(10.0);
    theme::text(ui, "Description", theme::medium(13.0), palette.secondary);
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(description)
                    .id(egui::Id::unique("edit-description"))
                    .hint_text(
                        egui::RichText::new("Add an optional description").color(palette.dim),
                    )
                    .font(theme::regular(14.0))
                    .frame(egui::Frame::NONE)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY),
            );
        });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        super::widgets::switch(ui, &palette, public);
        theme::text(ui, "Public playlist", theme::regular(14.0), palette.text);
    });
    ui.add_space(20.0);
    let id = id.clone();
    let name_value = name.trim().to_string();
    let description_value = description.trim().to_string();
    let public_value = *public;
    buttons(ui, |ui| {
        if busy {
            theme::spinner(ui, 18.0, palette.accent);
        } else {
            if ui
                .add_enabled_ui(!name_value.is_empty(), |ui| {
                    theme::pill_button(ui, &palette, "Save", true)
                })
                .inner
                .clicked()
            {
                app.actions.push(Action::UpdatePlaylist {
                    id: id.clone(),
                    name: name_value.clone(),
                    description: description_value.clone(),
                    public: public_value,
                });
            }
            if theme::pill_button(ui, &palette, "Cancel", false).clicked() {
                app.actions.push(Action::CloseDialog);
            }
        }
    });
}
