//! The now-playing bar along the bottom of the window.

use egui::{Align, Frame, Layout, Margin, Rect, Sense, UiBuilder, Vec2, pos2, vec2};

use crate::app::{App, NowPlaying};
use crate::model::{Action, DragTrack, Page};
use crate::player::{Playback, RepeatMode};
use crate::theme::{self, Icon};
use crate::util;

use super::widgets::{SliderEvent, thin_slider, thin_slider_with_scroll};

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let tint = app.now_playing_tint();
    // The bar sits on the window ground under the panels, taking a trace
    // of the playing cover's colour.
    let target = match tint {
        Some(tint) => super::blend(palette.window, tint, 0.12),
        None => palette.window,
    };
    // One song's colour fades into the next's instead of jumping.
    let fill =
        super::widgets::animate_color(ui.ctx(), egui::Id::unique("player-bar-tint"), target, 0.6);
    egui::Panel::bottom("player-bar")
        .exact_size(theme::PLAYER_BAR_HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(fill)
                .inner_margin(Margin::symmetric(16, 0)),
        )
        .show(ui, |ui| {
            let rect = ui.max_rect();
            let now = app.now_playing();
            let width = rect.width();
            let side = (width * 0.3)
                .clamp(200.0, 420.0)
                .min(((width - 200.0) / 2.0).max(0.0));
            let cy = rect.center().y;
            let left = Rect::from_min_max(rect.min, pos2(rect.left() + side, rect.bottom()));
            let center = Rect::from_min_max(
                pos2(rect.left() + side, rect.top()),
                pos2(rect.right() - side, rect.bottom()),
            );

            // egui's cross-axis centring is unreliable across nested layouts of
            // mixed heights, so each region is placed in an explicit band that
            // is sized to its content and centred on the bar's midline.
            if left.width() >= 64.0 {
                now_playing_block(app, ui, left, now.as_ref());
            }

            transport(app, ui, now.as_ref(), center);

            let right_band =
                Rect::from_min_size(pos2(rect.right() - side, cy - 15.0), vec2(side, 30.0));
            let mut right_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(right_band)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            if side >= 2.0 * (18.0 + theme::ICON_BUTTON_PAD) + 14.0 {
                extras(app, &mut right_ui, now.as_ref());
            }
        });
}

