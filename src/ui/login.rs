//! The sign-in screen.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Rect, Response, Stroke, Vec2, pos2, vec2};

use crate::app::App;
use crate::backend::{AuthStatus, WebSession};
use crate::model::Action;
use crate::theme::{self, Palette};

const DASHBOARD_URL: &str = "https://developer.spotify.com/dashboard";

pub fn show(app: &mut App, ui: &mut egui::Ui, connecting: bool) {
    let palette = app.palette;
    egui::CentralPanel::default()
        .frame(Frame::new().fill(palette.window))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let top = super::blend(palette.window, palette.accent, 0.10);
            super::widgets::paint_vertical_gradient(ui, rect, top, palette.window);

            let content = Rect::from_min_max(
                pos2(rect.left() + 16.0, rect.top() + 52.0),
                pos2(
                    rect.right() - 16.0,
                    (rect.bottom() - 36.0).max(rect.top() + 52.0),
                ),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(content)
                    .layout(Layout::top_down(Align::Center)),
                |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("login-body")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let card_width = ui.available_width().min(448.0);
                            let waiting = matches!(app.auth, AuthStatus::WaitingForBrowser { .. });
                            let expected_height = match (
                                app.spotify_playlist_import_pending || app.show_onboarding,
                                connecting || waiting,
                            ) {
                                (true, true) => 420.0,
                                (true, false) => 480.0,
                                (false, true) => 320.0,
                                (false, false) => 400.0,
                            };
                            let top_space = ((content.height() - expected_height) / 2.0).max(0.0);
                            ui.vertical_centered(|ui| {
                                ui.add_space(top_space);
                                ui.allocate_ui_with_layout(
                                    vec2(card_width, 0.0),
                                    Layout::top_down(Align::Min),
                                    |ui| {
                                        ui.set_width(card_width);
                                        card_frame(&palette)
                                            .inner_margin(Margin::same(24))
                                            .show(ui, |ui| card(app, ui, connecting));
                                    },
                                );
                                ui.add_space(12.0);
                            });
                        });
                },
            );

            ui.painter().text(
                pos2(rect.center().x, rect.bottom() - 15.0),
                egui::Align2::CENTER_CENTER,
                concat!(
                    "Oxidify ",
                    env!("CARGO_PKG_VERSION"),
                    " · Not affiliated with Spotify"
                ),
                theme::regular(11.5),
                palette.secondary,
            );
            if let Some(status) = app.update_status() {
                let mut update_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect.shrink(12.0))
                        .layout(Layout::right_to_left(Align::Min)),
                );
                super::topbar::update_notice(&mut update_ui, &palette, status, &mut app.actions);
            }

            if ui
                .data(|data| data.get_temp::<bool>(help_id()))
                .unwrap_or_default()
            {
                setup_help(ui.ctx(), &palette, &mut app.actions);
            }
        });
}

fn card(app: &mut App, ui: &mut egui::Ui, connecting: bool) {
    let palette = app.palette;
    ui.spacing_mut().item_spacing.y = 8.0;
    ui.horizontal(|ui| {
        let (logo, _) = ui.allocate_exact_size(Vec2::splat(42.0), egui::Sense::hover());
        theme::brand_logo(ui, logo.center(), 42.0);
        ui.add_space(6.0);
        theme::text(ui, "Oxidify", theme::bold(25.0), theme::BRAND_WORDMARK);
    });
    let back = if app.initial_web_import_visible() {
        let working = connecting
            || matches!(app.auth, AuthStatus::WaitingForBrowser { .. })
            || matches!(
                app.spotify_web,
                WebSession::WaitingForSignIn | WebSession::Connecting
            );
        ui.add_enabled_ui(!working, |ui| {
            secondary_button(ui, "Continue without Spotify")
        })
        .inner
    } else if app.show_onboarding {
        secondary_button(ui, "Back to Settings")
    } else {
        secondary_button(ui, "Back to Your Library")
    };
    if back.clicked() {
        app.actions.push(Action::OpenLocalLibrary);
    }
    ui.add_space(10.0);

    let importing = app.spotify_playlist_import_pending;
    let import_first = app.initial_web_import_visible() || app.show_onboarding;
    if import_first {
        show_import_options(app, ui, !importing);
    }
    if app.show_onboarding && app.is_connected() && app.user.is_some() {
        paragraph(ui, &palette, "You’re already connected to Spotify.");
        return;
    }

    match &app.auth {
        AuthStatus::WaitingForBrowser { url } => waiting(ui, &palette, url, &mut app.actions),
        _ if connecting => {
            progress(ui, &palette, "Connecting to Spotify…");
            if matches!(app.auth, AuthStatus::Connecting)
                && secondary_button(ui, "Cancel").clicked()
            {
                app.actions.push(Action::CancelSignIn);
            }
        }
        status => {
            if importing {
                theme::text(
                    ui,
                    "Connect a developer app",
                    theme::semibold(16.0),
                    palette.text,
                );
            } else {
                theme::text(ui, "Connect Spotify", theme::bold(22.0), palette.text);
            }
            client_id_form(
                ui,
                &palette,
                app.settings.web_client_id.as_deref(),
                status,
                &mut app.actions,
            );
        }
    }
    if !import_first {
        ui.separator();
        show_import_options(app, ui, !importing);
    }
}

