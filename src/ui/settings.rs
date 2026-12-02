//! The Settings page.

use egui::{Align, CornerRadius, Frame, Layout, Margin, Stroke, Vec2};

use crate::api::models::pick_image;
use crate::app::{App, UpdateStatus};
use crate::model::{Action, Dialog};
use crate::settings::{self, PlaybackBackend, ProxyMode, ThemeChoice};
use crate::theme::{self, Icon, Palette};

use super::widgets;

const PLAYBACK_DIRTY_ID: &str = "playback-settings-dirty";
const RELEASE_NOTES_URL: &str = concat!(
    env!("CARGO_PKG_REPOSITORY"),
    "/releases/tag/v",
    env!("CARGO_PKG_VERSION")
);

fn section(
    ui: &mut egui::Ui,
    palette: &Palette,
    title: &str,
    keywords: &[&str],
    query: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    if !row_matches(
        query,
        std::iter::once(title).chain(keywords.iter().copied()),
    ) {
        return;
    }
    ui.add_space(10.0);
    theme::text(ui, title, theme::bold(18.0), palette.text);
    ui.add_space(8.0);
    Frame::new()
        .fill(
            palette
                .surface
                .gamma_multiply(if palette.dark { 0.7 } else { 1.0 }),
        )
        .stroke(Stroke::new(1.0, palette.outline))
        .corner_radius(CornerRadius::same(theme::RADIUS + 2))
        .inner_margin(Margin::symmetric(20, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().min(760.0));
            add_contents(ui);
        });
    ui.add_space(8.0);
}

fn row_matches<'a>(query: &str, texts: impl Iterator<Item = &'a str> + Clone) -> bool {
    if query.is_empty() {
        return true;
    }
    query.split_whitespace().all(|word| {
        let word = word.to_lowercase();
        texts
            .clone()
            .any(|text| text.to_lowercase().contains(&word))
    })
}

fn autoplay_row(ui: &mut egui::Ui, app: &mut App, query: &str, palette: &Palette) -> bool {
    let mut changed = false;
    search_row(
        ui,
        query,
        palette,
        "Autoplay",
        "Keep playing similar songs when your music ends.",
        |ui| changed = widgets::switch(ui, palette, &mut app.settings.autoplay).changed(),
    );
    changed
}