fn now_playing_block(app: &mut App, ui: &mut egui::Ui, region: Rect, now: Option<&NowPlaying>) {
    let palette = app.palette;
    let cy = region.center().y;
    let cover_rect = Rect::from_min_size(pos2(region.left() + 4.0, cy - 28.0), Vec2::splat(56.0));

    // The band the words sit in comes from the fonts in use, not a guess:
    // a title row, a gap, and a row of names, centred on the bar.
    let (title_height, names_height) = ui.ctx().fonts_mut(|fonts| {
        (
            fonts.row_height(&theme::medium(14.0)),
            fonts.row_height(&theme::regular(12.0)),
        )
    });
    let band = (title_height + 2.0 + names_height).ceil();
    let Some(now) = now else {
        super::widgets::paint_cover(ui, &palette, None, cover_rect, 6.0, Icon::Music);
        if region.width() < 154.0 {
            return;
        }
        let text_left = cover_rect.right() + 12.0;
        let text_rect = Rect::from_min_size(
            pos2(text_left, cy - band / 2.0),
            vec2((region.right() - text_left - 8.0).max(40.0), band),
        );
        let mut text_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        text_ui.spacing_mut().item_spacing.y = 2.0;
        theme::text(
            &mut text_ui,
            "Nothing playing",
            theme::medium(14.0),
            palette.secondary,
        );
        theme::text(
            &mut text_ui,
            "Pick a song, album, or playlist",
            theme::regular(12.0),
            palette.dim,
        );
        return;
    };

    super::widgets::paint_cover(
        ui,
        &palette,
        now.art_small.as_deref().or(now.art_url.as_deref()),
        cover_rect,
        6.0,
        Icon::Music,
    );
    let cover_response = ui
        .interact(
            cover_rect,
            egui::Id::unique("now-playing-cover"),
            Sense::click_and_drag(),
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    // Hovering the cover offers the Now Playing view from its corner, the
    // way the official client's cover does; the rest of the cover still
    // opens the album.
    if (cover_response.hovered() || ui.rect_contains_pointer(cover_rect.expand(4.0)))
        && !app.show_now_playing_panel
    {
        let expand_rect = Rect::from_center_size(
            pos2(cover_rect.right() - 11.0, cover_rect.top() + 11.0),
            Vec2::splat(22.0),
        );
        let expand = ui.interact(
            expand_rect,
            egui::Id::unique("now-playing-expand"),
            Sense::click(),
        );
        let lifted = expand.hovered();
        ui.painter().circle_filled(
            expand_rect.center(),
            if lifted { 11.0 } else { 10.0 },
            egui::Color32::from_black_alpha(if lifted { 200 } else { 150 }),
        );
        theme::paint_icon(
            ui,
            Icon::ChevronUp,
            expand_rect,
            14.0,
            if lifted {
                egui::Color32::WHITE
            } else {
                palette.secondary
            },
        );
        if expand
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text("Now Playing view")
            .clicked()
        {
            app.actions.push(Action::ToggleNowPlayingPanel);
        }
    }
    if !now.is_episode && cover_response.drag_started_by(egui::PointerButton::Primary) {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragTrack {
                uri: now.uri.clone(),
                title: now.title.clone(),
                image: now.art_small.clone().or_else(|| now.art_url.clone()),
                from: None,
            },
        );
    }
    if cover_response.clicked()
        && !app
            .actions
            .iter()
            .any(|action| matches!(action, Action::ToggleNowPlayingPanel))
    {
        if let Some(id) = &now.album_id {
            app.actions.push(Action::Open(Page::Album(id.clone())));
        } else if let Some(id) = &now.show_id {
            app.actions.push(Action::Open(Page::Show(id.clone())));
        }
    }
    if region.width() < 154.0 {
        cover_response.on_hover_text(&now.title);
        return;
    }
    let heart_width = if now.is_episode { 0.0 } else { 42.0 };
    let text_left = cover_rect.right() + 12.0;
    let text_width = (region.right() - text_left - heart_width).max(40.0);
    let text_rect = Rect::from_min_size(pos2(text_left, cy - band / 2.0), vec2(text_width, band));
    let info_response = ui.interact(
        text_rect,
        egui::Id::unique("now-playing-info"),
        Sense::click_and_drag(),
    );
    if !now.is_episode && info_response.drag_started_by(egui::PointerButton::Primary) {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragTrack {
                uri: now.uri.clone(),
                title: now.title.clone(),
                image: now.art_small.clone().or_else(|| now.art_url.clone()),
                from: None,
            },
        );
    }
    let mut text_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::top_down(Align::Min)),
    );
    // The clip keeps long names from running under the controls; it is
    // loose vertically so a fallback face taller than Inter, or a row
    // rounded up to whole pixels, never cuts the glyphs.
    text_ui.set_clip_rect(text_rect.expand2(vec2(0.0, 8.0)).intersect(ui.clip_rect()));
    text_ui.spacing_mut().item_spacing.y = 2.0;
    text_ui.spacing_mut().interact_size.y = names_height;
    let title_response = theme::link(&mut text_ui, &now.title, theme::medium(14.0), palette.text);
    if title_response.clicked() {
        if let Some(id) = &now.album_id {
            app.actions.push(Action::Open(Page::Album(id.clone())));
        } else if let Some(id) = &now.show_id {
            app.actions.push(Action::Open(Page::Show(id.clone())));
        }
    }
    let subtitle_response = if now.is_episode {
        let response = theme::link(
            &mut text_ui,
            &now.subtitle,
            theme::regular(12.0),
            palette.secondary,
        );
        if response.clicked()
            && let Some(id) = &now.show_id
        {
            app.actions.push(Action::Open(Page::Show(id.clone())));
        }
        response
    } else {
        // Top-aligned, so the names sit under the title whatever height
        // egui gives the row; a centred row hung below the band and the
        // names were cut in half.
        text_ui
            .horizontal_top(|ui| {
                ui.set_max_width(text_width);
                ui.spacing_mut().item_spacing.x = 0.0;
                for (index, artist) in now.artists.iter().enumerate() {
                    if index > 0 {
                        theme::text(ui, ", ", theme::regular(12.0), palette.secondary);
                    }
                    let response = theme::link(
                        ui,
                        artist.name.clone(),
                        theme::regular(12.0),
                        palette.secondary,
                    );
                    if response.clicked()
                        && let Some(id) = artist.id.clone()
                    {
                        app.actions.push(Action::Open(Page::Artist(id)));
                    }
                }
            })
            .response
    };
    // The playing thing answers the same right-click menu as a table row,
    // from the cover, the empty space around the words, or the words.
    let item = app.now_playing_item();
    if let Some(item) = &item {
        // Playing from a playlist of one's own, the menu can take the song
        // out of it, as a row of that playlist would.
        for response in [
            &cover_response,
            &info_response,
            &title_response,
            &subtitle_response,
        ] {
            egui::Popup::context_menu(response)
                .frame(super::widgets::menu_frame(&palette))
                .show(|ui| super::widgets::now_playing_menu(ui, app, item));
        }
    }

    if !now.is_episode {
        let in_library = app.in_library(&now.uri);
        // Sit the control just past the actual text, not at the region's
        // far edge, so it stays visually attached to the title.
        let natural = {
            let title =
                ui.painter()
                    .layout_no_wrap(now.title.clone(), theme::medium(14.0), palette.text);
            let subtitle = ui.painter().layout_no_wrap(
                now.subtitle.clone(),
                theme::regular(12.0),
                palette.secondary,
            );
            title.size().x.max(subtitle.size().x).min(text_width)
        };
        let heart_x = (text_left + natural + 21.0).min(region.right() - 21.0);
        let heart_rect = Rect::from_center_size(pos2(heart_x, cy), Vec2::splat(30.0));
        let mut heart_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(heart_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        match &item {
            Some(item) => {
                super::widgets::liked_control(&mut heart_ui, app, item, 17.0, palette.secondary);
            }
            // Before the track's details are in, the plain toggle still works.
            None => {
                if theme::liked_button(&mut heart_ui, &palette, in_library, 17.0, palette.secondary)
                    .clicked()
                {
                    app.actions.push(Action::ToggleSaved(now.uri.clone()));
                }
            }
        }
    }
}

