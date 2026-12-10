//! The Ctrl/Cmd+K quick-search palette drawn over the current page.

use std::time::Instant;

use egui::{Color32, CornerRadius, Frame, Margin, Stroke};

use crate::app::App;
use crate::i18n::gettext;
use crate::model::Action;
use crate::theme;

use super::widgets;

/// The palette's widest content, and the margin it keeps from the window.
const MAX_WIDTH: f32 = 980.0;
const WINDOW_MARGIN: f32 = 24.0;

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.quick_search.open {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let window = ctx.content_rect().size();
    let width = (window.x - 2.0 * WINDOW_MARGIN).clamp(320.0, MAX_WIDTH);
    let field_id = egui::Id::unique("quick-search-field");
    let response = egui::Modal::new(egui::Id::unique("quick-search"))
        .backdrop_color(Color32::from_black_alpha(if palette.dark {
            190
        } else {
            150
        }))
        .frame(
            Frame::new()
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(Margin::same(16))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 40,
                    spread: 0,
                    color: palette.shadow,
                }),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
            if app.quick_search.focus_field {
                app.quick_search.focus_field = false;
                ui.memory_mut(|memory| memory.request_focus(field_id));
            }
            let before = app.quick_search.query.clone();
            widgets::search_field(
                ui,
                &palette,
                locale,
                field_id,
                &mut app.quick_search.query,
                &gettext(locale, "Search songs and artists"),
                ui.available_width(),
            );
            if app.quick_search.query != before {
                app.actions.push(Action::QuickSearchTyped);
            }
            if app.quick_search.due(Instant::now()) && !app.quick_search.query.trim().is_empty() {
                app.actions
                    .push(Action::QuickSearchCommit(app.quick_search.query.clone()));
            }
            ui.add_space(8.0);
            if app.quick_search.query.trim().is_empty() {
                widgets::empty_state(
                    ui,
                    &palette,
                    theme::Icon::Search,
                    &gettext(locale, "Search songs and artists"),
                    &gettext(locale, "Type a name to find it on Spotify."),
                );
            } else if let Some(error) = app.quick_search.error.clone() {
                widgets::error_row(ui, app, &error, None);
            } else if app.quick_search.pending || app.quick_search.results.is_none() {
                widgets::loading_row(ui, &palette, locale);
            } else if let Some(results) = &app.quick_search.results {
                let songs = results.tracks.as_ref().map_or(0, |page| page.items.len());
                let artists = results.artists.as_ref().map_or(0, |page| page.items.len());
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("{songs} songs, {artists} artists"))
                            .font(theme::regular(14.0))
                            .color(palette.secondary),
                    )
                    .wrap(),
                );
            }
        });
    if response.should_close() {
        app.actions.push(Action::CloseQuickSearch);
    }
}