fn search_row(
    ui: &mut egui::Ui,
    query: &str,
    palette: &Palette,
    label: &str,
    description: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    if row_matches(query, [label, description].into_iter()) {
        widgets::setting_row(ui, palette, label, description, control);
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    ui.add_space(8.0);
    theme::text(ui, "Settings", theme::bold(28.0), palette.text);
    ui.add_space(4.0);
    ui.add(
        egui::TextEdit::singleline(&mut app.settings_search)
            .hint_text(egui::RichText::new("Search settings").color(palette.dim))
            .font(theme::regular(14.0))
            .desired_width(300.0),
    );
    let query = app.settings_search.trim().to_string();
    ui.add_space(4.0);
    let dirty_id = egui::Id::unique(PLAYBACK_DIRTY_ID);
    let mut playback_dirty = ui
        .data(|data| data.get_temp::<bool>(dirty_id))
        .unwrap_or(false);
    let mut changed = false;

    section(
        ui,
        &palette,
        "Account",
        &[
            "account",
            "sign out",
            "personal app",
            "client id",
            "redirect",
            "authorize",
            "developer dashboard",
        ],
        &query,
        |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let avatar = app
                    .user
                    .as_ref()
                    .and_then(|user| pick_image(&user.images, 64).map(str::to_string));
                widgets::cover(ui, &palette, avatar.as_deref(), 56.0, 28.0, Icon::User);
                ui.vertical(|ui| {
                    let name = app
                        .user
                        .as_ref()
                        .map(|user| user.name().to_string())
                        .unwrap_or_default();
                    theme::text(ui, name, theme::semibold(16.0), palette.text);
                    let product = app
                        .user
                        .as_ref()
                        .and_then(|user| user.product.clone())
                        .map(|product| match product.to_ascii_lowercase().as_str() {
                            "premium" => "Spotify Premium".to_string(),
                            "free" | "open" => {
                                "Spotify Free · bundled alternate local audio".to_string()
                            }
                            _ => "Spotify account · Premium not confirmed".to_string(),
                        })
                        .unwrap_or_else(|| {
                            if app.user.is_some() {
                                "Spotify account · Premium not confirmed".to_string()
                            } else {
                                String::new()
                            }
                        });
                    theme::text(ui, product, theme::regular(13.0), palette.secondary);
                    if let Some(username) = app.local.connected.then(|| app.local.username.clone())
                        && !username.is_empty()
                    {
                        theme::text(
                            ui,
                            format!("Connected as {username}"),
                            theme::regular(12.0),
                            palette.dim,
                        );
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::pill_button(ui, &palette, "Sign out", false).clicked() {
                        app.actions.push(Action::SignOut);
                    }
                });
            });
            ui.add_space(10.0);
            let mut client_id = app.settings.web_client_id.clone().unwrap_or_default();
            search_row(
                ui,
                &query,
                &palette,
                "Personal app",
                "Make it even faster with your own Spotify Development Mode app as optional acceleration. Oxidify keeps the shared app for catalog coverage and external playlists.",
                |ui| {
                    let response = Frame::new()
                        .fill(palette.surface)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut client_id)
                                    .hint_text(egui::RichText::new("Client ID").color(palette.dim))
                                    .font(theme::regular(13.0))
                                    .frame(egui::Frame::NONE)
                                    .desired_width(200.0),
                            )
                        })
                        .inner;
                    if response.changed() {
                        let trimmed = client_id.trim().to_string();
                        app.settings.web_client_id = (!trimmed.is_empty()).then_some(trimmed);
                        changed = true;
                    }
                },
            );
            let wanted = app
                .settings
                .web_client_id
                .as_deref()
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string);
            let in_use = wanted
                .as_deref()
                .is_some_and(|wanted| app.web_app.as_deref() == Some(wanted));
            let help_id = egui::Id::unique("personal-web-app-help");
            let mut show_help = !in_use
                && ui
                    .data(|data| data.get_temp::<bool>(help_id))
                    .unwrap_or(false);
            if !in_use {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Setup guide",
                    "Set up a personal app in Spotify's developer dashboard. App owners need Premium.",
                    |ui| {
                        if theme::pill_button(ui, &palette, "Show me how", false).clicked() {
                            show_help = !show_help;
                            ui.data_mut(|data| data.insert_temp(help_id, show_help));
                        }
                    },
                );
            }
            let redirect_uri = crate::auth::Grant::shared_web_api().redirect_uri();
            search_row(
                ui,
                &query,
                &palette,
                "Required Redirect URI",
                &redirect_uri,
                |ui| {
                    if theme::pill_button(ui, &palette, "Copy URI", false).clicked() {
                        ui.ctx().copy_text(redirect_uri.clone());
                    }
                },
            );
            ui.add(egui::Label::new(egui::RichText::new("In your Spotify app's Settings, add this exact Redirect URI and save before authorizing. Use 127.0.0.1, not localhost; no trailing slash.").font(theme::regular(13.0)).color(palette.secondary)).wrap());
            if show_help {
                ui.add_space(8.0);
                for step in [
                    "1. Open the developer dashboard and sign in with your Spotify Premium account.",
                    "2. Create an app (or open your existing app). Enter a name and description, select Web API, and accept Spotify's terms.",
                    "3. In the app's Settings, add the Required Redirect URI shown above, then save.",
                    "4. Copy the Client ID (not the Client Secret) and paste it into Oxidify's Client ID field.",
                    "5. Click Authorize below and sign in with the same Spotify account you use in Oxidify. If another account uses your app, add it under User Management first.",
                ] {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(step)
                                .font(theme::regular(13.0))
                                .color(palette.secondary),
                        )
                        .wrap(),
                    );
                    ui.add_space(4.0);
                }
                if theme::pill_button(ui, &palette, "Open developer dashboard", false).clicked() {
                    app.actions.push(Action::OpenUrl(
                        "https://developer.spotify.com/dashboard".into(),
                    ));
                }
            }
            if in_use {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Authorized",
                    "Supported requests use your app. Shared catalog coverage stays available.",
                    |ui| {
                        if theme::pill_button(ui, &palette, "Remove", false).clicked() {
                            app.settings.web_client_id = None;
                            app.actions.push(Action::ConfigurePersonalWebApp);
                        }
                    },
                );
            } else if app.personal_web_authorizing {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Authorizing…",
                    "Finish in your browser, then wait while Oxidify verifies your Spotify account.",
                    |ui| {
                        ui.spinner();
                    },
                );
            } else if wanted.is_some() {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Authorize app",
                    "Spotify opens once to verify that both sessions belong to this account.",
                    |ui| {
                        if theme::pill_button(ui, &palette, "Authorize", true).clicked() {
                            app.actions.push(Action::ConfigurePersonalWebApp);
                        }
                    },
                );
            } else if app.web_app.is_some() {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Remove personal app",
                    "Shared access remains signed in.",
                    |ui| {
                        if theme::pill_button(ui, &palette, "Remove", false).clicked() {
                            app.actions.push(Action::ConfigurePersonalWebApp);
                        }
                    },
                );
            }
        },
    );

    section(
        ui,
        &palette,
        "Network",
        &["network", "proxy", "socks", "vpn", "corporate", "firewall"],
        &query,
        |ui| {
            search_row(
                ui,
                &query,
                &palette,
                "Proxy",
                "Routes Oxidify's connections through a proxy. System follows the environment; Off ignores even that.",
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for mode in ProxyMode::ALL {
                            if theme::pill_button(
                                ui,
                                &palette,
                                mode.label(),
                                app.settings.proxy_mode == mode,
                            )
                            .clicked()
                            {
                                app.settings.proxy_mode = mode;
                                changed = true;
                            }
                        }
                    });
                },
            );
            if app.settings.proxy_mode.is_manual() {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Proxy address",
                    "Host name or IP of the proxy, without scheme or port.",
                    |ui| {
                        let response = Frame::new()
                            .fill(palette.surface)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut app.settings.proxy_host)
                                        .hint_text(
                                            egui::RichText::new("proxy.example.com")
                                                .color(palette.dim),
                                        )
                                        .font(theme::regular(14.0))
                                        .frame(egui::Frame::NONE)
                                        .desired_width(200.0),
                                )
                            })
                            .inner;
                        if response.changed() {
                            changed = true;
                        }
                    },
                );
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Proxy port",
                    "The port the proxy listens on.",
                    |ui| {
                        let response = Frame::new()
                            .fill(palette.surface)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut app.settings.proxy_port)
                                        .hint_text(egui::RichText::new("3128").color(palette.dim))
                                        .font(theme::regular(14.0))
                                        .frame(egui::Frame::NONE)
                                        .desired_width(80.0),
                                )
                            })
                            .inner;
                        if response.changed() {
                            changed = true;
                        }
                    },
                );
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Proxy sign-in",
                    "Optional user, used by the Web API. Streaming connects to the proxy without it.",
                    |ui| {
                        let response = Frame::new()
                            .fill(palette.surface)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut app.settings.proxy_username)
                                        .hint_text(egui::RichText::new("User").color(palette.dim))
                                        .font(theme::regular(14.0))
                                        .frame(egui::Frame::NONE)
                                        .desired_width(200.0),
                                )
                            })
                            .inner;
                        if response.changed() {
                            changed = true;
                        }
                    },
                );
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Proxy password",
                    "Optional. Kept alone in the credentials directory, never in the settings file.",
                    |ui| {
                        let response = Frame::new()
                            .fill(palette.surface)
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut app.proxy_password)
                                        .password(true)
                                        .hint_text(
                                            egui::RichText::new("Password").color(palette.dim),
                                        )
                                        .font(theme::regular(14.0))
                                        .frame(egui::Frame::NONE)
                                        .desired_width(200.0),
                                )
                            })
                            .inner;
                        if response.lost_focus() {
                            app.actions.push(Action::SaveProxyPassword);
                        }
                    },
                );
                let note = match settings::manual_proxy_address(&app.settings) {
                    Ok(address) if app.settings.proxy_mode == ProxyMode::Socks5 => format!(
                        "Spotify playback connects directly; everything else uses {address}. A new proxy is picked up the next time Oxidify starts."
                    ),
                    Ok(address) => format!(
                        "Connections use {address}. A new proxy is picked up the next time Oxidify starts."
                    ),
                    Err(error) => error,
                };
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(note)
                            .font(theme::regular(13.0))
                            .color(palette.secondary),
                    )
                    .wrap(),
                );
            }
        },
    );

    section(
        ui,
        &palette,
        "Playback on this computer",
        &[
            "playback",
            "audio source",
            "device name",
            "piped",
            "yt-dlp",
            "youtube cookies",
            "match score",
            "gapless",
            "skip on miss",
            "audio quality",
            "normalize volume",
            "autoplay",
            "audio output",
            "audio cache",
            "background",
            "reconnect",
            "connect",
        ],
        &query,
        |ui| {
            let audio_source_help = if app.is_confirmed_premium() {
                "Spotify Connect is the default and needs Premium. Alternate mode keeps Spotify metadata and plays a third-party match on this computer. It is not Spotify audio and not Spotify Connect."
            } else if app.is_free_account() {
                "Spotify Free cannot use Spotify Connect or Premium player controls. This computer stays on bundled alternate local audio. It is not Spotify audio and not Spotify Connect."
            } else {
                "Spotify Connect needs a confirmed Premium account. This computer uses bundled alternate local audio. It is not Spotify audio and not Spotify Connect."
            };
            search_row(
                ui,
                &query,
                &palette,
                "Audio source",
                audio_source_help,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let connect_locked = !app.is_confirmed_premium();
                        for choice in PlaybackBackend::ALL {
                            let locked = connect_locked && choice == PlaybackBackend::Spotify;
                            let response = ui
                                .add_enabled_ui(!locked, |ui| {
                                    theme::soft_button(
                                        ui,
                                        &palette,
                                        None,
                                        choice.label(),
                                        app.settings.playback_backend == choice,
                                    )
                                })
                                .inner
                                .on_disabled_hover_text("Needs Premium");
                            if response.clicked()
                                && app.settings.playback_backend != choice
                                && !locked
                            {
                                app.settings.playback_backend = choice;
                                changed = true;
                                playback_dirty = true;
                            }
                        }
                    });
                },
            );
            let (status, detail, action) = match (&app.local_playback, app.settings.playback_backend) {
            (crate::backend::LocalPlayback::AlternateReady { source }, _) => (
                "Ready",
                format!("This computer plays matched third-party audio locally ({source}). Not Spotify Connect."),
                None,
            ),
            (crate::backend::LocalPlayback::Ready { .. }, PlaybackBackend::Spotify) => (
                "Ready",
                "This computer is a Spotify Connect device.".to_string(),
                None,
            ),
            (crate::backend::LocalPlayback::Authorizing, _) => (
                "Setting up",
                "Finish authorizing in your browser.".to_string(),
                None,
            ),
            (crate::backend::LocalPlayback::Connecting, _) => {
                ("Connecting", "Connecting…".to_string(), None)
            }
            (crate::backend::LocalPlayback::Failed(message), _) => {
                ("Unavailable", message.clone(), Some("Try again"))
            }
            (crate::backend::LocalPlayback::Unavailable, PlaybackBackend::Alternate)
            | (crate::backend::LocalPlayback::Ready { .. }, PlaybackBackend::Alternate) => (
                "Not applied",
                "Apply playback settings to start alternate local audio."
                    .to_string(),
                None,
            ),
            (crate::backend::LocalPlayback::Unavailable, _) => (
                "Not set up",
                "Play music on this computer. Needs Spotify Premium and a one-time browser sign-in."
                    .to_string(),
                Some("Enable playback here"),
            ),
        };
            search_row(
                ui,
                &query,
                &palette,
                &format!("Status: {status}"),
                &detail,
                |ui| {
                    if let Some(label) = action {
                        if theme::pill_button(ui, &palette, label, true).clicked() {
                            if app.settings.playback_backend == PlaybackBackend::Alternate {
                                app.actions.push(Action::RestartEngine);
                                playback_dirty = false;
                            } else {
                                app.actions.push(Action::EnablePlayback);
                            }
                        }
                    } else if app.local_ready
                        && theme::soft_button(ui, &palette, Some(Icon::Refresh), "Reconnect", false)
                            .clicked()
                    {
                        app.actions.push(Action::RestartEngine);
                        playback_dirty = false;
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Device name",
                if app.settings.playback_backend == PlaybackBackend::Spotify {
                    "How this computer appears in Spotify Connect."
                } else {
                    "How this computer is labelled in the device list. Not a Spotify Connect name."
                },
                |ui| {
                    let response = Frame::new()
                        .fill(palette.surface)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings.device_name)
                                    .font(theme::regular(14.0))
                                    .frame(egui::Frame::NONE)
                                    .desired_width(200.0),
                            )
                        })
                        .inner;
                    if response.changed() {
                        changed = true;
                        playback_dirty = true;
                    }
                },
            );
            if app.settings.playback_backend == PlaybackBackend::Alternate {
                let piped_error =
                    crate::alternate::validate_piped_base(&app.settings.piped_api_base).err();
                let ytdlp_error = crate::alternate::ytdlp_path_notice(&app.settings.ytdlp_path);
                search_row(
                ui,
                &query,
                &palette,
                "Piped API base URL",
                piped_error.as_deref().unwrap_or(
                    "Optional YouTube fallback. Use a Piped-compatible instance you trust. Do not put secrets in this URL.",
                ),
                |ui| {
                    let response = Frame::new()
                        .fill(palette.surface)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings.piped_api_base)
                                    .hint_text(
                                        egui::RichText::new("https://piped.example")
                                            .color(palette.dim),
                                    )
                                    .font(theme::regular(13.0))
                                    .frame(egui::Frame::NONE)
                                    .desired_width(220.0),
                            )
                        })
                        .inner;
                    if response.changed() {
                        changed = true;
                        playback_dirty = true;
                    }
                },
            );
                search_row(
                ui,
                &query,
                &palette,
                "yt-dlp path",
                ytdlp_error.as_deref().unwrap_or(
                    if crate::alternate::has_bundled_ytdlp() {
                        "Resolves the audio stream and searches when the others find no match. Oxidify extracts an official pinned yt-dlp locally and never downloads it at runtime. A strictly newer installed yt-dlp (this path or PATH) wins. Spotify tokens are never sent to it."
                    } else {
                        "Resolves the audio stream and searches when the others find no match. Blank uses yt-dlp on PATH. This build has no bundled yt-dlp. Oxidify never downloads yt-dlp at runtime and never sends Spotify tokens to it."
                    },
                ),
                |ui| {
                    let response = Frame::new()
                        .fill(palette.surface)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut app.settings.ytdlp_path)
                                    .hint_text(
                                        egui::RichText::new("yt-dlp on PATH").color(palette.dim),
                                    )
                                    .font(theme::regular(13.0))
                                    .frame(egui::Frame::NONE)
                                    .desired_width(220.0),
                            )
                        })
                        .inner;
                    if response.changed() {
                        changed = true;
                        playback_dirty = true;
                    }
                },
            );
                youtube_cookies_row(app, ui, &query, &palette);
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Minimum match score",
                    "Reject weak matches. Higher is stricter. A miss never plays the low-confidence hit.",
                    |ui| {
                        let mut score = app.settings.alternate_min_score;
                        let response = ui.add(
                            egui::Slider::new(&mut score, 0.30..=0.90)
                                .show_value(false)
                                .trailing_fill(true),
                        );
                        theme::text(
                            ui,
                            format!("{:.0}%", score * 100.0),
                            theme::medium(13.0),
                            palette.secondary,
                        );
                        if response.changed() {
                            app.settings.alternate_min_score = score;
                            changed = true;
                            playback_dirty = true;
                        }
                    },
                );
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Gapless playback",
                    "Prepare the next track while this one plays, then switch as soon as it is ready. Spotify Connect uses a tighter native gapless path.",
                    |ui| {
                        if widgets::switch(ui, &palette, &mut app.settings.gapless).changed() {
                            changed = true;
                            playback_dirty = true;
                        }
                    },
                );
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Skip on miss",
                    "If no match meets the score, skip to the next track. Network and decode failures stop; they do not skip.",
                    |ui| {
                        if widgets::switch(ui, &palette, &mut app.settings.alternate_skip_on_miss)
                            .changed()
                        {
                            changed = true;
                            playback_dirty = true;
                        }
                    },
                );
                if autoplay_row(ui, app, &query, &palette) {
                    changed = true;
                    playback_dirty = true;
                }
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(if crate::alternate::has_bundled_ytdlp() {
                        "Native YouTube and optional Piped search first; yt-dlp searches only when they find no match, and resolves the audio stream, racing Piped when one is set. You are responsible for provider endpoints and terms. The bundled yt-dlp is extracted locally and never downloaded at runtime. Matches are not Spotify audio. Podcasts are not supported. Apply restarts the local player; Spotify Connect is stopped while this mode is on."
                    } else {
                        "Native YouTube and optional Piped search first; yt-dlp searches only when they find no match, and resolves the audio stream, racing Piped when one is set. You are responsible for provider endpoints and terms. Matches are not Spotify audio. Podcasts are not supported. Apply restarts the local player; Spotify Connect is stopped while this mode is on."
                    })
                        .font(theme::regular(13.0))
                        .color(palette.secondary),
                    )
                    .wrap(),
                );
                ui.add_space(8.0);
            }
            if app.settings.playback_backend == PlaybackBackend::Spotify {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Audio quality",
                    "Higher bitrates use more data and cache space.",
                    |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for (kbps, label) in
                                [(320u16, "320 kbps"), (160, "160 kbps"), (96, "96 kbps")]
                            {
                                if theme::soft_button(
                                    ui,
                                    &palette,
                                    None,
                                    label,
                                    app.settings.bitrate == kbps,
                                )
                                .clicked()
                                    && app.settings.bitrate != kbps
                                {
                                    app.settings.bitrate = kbps;
                                    changed = true;
                                    playback_dirty = true;
                                }
                            }
                        });
                    },
                );
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Normalize volume",
                    "Keep loud and quiet tracks at a similar level.",
                    |ui| {
                        if widgets::switch(ui, &palette, &mut app.settings.normalisation).changed()
                        {
                            changed = true;
                            playback_dirty = true;
                        }
                    },
                );
                if autoplay_row(ui, app, &query, &palette) {
                    changed = true;
                    playback_dirty = true;
                }
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Gapless playback",
                    "Run tracks into each other without silence.",
                    |ui| {
                        if widgets::switch(ui, &palette, &mut app.settings.gapless).changed() {
                            changed = true;
                            playback_dirty = true;
                        }
                    },
                );
            }
            search_row(
                ui,
                &query,
                &palette,
                "Background play",
                "Keep music playing when the window closes. Oxidify hides to the system tray. Quit from the tray menu or with Ctrl+Q.",
                |ui| {
                    if widgets::switch(ui, &palette, &mut app.settings.keep_playing_in_background)
                        .changed()
                    {
                        changed = true;
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Update check",
                "Tell me when a new version is out. Asks GitHub once a day. Nothing about you is sent.",
                |ui| {
                    if widgets::switch(ui, &palette, &mut app.settings.check_for_updates).changed()
                    {
                        changed = true;
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Show on Discord",
                "Your Discord status shows the song playing on this computer, with its cover.",
                |ui| {
                    if widgets::switch(ui, &palette, &mut app.settings.discord_presence).changed() {
                        changed = true;
                    }
                },
            );
            if app.settings.playback_backend == PlaybackBackend::Spotify
                && cfg!(target_os = "linux")
            {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Audio output",
                    "PulseAudio also covers PipeWire. Rodio talks to ALSA directly.",
                    |ui| {
                        let current = app
                            .settings
                            .platform_backend()
                            .unwrap_or_else(|| "rodio".into());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            for backend in ["rodio", "pulseaudio"] {
                                let label = if backend == "pulseaudio" {
                                    "PulseAudio / PipeWire"
                                } else {
                                    "ALSA (rodio)"
                                };
                                if theme::soft_button(ui, &palette, None, label, current == backend)
                                    .clicked()
                                    && current != backend
                                {
                                    app.settings.audio_backend = Some(backend.to_string());
                                    changed = true;
                                    playback_dirty = true;
                                }
                            }
                        });
                    },
                );
            }
            if app.settings.playback_backend == PlaybackBackend::Spotify {
                search_row(
                    ui,
                    &query,
                    &palette,
                    "Audio cache",
                    "Keep downloaded audio so replays don't stream again.",
                    |ui| {
                        // The control area lays out right-to-left: add the rightmost item first.
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if widgets::switch(ui, &palette, &mut app.settings.audio_cache)
                                .changed()
                            {
                                changed = true;
                                playback_dirty = true;
                            }
                            if app.settings.audio_cache {
                                ui.add_space(6.0);
                                for (mb, label) in
                                    [(4096u64, "4 GB"), (1024, "1 GB"), (512, "512 MB")]
                                {
                                    if theme::soft_button(
                                        ui,
                                        &palette,
                                        None,
                                        label,
                                        app.settings.audio_cache_mb == mb,
                                    )
                                    .clicked()
                                        && app.settings.audio_cache_mb != mb
                                    {
                                        app.settings.audio_cache_mb = mb;
                                        changed = true;
                                        playback_dirty = true;
                                    }
                                }
                            }
                        });
                    },
                );
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if playback_dirty {
                    if theme::pill_button(ui, &palette, "Apply and restart playback", true)
                        .clicked()
                    {
                        app.actions.push(Action::RestartEngine);
                        playback_dirty = false;
                    }
                    theme::subtle(
                        ui,
                        &palette,
                        "Playback settings take effect after a restart of the local player.",
                    );
                } else {
                    theme::subtle(ui, &palette, "Playback settings are applied.");
                }
            });
        },
    );

    section(
        ui,
        &palette,
        "Appearance",
        &[
            "appearance",
            "theme",
            "accent",
            "album art",
            "compact",
            "zoom",
        ],
        &query,
        |ui| {
            search_row(ui, &query, &palette, "Theme", "", |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for choice in ThemeChoice::ALL {
                        if theme::soft_button(
                            ui,
                            &palette,
                            None,
                            choice.label(),
                            app.settings.theme == choice,
                        )
                        .clicked()
                            && app.settings.theme != choice
                        {
                            app.settings.theme = choice;
                            changed = true;
                        }
                    }
                });
            });
            search_row(
                ui,
                &query,
                &palette,
                "Accent",
                "Oxidify's oxide gradient, or a green.",
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for choice in crate::settings::Accent::ALL {
                            if theme::soft_button(
                                ui,
                                &palette,
                                None,
                                choice.label(),
                                app.settings.accent == choice,
                            )
                            .clicked()
                                && app.settings.accent != choice
                            {
                                app.settings.accent = choice;
                                changed = true;
                            }
                        }
                    });
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Cover colour",
                "Colour from album art: tint pages and the player with the playing cover.",
                |ui| {
                    if widgets::switch(ui, &palette, &mut app.settings.accent_from_art).changed() {
                        changed = true;
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Compact library",
                "Names only in the sidebar, without covers.",
                |ui| {
                    if widgets::switch(ui, &palette, &mut app.settings.compact_library).changed() {
                        changed = true;
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Compact tracks",
                "One-line rows without covers in track tables.",
                |ui| {
                    if widgets::switch(ui, &palette, &mut app.settings.compact_tracks).changed() {
                        changed = true;
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Interface zoom",
                "Ctrl+Plus and Ctrl+Minus work anywhere; Ctrl+0 resets.",
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let mut zoom = app.settings.zoom;
                        if theme::soft_button(ui, &palette, None, "-", false).clicked() {
                            zoom = (zoom - 0.1).max(0.5);
                        }
                        theme::text(
                            ui,
                            format!("{:.0}%", zoom * 100.0),
                            theme::medium(13.5),
                            palette.text,
                        );
                        if theme::soft_button(ui, &palette, None, "+", false).clicked() {
                            zoom = (zoom + 0.1).min(2.5);
                        }
                        if (zoom - app.settings.zoom).abs() > 0.001 {
                            app.settings.zoom = zoom;
                            ui.ctx().set_zoom_factor(zoom);
                            app.mark_settings_dirty();
                        }
                    });
                },
            );
        },
    );

    section(
        ui,
        &palette,
        "Winamp skins",
        &["winamp", "skin", "mini player", "always on top", "size"],
        &query,
        |ui| {
            search_row(
                ui,
                &query,
                &palette,
                "Mini player",
                &format!(
                    "Oxidify becomes a small player that wears classic Winamp skins (.wsz files); the logo in the skin, or {}, brings this window back. Drop a skin on either window to add it.",
                    super::keys::winamp_chord()
                ),
                |ui| {
                    if theme::pill_button(ui, &palette, "Switch to it", true).clicked() {
                        app.actions.push(Action::ToggleWinampWindow);
                    }
                },
            );
            let folder = app.dirs.skins_dir();
            app.winamp.refresh_choices(ui.ctx(), &folder);
            search_row(
                ui,
                &query,
                &palette,
                "Skin",
                &format!(
                    "Skins in {} are listed here. Thousands more are at the Winamp Skin Museum.",
                    folder.display()
                ),
                |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if theme::soft_button(ui, &palette, Some(Icon::Globe), "Skin Museum", false)
                            .clicked()
                        {
                            app.actions
                                .push(Action::OpenUrl("https://skins.webamp.org/".into()));
                        }
                        if theme::soft_button(
                            ui,
                            &palette,
                            Some(Icon::ExternalLink),
                            "Open folder",
                            false,
                        )
                        .clicked()
                        {
                            app.actions.push(Action::OpenSkinsFolder);
                        }
                    });
                },
            );
            let choices = std::mem::take(&mut app.winamp.choices);
            let mut options: Vec<(usize, &str)> = vec![(0, "Oxidify")];
            options.extend(
                choices
                    .iter()
                    .enumerate()
                    .map(|(index, choice)| (index + 1, choice.label())),
            );
            let current = app
                .settings
                .skin
                .as_deref()
                .and_then(|name| choices.iter().position(|choice| choice.name == name))
                .map_or(0, |index| index + 1);
            if let Some(picked) = widgets::chips(ui, &palette, &options, current)
                && picked != current
            {
                let name = picked
                    .checked_sub(1)
                    .map(|index| choices[index].name.clone());
                app.actions.push(Action::SetSkin(name));
            }
            drop(options);
            app.winamp.choices = choices;
            ui.add_space(4.0);
            search_row(
                ui,
                &query,
                &palette,
                "Size",
                "Screen pixels per skin pixel, always a whole number so the pixels stay crisp.",
                |ui| {
                    let scale = crate::winamp::WinampState::scale(
                        &app.settings,
                        ui.ctx().pixels_per_point(),
                    );
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for candidate in 1..=crate::winamp::MAX_SCALE {
                            let label = format!("{candidate}x");
                            if theme::soft_button(ui, &palette, None, &label, candidate == scale)
                                .clicked()
                                && candidate != scale
                            {
                                app.actions.push(Action::SetSkinScale(candidate as u8));
                            }
                        }
                    });
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Always on top",
                "Keep the Winamp window above everything else.",
                |ui| {
                    let mut on_top = app.settings.winamp_on_top;
                    if widgets::switch(ui, &palette, &mut on_top).changed() {
                        app.actions.push(Action::ToggleWinampOnTop);
                    }
                },
            );
        },
    );

    section(
        ui,
        &palette,
        "Equalizer",
        &[
            "equalizer",
            "eq",
            "preamp",
            "preset",
            "band",
            "balance",
            "mono",
        ],
        &query,
        |ui| {
            search_row(
                ui,
                &query,
                &palette,
                "Equalizer",
                "Ten bands over the music played on this computer. Speakers and phones across the room play what Spotify sends them.",
                |ui| {
                    let mut on = app.settings.eq_on;
                    if widgets::switch(ui, &palette, &mut on).changed() {
                        app.actions.push(Action::ToggleEq);
                    }
                },
            );
            let names: Vec<(usize, &str)> = crate::eq::PRESETS
                .iter()
                .enumerate()
                .map(|(index, preset)| (index, preset.name))
                .collect();
            let current = crate::eq::PRESETS
                .iter()
                .position(|preset| preset.bands_db == app.settings.eq_bands_db)
                .unwrap_or(usize::MAX);
            if let Some(picked) = widgets::chips(ui, &palette, &names, current) {
                app.actions.push(Action::ApplyEqPreset(picked));
            }
            ui.add_space(10.0);
            eq_curve(ui, &palette, &crate::app::eq_settings(&app.settings));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let on = app.settings.eq_on;
                let mut preamp = app.settings.eq_preamp_db;
                if eq_slider(ui, &palette, "Pre", &mut preamp, 0.0, on) {
                    app.actions.push(Action::SetEqPreamp(preamp));
                }
                for (band, hz) in crate::eq::BANDS.iter().enumerate() {
                    let mut gain = app.settings.eq_bands_db[band];
                    if eq_slider(
                        ui,
                        &palette,
                        &hertz(*hz),
                        &mut gain,
                        crate::eq::RANGE_DB,
                        on,
                    ) {
                        app.actions.push(Action::SetEqBand(band, gain));
                    }
                }
            });
        },
    );

    section(
        ui,
        &palette,
        "Storage",
        &[
            "storage",
            "cache",
            "artwork",
            "sign-in",
            "credentials",
            "library",
        ],
        &query,
        |ui| {
            search_row(
                ui,
                &query,
                &palette,
                "Library cache",
                &format!(
                    "Playlists are kept in {}",
                    app.dirs.playlist_cache_dir().display()
                ),
                |ui| {
                    if theme::soft_button(
                        ui,
                        &palette,
                        Some(Icon::Trash),
                        "Clear library cache",
                        false,
                    )
                    .clicked()
                    {
                        app.actions.push(Action::ClearLibraryCache);
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Artwork cache",
                &format!("Covers are kept in {}", app.dirs.art_cache_dir().display()),
                |ui| {
                    if theme::soft_button(ui, &palette, Some(Icon::Trash), "Clear artwork", false)
                        .clicked()
                    {
                        app.actions.push(Action::ClearArtCache);
                    }
                },
            );
            search_row(
                ui,
                &query,
                &palette,
                "Audio cache",
                &format!("Audio is kept in {}", app.dirs.audio_cache_dir().display()),
                |_| {},
            );
            search_row(
                ui,
                &query,
                &palette,
                "Sign-in",
                &format!(
                    "Credentials are kept in {}",
                    app.dirs.credentials_dir().display()
                ),
                |_| {},
            );
        },
    );

    section(
        ui,
        &palette,
        "About",
        &[
            "about",
            "version",
            "update",
            "release notes",
            "keyboard shortcuts",
            "source code",
        ],
        &query,
        |ui| {
            ui.horizontal(|ui| {
                let (logo, _) = ui.allocate_exact_size(Vec2::splat(40.0), egui::Sense::hover());
                theme::brand_logo(ui, logo.center(), 40.0);
                ui.vertical(|ui| {
                    theme::text(
                        ui,
                        format!("Oxidify {}", env!("CARGO_PKG_VERSION")),
                        theme::semibold(15.0),
                        palette.text,
                    );
                    theme::text(
                        ui,
                        "Built with Rust, egui, and librespot. Not affiliated with Spotify.",
                        theme::regular(13.0),
                        palette.secondary,
                    );
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(8.0);
                let check_label = if app.update_checking {
                    "Checking…"
                } else {
                    "Check for updates"
                };
                if ui
                    .add_enabled_ui(app.can_check_for_updates(), |ui| {
                        theme::soft_button(ui, &palette, Some(Icon::Refresh), check_label, false)
                    })
                    .inner
                    .clicked()
                {
                    app.actions.push(Action::CheckForUpdates);
                }
                match app.update_status() {
                    Some(status @ (UpdateStatus::Manual | UpdateStatus::Available)) => {
                        let (icon, label) = if status == UpdateStatus::Available {
                            (None, "Download update")
                        } else {
                            (Some(Icon::ExternalLink), "Open release downloads")
                        };
                        if theme::soft_button(ui, &palette, icon, label, false).clicked() {
                            app.actions.push(Action::DownloadUpdate);
                        }
                    }
                    Some(UpdateStatus::Downloading) => {
                        ui.label("Downloading the update…");
                    }
                    Some(UpdateStatus::Ready) => {
                        ui.label("Update ready. Quit Oxidify to install it.");
                    }
                    None => {}
                }
                if theme::soft_button(
                    ui,
                    &palette,
                    Some(Icon::ExternalLink),
                    "Release notes",
                    false,
                )
                .clicked()
                {
                    app.actions
                        .push(Action::OpenUrl(RELEASE_NOTES_URL.to_owned()));
                }
                if theme::soft_button(ui, &palette, Some(Icon::Info), "Keyboard shortcuts", false)
                    .clicked()
                {
                    app.actions.push(Action::ShowDialog(Dialog::Shortcuts));
                }
                if theme::soft_button(ui, &palette, Some(Icon::ExternalLink), "Source code", false)
                    .clicked()
                {
                    ui.ctx()
                        .open_url(egui::OpenUrl::new_tab(env!("CARGO_PKG_REPOSITORY")));
                }
            });
        },
    );

    ui.data_mut(|data| data.insert_temp(dirty_id, playback_dirty));
    if changed {
        app.actions.push(Action::SettingsChanged);
    }
}

fn youtube_cookies_row(app: &mut App, ui: &mut egui::Ui, query: &str, palette: &Palette) {
    let description = if app.youtube_cookies {
        "Added. yt-dlp signs in to YouTube with them. Kept in the credentials folder; Spotify, native search and Piped never get them."
    } else {
        "Optional. If YouTube makes yt-dlp confirm you're not a bot, export cookies.txt from a browser signed in to YouTube, then paste its path or drop the file here. Only youtube.com cookies are kept."
    };
    search_row(ui, query, palette, "YouTube cookies", description, |ui| {
        let dropped = ui.ctx().input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path())
                .find(|path| crate::alternate::is_cookies_file(path))
                .map(std::path::Path::to_path_buf)
        });
        if let Some(path) = dropped {
            app.actions.push(Action::ImportYoutubeCookies(path));
        }
        if app.youtube_cookies {
            if theme::soft_button(ui, palette, Some(Icon::Trash), "Remove", false).clicked() {
                app.actions.push(Action::RemoveYoutubeCookies);
            }
            return;
        }
        let response = Frame::new()
            .fill(palette.surface)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.youtube_cookies_path)
                        .hint_text(egui::RichText::new("cookies.txt path").color(palette.dim))
                        .font(theme::regular(13.0))
                        .frame(egui::Frame::NONE)
                        .desired_width(160.0),
                )
            })
            .inner;
        let path = app.youtube_cookies_path.trim().trim_matches('"');
        let submitted =
            response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let clicked = ui
            .add_enabled_ui(!path.is_empty(), |ui| {
                theme::soft_button(ui, palette, None, "Add", false)
            })
            .inner
            .clicked();
        if (clicked || submitted) && !path.is_empty() {
            app.actions
                .push(Action::ImportYoutubeCookies(std::path::PathBuf::from(path)));
        }
    });
}