fn show_import_options(app: &mut App, ui: &mut egui::Ui, onboarding: bool) {
    let web_sign_in_enabled = app.can_start_spotify_web_sign_in();
    import_options(
        ui,
        &app.palette,
        &app.spotify_web,
        &mut app.actions,
        onboarding,
        web_sign_in_enabled,
        app.offline,
    );
}

fn import_options(
    ui: &mut egui::Ui,
    palette: &Palette,
    web: &WebSession,
    actions: &mut Vec<Action>,
    onboarding: bool,
    web_sign_in_enabled: bool,
    offline: bool,
) {
    theme::text(ui, "Import and play here", theme::bold(22.0), palette.text);
    paragraph(
        ui,
        palette,
        "Paste a track list with titles and artists or import a public or unlisted YouTube playlist. Neither needs a Spotify account or Client ID.",
    );
    paragraph(
        ui,
        palette,
        "Without Spotify Connect, playback uses third-party recordings, not Spotify audio. Matches may be unavailable or need review.",
    );
    ui.horizontal_wrapped(|ui| {
        if secondary_button(ui, "Paste track list").clicked() {
            actions.push(Action::OpenLocalLibrary);
            if onboarding {
                super::local_playlists::open_library_paste(ui.ctx());
            } else {
                super::local_playlists::open_paste(ui.ctx());
            }
        }
        if ui
            .add_enabled_ui(!offline, |ui| {
                secondary_button(ui, "Import a YouTube playlist")
            })
            .inner
            .clicked()
        {
            actions.push(Action::OpenLocalLibrary);
            super::local_playlists::open_youtube_import(ui.ctx());
        }
        if ui
            .add_enabled_ui(!offline, |ui| {
                secondary_button(ui, "Choose Spotify export file")
            })
            .inner
            .clicked()
        {
            actions.push(Action::OpenLocalLibrary);
            actions.push(Action::ChooseSpotifyExportFile);
        }
    });
    paragraph(
        ui,
        palette,
        "The export file is Playlist JSON from your Spotify account data download.",
    );
    ui.add_space(8.0);
    wrapped(
        ui,
        "Optional Spotify web sign-in",
        theme::semibold(16.0),
        palette.text,
    );
    match web {
        WebSession::WaitingForSignIn | WebSession::Connecting => {
            progress(ui, palette, "Connecting Spotify import…");
            if secondary_button(ui, "Cancel Spotify import sign-in").clicked() {
                actions.push(Action::SpotifyWebCancelSignIn);
            }
        }
        WebSession::SignedIn { name, .. } => {
            paragraph(ui, palette, &format!("Spotify import signed in as {name}."));
            if secondary_button(ui, "Choose Spotify playlists").clicked() {
                actions.push(Action::OpenSpotifyWebPlaylistPicker);
            }
            if secondary_button(ui, "Sign out of Spotify import").clicked() {
                actions.push(Action::SpotifyWebSignOut);
            }
        }
        status => {
            if let WebSession::Failed(error) = status {
                wrapped(ui, error, theme::regular(14.0), palette.danger);
            }
            if ui
                .add_enabled_ui(web_sign_in_enabled, |ui| {
                    secondary_button(ui, "Sign in to import Spotify playlists")
                })
                .inner
                .clicked()
            {
                actions.push(Action::OpenSpotifyWebPlaylistPicker);
                actions.push(Action::SpotifyWebSignIn);
            }
        }
    }
    ui.separator();
}