fn recovery_reason(error: &str) -> &'static str {
    if error.starts_with("No confident match for ") {
        "No confident recording match was found."
    } else if error == "No compatible direct audio available for this recording." {
        "No compatible audio was found for this recording."
    } else if error.contains("Matched audio needs a full download.") {
        "This recording needs a full download. In Settings → Playback, choose Quality and apply it, then retry."
    } else if error.starts_with("Couldn't decode audio") || error == "Couldn't read matched audio."
    {
        "The recording could not be decoded or read."
    } else if error == "Couldn't fetch matched audio." {
        "The recording could not be fetched."
    } else if error.starts_with("Couldn't start audio") {
        "The audio output could not be started."
    } else {
        "Audio could not start or stopped unexpectedly."
    }
}

fn transport(app: &mut App, ui: &mut egui::Ui, now: Option<&NowPlaying>, region: Rect) {
    let palette = app.palette;
    // Everything here is placed with explicit rects: egui's implicit rows
    // centre each widget in the row height known when it is added, which
    // left earlier icons riding high next to the play disc.
    //
    // The buttons row (36) and the progress row (~15, after a 6px gap) form
    // one cluster, centred as a group in the 88px bar: the buttons sit 8px
    // above the bar's midline and the progress row 23px below it. Measured
    // on screen this puts equal breathing room above and beneath the
    // cluster.
    let cy = region.center().y - 8.0;
    let enabled = now.is_some_and(|now| now.can_control);
    let playable = now.is_none_or(|now| now.can_control);
    let playing = now.is_some_and(|now| now.playing);
    let loading = now.is_some_and(|now| now.loading);
    let starting = app.alternate_local()
        && !app.demo_local_interaction()
        && now.is_some_and(|now| now.local)
        && matches!(app.local.playback, Playback::Loading | Playback::Playing)
        && !app.local.alternate_pcm_started;
    let failure = if app.alternate_local()
        && app.local.alternate_terminal_failure
        && app.local.playback == Playback::Paused
        && now.is_some_and(|now| now.local)
        && !loading
        && !app.any_play_pending()
    {
        app.local
            .error
            .clone()
            .zip(app.local.track.as_ref().map(|track| track.uri.clone()))
    } else {
        None
    };
    let shuffle = app.playing_context_shuffle();
    let repeat = now.map_or(app.wanted_repeat(), |now| now.repeat);
    let dim = if enabled {
        palette.secondary
    } else {
        palette.dim
    };

    // Button widths: icon buttons occupy icon size + 12; the disc is 36.
    let widths = [29.0, 30.0, 36.0, 30.0, 29.0];
    let gap = 10.0;
    let total: f32 = widths.iter().sum::<f32>() + gap * 4.0;
    let mut x = region.center().x - total / 2.0;
    let mut slot = |width: f32| {
        let rect = Rect::from_center_size(pos2(x + width / 2.0, cy), vec2(width, 36.0));
        x += width + gap;
        rect
    };
    let centered = |ui: &mut egui::Ui, rect: Rect| {
        ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        )
    };

    let mode_dim = if playable {
        palette.secondary
    } else {
        palette.dim
    };
    let shuffle_color = if shuffle && playable {
        palette.accent
    } else {
        mode_dim
    };
    let mut cell = centered(ui, slot(widths[0]));
    if !playable {
        cell.disable();
    }
    if theme::icon_button(
        &mut cell,
        Icon::Shuffle,
        17.0,
        shuffle_color,
        if shuffle {
            palette.accent_hover
        } else {
            palette.text
        },
        if shuffle { "Shuffle off" } else { "Shuffle on" },
    )
    .clicked()
    {
        app.actions.push(Action::ToggleShuffle);
    }

    let mut cell = centered(ui, slot(widths[1]));
    if !enabled {
        cell.disable();
    }
    if theme::icon_button(
        &mut cell,
        Icon::SkipBackFilled,
        18.0,
        dim,
        palette.text,
        "Previous",
    )
    .clicked()
    {
        app.actions.push(Action::Previous);
    }

    let disc = slot(widths[2]);
    if (loading || app.any_play_pending()) && !starting {
        let spot = Rect::from_center_size(disc.center(), Vec2::splat(36.0));
        theme::paint_gradient(ui, palette.gradient(), spot, spot, 18.0);
        let mut cell = centered(ui, disc);
        theme::spinner(&mut cell, 22.0, palette.on_accent);
    } else {
        let icon = if playing || starting {
            Icon::PauseFilled
        } else {
            Icon::PlayFilled
        };
        let mut cell = centered(ui, disc);
        if !playable || failure.is_some() {
            cell.disable();
        }
        if theme::accent_button(
            &mut cell,
            &palette,
            icon,
            36.0,
            if starting {
                "Cancel starting audio"
            } else if playing {
                "Pause"
            } else {
                "Play"
            },
        )
        .clicked()
        {
            app.actions.push(Action::TogglePlay);
        }
    }

    let mut cell = centered(ui, slot(widths[3]));
    if !enabled {
        cell.disable();
    }
    if theme::icon_button(
        &mut cell,
        Icon::SkipForwardFilled,
        18.0,
        dim,
        palette.text,
        "Next",
    )
    .clicked()
    {
        app.actions.push(Action::Next);
    }

    let (repeat_icon, repeat_color, tooltip) = match repeat {
        RepeatMode::Off => (Icon::Repeat, mode_dim, "Repeat"),
        RepeatMode::Context => (Icon::Repeat, palette.accent, "Repeat one"),
        RepeatMode::Track => (Icon::Repeat1, palette.accent, "Repeat off"),
    };
    let repeat_color = if playable { repeat_color } else { mode_dim };
    let mut cell = centered(ui, slot(widths[4]));
    if !playable {
        cell.disable();
    }
    if theme::icon_button(
        &mut cell,
        repeat_icon,
        17.0,
        repeat_color,
        if repeat == RepeatMode::Off {
            palette.text
        } else {
            palette.accent_hover
        },
        tooltip,
    )
    .clicked()
    {
        app.actions.push(Action::CycleRepeat);
    }

    // Progress row, just below the buttons (disc bottom + 6px gap + half of
    // the time text's line height).
    let row_cy = cy + 31.0;
    if let Some((error, uri)) = failure {
        let recovery_rect =
            Rect::from_center_size(pos2(region.center().x, row_cy), vec2(region.width(), 26.0));
        let mut recovery = ui.new_child(
            UiBuilder::new()
                .max_rect(recovery_rect)
                .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
        );
        recovery.set_clip_rect(recovery_rect.intersect(ui.clip_rect()));
        recovery.menu_button(egui::RichText::new("Playback failed · Options").size(11.0).color(palette.danger), |ui| {
            ui.set_max_width(260.0);
            ui.label(recovery_reason(&error));
            ui.label("Retry, choose another song, or check Playback in Settings.");
            let revision = app.local.queue_revision;
            if ui.button("Retry").clicked() {
                app.actions.push(Action::RetryFailedAlternate {
                    revision,
                    uri: uri.clone(),
                    error: error.clone(),
                });
                ui.close();
            }
            let review = app.failed_alternate_row().is_some();
            if ui.add_enabled(review, egui::Button::new("Review recording")).clicked() {
                app.actions.push(Action::ReviewFailedAlternate { revision, uri, error });
                ui.close();
            }
            if !review {
                ui.label("Review unavailable: the original playlist row cannot be verified or the playlist is updating. Open the playlist to review it.");
            }
        });
        return;
    }
    if starting {
        ui.painter().text(
            pos2(region.center().x, row_cy),
            egui::Align2::CENTER_CENTER,
            "Starting audio",
            theme::regular(11.5),
            palette.secondary,
        );
        return;
    }
    let slider_width = (region.width() - 120.0).clamp(0.0, 620.0);
    let (position, duration) = now
        .map(|now| (now.position_ms, now.duration_ms))
        .unwrap_or((0, 0));
    let shown_position = match app.seek_preview {
        Some(fraction) => (fraction * duration as f32) as u32,
        None => position,
    };
    let time_color = if now.is_some() {
        palette.secondary
    } else {
        palette.dim
    };
    let slider_left = region.center().x - slider_width / 2.0;
    ui.painter().text(
        pos2(slider_left - 8.0, row_cy),
        egui::Align2::RIGHT_CENTER,
        util::format_duration_ms(shown_position),
        theme::regular(11.5),
        time_color,
    );
    let slider_rect =
        Rect::from_center_size(pos2(region.center().x, row_cy), vec2(slider_width, 16.0));
    let mut slider_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(slider_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let fraction = if duration > 0 {
        position as f32 / duration as f32
    } else {
        0.0
    };
    match thin_slider(
        &mut slider_ui,
        &palette,
        egui::Id::unique("seek-slider"),
        fraction,
        slider_width,
    ) {
        SliderEvent::Dragging(value) => app.seek_preview = Some(value),
        SliderEvent::Committed(value) => {
            app.seek_preview = None;
            if duration > 0 {
                app.actions
                    .push(Action::Seek((value * duration as f32) as u32));
            }
        }
        SliderEvent::None => {}
    }
    ui.painter().text(
        pos2(slider_left + slider_width + 8.0, row_cy),
        egui::Align2::LEFT_CENTER,
        util::format_duration_ms(duration),
        theme::regular(11.5),
        time_color,
    );
}