/// A band's frequency the short way: 60, 170, 1K, 16K.
fn hertz(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{}K", (hz / 1000.0).round() as u32)
    } else {
        format!("{}", hz.round() as u32)
    }
}

/// One vertical slider in the app's own style: the track filled from
/// 0 dB, the handle in the middle when flat, a double-click to put it
/// back there. Returns whether it moved.
fn eq_slider(
    ui: &mut egui::Ui,
    palette: &Palette,
    label: &str,
    value: &mut f32,
    ceiling: f32,
    on: bool,
) -> bool {
    use egui::{Rect, Stroke, pos2, vec2};
    let range = crate::eq::RANGE_DB;
    ui.vertical(|ui| {
        let (rect, response) =
            ui.allocate_exact_size(vec2(30.0, 118.0), egui::Sense::click_and_drag());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let track = Rect::from_center_size(rect.center(), vec2(4.0, rect.height() - 20.0));
        let y_of = |db: f32| track.bottom() - (db + range) / (2.0 * range) * track.height();
        let mut changed = false;
        if response.double_clicked() {
            *value = 0.0;
            changed = true;
        } else if (response.dragged() || response.clicked())
            && let Some(pos) = response.interact_pointer_pos()
        {
            let db = (track.bottom() - pos.y) / track.height() * 2.0 * range - range;
            let db = (db.clamp(-range, ceiling) * 10.0).round() / 10.0;
            if db != *value {
                *value = db;
                changed = true;
            }
        }
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            painter.rect_filled(track, 2.0, palette.surface_active);
            let fill = if on { palette.accent } else { palette.dim };
            let (top, bottom) = (y_of(value.max(0.0)), y_of(value.min(0.0)));
            painter.rect_filled(
                Rect::from_min_max(pos2(track.left(), top), pos2(track.right(), bottom)),
                2.0,
                fill,
            );
            painter.hline(
                (track.left() - 3.0)..=(track.right() + 3.0),
                y_of(0.0),
                Stroke::new(1.0, palette.dim),
            );
            let handle = pos2(track.center().x, y_of(*value));
            painter.circle_filled(handle, 7.0, palette.text);
            if response.hovered() || response.dragged() {
                painter.text(
                    pos2(track.center().x, rect.top() + 2.0),
                    egui::Align2::CENTER_TOP,
                    format!("{value:+.1}"),
                    theme::regular(11.0),
                    palette.secondary,
                );
            }
        }
        theme::text(ui, label, theme::regular(11.5), palette.secondary);
        changed
    })
    .inner
}