fn client_id_form(
    ui: &mut egui::Ui,
    palette: &Palette,
    saved_id: Option<&str>,
    status: &AuthStatus,
    actions: &mut Vec<Action>,
) {
    paragraph(
        ui,
        palette,
        "Use a Spotify developer app you have access to. Its owner needs Spotify Premium.",
    );
    ui.add_space(4.0);

    let field_id = egui::Id::unique("login-client-id");
    let draft_id = field_id.with("draft");
    let mut client_id = ui
        .data(|data| data.get_temp::<String>(draft_id))
        .unwrap_or_else(|| saved_id.unwrap_or("").to_owned());

    let label_id = ui
        .horizontal(|ui| {
            let label = theme::text(ui, "Spotify Client ID", theme::semibold(14.0), palette.text);
            let help = ui
                .add(
                    egui::Button::new(egui::RichText::new("?").font(theme::bold(15.0)))
                        .min_size(vec2(32.0, 30.0))
                        .corner_radius(15.0),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text("How to get a Spotify Client ID");
            help.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Button,
                    true,
                    "How to get a Spotify Client ID",
                )
            });
            if help.clicked() {
                show_setup_help(ui.ctx());
            }
            label.id
        })
        .inner;

    let field = ui
        .add(
            egui::TextEdit::singleline(&mut client_id)
                .id(field_id)
                .desired_width(ui.available_width())
                .margin(Margin::symmetric(12, 10))
                .font(theme::regular(14.0))
                .background_color(palette.surface)
                .hint_text("Paste your Client ID")
                .char_limit(128),
        )
        .labelled_by(label_id);
    if field.changed() {
        ui.data_mut(|data| data.insert_temp(draft_id, client_id.clone()));
    }

    let client_id = client_id.trim();
    let valid = crate::auth::valid_client_id(client_id);
    if let AuthStatus::Failed(message) = status {
        wrapped(ui, message, theme::regular(14.0), palette.danger);
    } else if !client_id.is_empty() && !valid {
        paragraph(
            ui,
            palette,
            "Copy the full Client ID from your Spotify app’s page.",
        );
    } else if client_id.is_empty() {
        paragraph(ui, palette, "New to this? Click ? for the setup steps.");
    }

    ui.add_space(8.0);
    let submitted = primary_button(ui, palette, "Continue to Spotify", valid)
        || (field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)));
    if submitted && valid {
        actions.push(Action::SignInWithPersonalApp(client_id.to_owned()));
    }
}

fn waiting(ui: &mut egui::Ui, palette: &Palette, url: &str, actions: &mut Vec<Action>) {
    progress(ui, palette, "Continue in your browser");
    paragraph(
        ui,
        palette,
        "Approve access on Spotify’s page. Oxidify will pick up from there.",
    );
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if secondary_button(ui, "Open sign-in page").clicked() {
            actions.push(Action::OpenUrl(url.to_owned()));
        }
        if secondary_button(ui, "Copy link").clicked() {
            actions.push(Action::CopySignInLink(url.to_owned()));
        }
        if secondary_button(ui, "Cancel").clicked() {
            actions.push(Action::CancelSignIn);
        }
    });
    ui.add_space(8.0);
    paragraph(
        ui,
        palette,
        "If Spotify says the return address doesn’t match, check your setup.",
    );
    if secondary_button(ui, "Check setup").clicked() {
        show_setup_help(ui.ctx());
    }
}

fn progress(ui: &mut egui::Ui, palette: &Palette, message: &str) {
    ui.horizontal(|ui| {
        theme::spinner(ui, 18.0, palette.accent);
        wrapped(ui, message, theme::semibold(17.0), palette.text);
    });
}

fn help_id() -> egui::Id {
    egui::Id::unique("login-setup-help")
}

pub fn show_setup_help(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.insert_temp(help_id(), true);
        data.insert_temp(help_id().with("reset-scroll"), true);
        data.remove::<bool>(help_id().with("copied"));
    });
}