fn extras(app: &mut App, ui: &mut egui::Ui, now: Option<&NowPlaying>) {
    let palette = app.palette;
    ui.spacing_mut().item_spacing.x = 6.0;
    let button = 18.0 + theme::ICON_BUTTON_PAD;
    let slider_width = (ui.available_width() - 3.0 * (button + 6.0) - 12.0).min(92.0);
    // From the right edge in, the order the official client keeps: the
    // mini player, volume, the device, the queue, lyrics, Now Playing.
    if theme::icon_button(
        ui,
        Icon::Shrink,
        18.0,
        palette.secondary,
        palette.text,
        super::keys::MINI_PLAYER_TIP,
    )
    .clicked()
    {
        app.actions.push(Action::ToggleWinampWindow);
    }
    ui.add_space(2.0);
    let volume = now
        .map(|now| now.volume_percent)
        .unwrap_or_else(|| crate::app::volume_to_percent(app.local.volume));
    let shown = match app.volume_preview {
        Some(fraction) => (fraction * 100.0).round() as u8,
        None => volume,
    };
    let adjustable = app.can_set_volume();
    if !adjustable {
        app.volume_preview = None;
    }
    let controls = ui.add_enabled_ui(adjustable, |ui| {
        let slider = if slider_width >= 40.0 {
            thin_slider_with_scroll(
                ui,
                &palette,
                egui::Id::unique("volume-slider"),
                shown as f32 / 100.0,
                slider_width,
                true,
            )
        } else {
            SliderEvent::None
        };
        match slider {
            SliderEvent::Dragging(value) => {
                app.volume_preview = Some(value);
                // Local volume is cheap to apply continuously; remote goes on release.
                if now.is_none_or(|now| now.local) {
                    app.actions
                        .push(Action::PreviewVolume((value * 100.0).round() as u8));
                }
            }
            SliderEvent::Committed(value) => {
                app.volume_preview = None;
                app.actions
                    .push(Action::SetVolume((value * 100.0).round() as u8));
            }
            SliderEvent::None => {}
        }
        let volume_icon = match shown {
            0 => Icon::VolumeX,
            1..=33 => Icon::Volume,
            34..=66 => Icon::Volume1,
            _ => Icon::Volume2,
        };
        if theme::icon_button(
            ui,
            volume_icon,
            18.0,
            palette.secondary,
            palette.text,
            if shown == 0 { "Unmute" } else { "Mute" },
        )
        .clicked()
        {
            app.actions.push(Action::ToggleMute);
        }
    });
    if !adjustable {
        ui.interact(
            controls.response.rect,
            egui::Id::unique("volume-fixed"),
            egui::Sense::hover(),
        )
        .on_hover_text("This device's volume can't be changed from Oxidify");
    }
    if ui.available_width() < button + 4.0 {
        return;
    }
    ui.add_space(4.0);
    let remote = now.is_some_and(|now| !now.local);
    let icon = now
        .filter(|now| !now.local)
        .and_then(|now| now.device_kind.as_deref())
        .map_or(Icon::Speaker, super::devices::device_icon);
    let devices = theme::icon_button(
        ui,
        icon,
        18.0,
        if remote {
            palette.accent
        } else {
            palette.secondary
        },
        palette.text,
        "Connect to a device",
    );
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::unique(super::devices::BUTTON_RECT_ID),
            devices.rect,
        )
    });
    if devices.clicked() {
        app.actions.push(Action::ToggleDevicesPopup);
    }
    let queue_open = app.show_queue_panel || matches!(app.page(), Page::Queue);
    if ui.available_width() >= button
        && theme::icon_button(
            ui,
            Icon::ListVideo,
            18.0,
            if queue_open {
                palette.accent
            } else {
                palette.secondary
            },
            palette.text,
            "Queue",
        )
        .clicked()
    {
        app.actions.push(Action::ToggleQueuePanel);
    }
    if ui.available_width() >= button
        && theme::icon_button(
            ui,
            Icon::Mic,
            18.0,
            if app.show_lyrics_panel {
                palette.accent
            } else {
                palette.secondary
            },
            palette.text,
            "Lyrics",
        )
        .clicked()
    {
        app.actions.push(Action::ToggleLyricsPanel);
    }
    if ui.available_width() >= button
        && theme::icon_button(
            ui,
            Icon::SquarePlay,
            18.0,
            if app.show_now_playing_panel {
                palette.accent
            } else {
                palette.secondary
            },
            palette.text,
            "Now Playing view",
        )
        .clicked()
    {
        app.actions.push(Action::ToggleNowPlayingPanel);
    }
}