/// The equalizer's response over the audible range, the bands marked on
/// it: the shape says what a row of numbers cannot.
fn eq_curve(ui: &mut egui::Ui, palette: &Palette, settings: &crate::eq::EqSettings) {
    use egui::{Shape, Stroke, pos2, vec2};
    let width = ui.available_width().min(720.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 120.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, theme::RADIUS as f32, palette.surface);
    let plot = rect.shrink2(vec2(10.0, 12.0));
    let (low, high) = (20f32.log10(), 20_000f32.log10());
    let x_of = |hz: f32| plot.left() + (hz.log10() - low) / (high - low) * plot.width();
    let y_of = |db: f32| {
        plot.center().y
            - db.clamp(-crate::eq::RANGE_DB, crate::eq::RANGE_DB) / crate::eq::RANGE_DB
                * plot.height()
                / 2.0
    };
    for db in [-12.0, -6.0, 0.0, 6.0, 12.0] {
        let color = if db == 0.0 {
            palette.dim
        } else {
            palette.outline
        };
        painter.hline(plot.x_range(), y_of(db), Stroke::new(1.0, color));
    }
    for hz in crate::eq::BANDS {
        painter.vline(x_of(hz), plot.y_range(), Stroke::new(1.0, palette.outline));
    }
    let curve = settings.curve();
    let points: Vec<egui::Pos2> = (0..=240)
        .map(|step| {
            let t = step as f32 / 240.0;
            let hz = 10f32.powf(low + t * (high - low));
            pos2(plot.left() + t * plot.width(), y_of(curve.db_at(hz)))
        })
        .collect();
    let color = if settings.on {
        palette.accent
    } else {
        palette.dim
    };
    painter.add(Shape::line(points, Stroke::new(2.0, color)));
    for (hz, db) in crate::eq::BANDS.iter().zip(settings.bands_db) {
        painter.circle_filled(pos2(x_of(*hz), y_of(db + settings.preamp_db)), 3.0, color);
    }
}