fn setup_help(ctx: &egui::Context, palette: &Palette, actions: &mut Vec<Action>) {
    let content = ctx.content_rect();
    let width = (content.width() - 72.0).clamp(0.0, 480.0);
    let height = (content.height() - 72.0).max(0.0);
    let address = crate::auth::web_redirect_uri();
    let copied_id = help_id().with("copied");
    let reset_scroll = ctx
        .data_mut(|data| data.remove_temp::<bool>(help_id().with("reset-scroll")))
        .unwrap_or_default();
    let area = egui::Modal::default_area(help_id()).default_size(vec2(width + 48.0, height + 48.0));

    let response = egui::Modal::new(help_id())
        .area(area)
        .frame(card_frame(palette).inner_margin(Margin::same(24)))
        .backdrop_color(egui::Color32::from_black_alpha(if palette.dark { 150 } else { 80 }))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_max_height(height);
            ui.spacing_mut().item_spacing.y = 8.0;
            theme::text(ui, "Set up Spotify", theme::bold(23.0), palette.text);
            let mut steps = egui::ScrollArea::vertical()
                .id_salt("setup-steps")
                .auto_shrink([false, true])
                .min_scrolled_height(0.0)
                .max_height((ui.available_height() - 50.0).max(0.0));
            if reset_scroll {
                steps = steps.vertical_scroll_offset(0.0);
            }
            steps.show(ui, |ui| {
                paragraph(
                    ui,
                    palette,
                    "You only need to set this up once. The app you create in Spotify’s dashboard lets Oxidify ask for access to your library.",
                );

                paragraph(
                    ui,
                    palette,
                    "If someone shares their Spotify developer app with you, ask them to add your Spotify account under User Management and send you the app’s Client ID. You don’t need a developer app to use playlists already saved on this device.",
                );

                setup_step(
                    ui,
                    palette,
                    "1. Open Spotify’s dashboard",
                    "Sign in with your Spotify account. Spotify requires Premium to create an app.",
                );
                if secondary_button(ui, "Open Spotify dashboard").clicked() {
                    actions.push(Action::OpenUrl(DASHBOARD_URL.to_owned()));
                }

                setup_step(
                    ui,
                    palette,
                    "2. Create an app",
                    "Choose Create app. Use Oxidify as the name and Connect my Spotify library as the description. Already have a Spotify app? Open its settings and go to step 3.",
                );

                setup_step(
                    ui,
                    palette,
                    "3. Add the return address",
                    "Paste this address into Spotify’s Redirect URIs field and click Add. This tells Spotify where to send you after sign-in. If you’re creating an app, select Web API and accept the terms. Then save.",
                );
                Frame::new()
                    .fill(palette.surface)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        wrapped(ui, &address, egui::FontId::monospace(13.0), palette.text);
                    });
                let copied = ui
                    .data(|data| data.get_temp::<bool>(copied_id))
                    .unwrap_or_default();
                if secondary_button(ui, if copied { "Address copied" } else { "Copy address" })
                    .clicked()
                {
                    ui.ctx().copy_text(address.clone());
                    ui.data_mut(|data| data.insert_temp(copied_id, true));
                }

                setup_step(
                    ui,
                    palette,
                    "4. Copy the Client ID",
                    "Open your app’s settings and copy the Client ID. Keep the Client Secret private. Paste the Client ID into Oxidify, then choose Continue to Spotify.",
                );
            });
            ui.add_space(8.0);
            secondary_button(ui, "Done").clicked()
        });

    if response.inner || response.should_close() {
        ctx.data_mut(|data| data.remove::<bool>(help_id()));
    }
}

fn setup_step(ui: &mut egui::Ui, palette: &Palette, title: &str, body: &str) {
    ui.add_space(8.0);
    wrapped(ui, title, theme::semibold(14.0), palette.text);
    paragraph(ui, palette, body);
}

fn paragraph(ui: &mut egui::Ui, palette: &Palette, text: &str) {
    wrapped(ui, text, theme::regular(14.0), palette.secondary);
}

fn wrapped(ui: &mut egui::Ui, text: &str, font: egui::FontId, color: egui::Color32) -> Response {
    ui.add(egui::Label::new(egui::RichText::new(text).font(font).color(color)).wrap())
}

fn secondary_button(ui: &mut egui::Ui, label: &str) -> Response {
    ui.add(
        egui::Button::new(egui::RichText::new(label).font(theme::medium(13.0)))
            .min_size(vec2(0.0, 34.0))
            .corner_radius(8.0),
    )
    .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn primary_button(ui: &mut egui::Ui, palette: &Palette, label: &str, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), 46.0), egui::Sense::click());
        let fill = if !enabled {
            palette.surface
        } else if response.is_pointer_button_down_on() {
            palette.accent.gamma_multiply(0.85)
        } else if response.hovered() {
            palette.accent_hover
        } else {
            palette.accent
        };
        let text = if enabled {
            palette.on_accent
        } else {
            palette.secondary
        };
        ui.painter().rect_filled(rect, 9.0, fill);
        if response.has_focus() {
            ui.painter().rect_stroke(
                rect.expand(2.0),
                11.0,
                Stroke::new(1.0, palette.accent),
                egui::StrokeKind::Outside,
            );
        }
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            theme::bold(15.0),
            text,
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    })
    .inner
}

fn card_frame(palette: &Palette) -> Frame {
    Frame::new()
        .fill(palette.panel)
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 8))
        .shadow(egui::epaint::Shadow {
            offset: [0, 12],
            blur: 40,
            spread: 0,
            color: palette.shadow,
        })
}
