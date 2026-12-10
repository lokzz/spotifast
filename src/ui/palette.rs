//! The Ctrl/Cmd+K quick-search palette drawn over the current page.

use std::time::Instant;

use egui::{Color32, CornerRadius, Frame, Key, Margin, Modifiers, Rect, Sense, Stroke, pos2, vec2};

use crate::api::models::{Artist, SearchResults, Track, pick_image};
use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Page};
use crate::quick_search::{self, BestBet, Focus};
use crate::theme::{self, Icon};

use super::widgets;

/// The palette's widest content, and the margin it keeps from the window.
const MAX_WIDTH: f32 = 980.0;
const WINDOW_MARGIN: f32 = 24.0;
/// The gap between the songs and the artists columns.
const COLUMN_GAP: f32 = 18.0;
/// A row's art, and the room around it.
const ROW_HEIGHT: f32 = 30.0;
const ROW_ART: f32 = 26.0;
const BEST_ART: f32 = 56.0;

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.quick_search.open {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let window = ctx.content_rect().size();
    let width = (window.x - 2.0 * WINDOW_MARGIN).clamp(320.0, MAX_WIDTH);
    let results = app.quick_search.results.clone();
    let best = results
        .as_ref()
        .and_then(|results| quick_search::best_bet(&app.quick_search.query, results));
    let tracks = track_count(results.as_ref());
    let artists = artist_count(results.as_ref());
    let songs_width = ((width - 2.0 * 16.0 - COLUMN_GAP) * 0.70).max(0.0);
    let folded = songs_width < quick_search::SONGS_NEED_WIDTH && !app.quick_search.expanded;
    let shown_tracks = if folded {
        tracks.min(quick_search::FOLDED_SONGS)
    } else {
        tracks
    };
    clamp_nav(app, shown_tracks, artists, best.is_some());

    keyboard(app, ctx, &results, best.as_ref(), shown_tracks, artists);
    if !app.quick_search.open {
        return;
    }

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
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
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
            if let Some(error) = app.quick_search.error.clone() {
                widgets::error_row(ui, app, &error, None);
            } else if app.quick_search.pending {
                widgets::loading_row(ui, &palette, locale);
            }
            ui.add_space(6.0);
            let rows = shown_tracks.max(artists);
            let column_height = 20.0 + rows as f32 * ROW_HEIGHT + 30.0;
            if let Some(best) = &best {
                theme::section_title(ui, &palette, &gettext(locale, "Best bet"));
                ui.add_space(2.0);
                let focused = app.quick_search.nav.focus == Focus::BestBet;
                if best_bet_row(ui, app, best, focused).clicked() {
                    activate_best(app, best, false);
                }
                ui.add_space(10.0);
            }
            if let Some(results) = &results {
                columns(
                    app,
                    ui,
                    results,
                    &palette,
                    locale,
                    songs_width,
                    column_height,
                    folded,
                    shown_tracks,
                );
            } else if app.quick_search.query.trim().is_empty() {
                widgets::empty_state(
                    ui,
                    &palette,
                    Icon::Search,
                    &gettext(locale, "Search songs and artists"),
                    &gettext(locale, "Type a name to find it on Spotify."),
                );
            }
        });
    if response.should_close() {
        app.actions.push(Action::CloseQuickSearch);
    }
}

fn track_count(results: Option<&SearchResults>) -> usize {
    results
        .and_then(|results| results.tracks.as_ref())
        .map_or(0, |page| page.items.len())
}

fn artist_count(results: Option<&SearchResults>) -> usize {
    results
        .and_then(|results| results.artists.as_ref())
        .map_or(0, |page| page.items.len())
}

fn clamp_nav(app: &mut App, songs: usize, artists: usize, best: bool) {
    let nav = &mut app.quick_search.nav;
    nav.song = nav.song.min(songs.saturating_sub(1));
    nav.artist = nav.artist.min(artists.saturating_sub(1));
    if (!best || songs == 0) && nav.focus == Focus::BestBet {
        nav.focus = Focus::Field;
    }
    if songs == 0 && nav.focus == Focus::Songs {
        nav.focus = Focus::Field;
    }
    if artists == 0 && nav.focus == Focus::Artists {
        nav.focus = if songs > 0 {
            Focus::Songs
        } else {
            Focus::Field
        };
    }
}

/// Keys while the palette is up. Typing always ends in the field; arrows walk
/// the field, the best bet and the two columns.
fn keyboard(
    app: &mut App,
    ctx: &egui::Context,
    results: &Option<SearchResults>,
    best: Option<&BestBet>,
    songs: usize,
    artists: usize,
) {
    let focus = app.quick_search.nav.focus;
    // A letter typed while a row has focus belongs in the field, so take the
    // events before the field draws and append them there.
    if focus != Focus::Field {
        let mut typed = String::new();
        let mut backspaces = 0;
        ctx.input_mut(|input| {
            input.events.retain(|event| match event {
                egui::Event::Text(text) => {
                    typed.push_str(text);
                    false
                }
                egui::Event::Key {
                    key: Key::Backspace,
                    pressed: true,
                    ..
                } => {
                    backspaces += 1;
                    false
                }
                _ => true,
            });
        });
        if !typed.is_empty() || backspaces > 0 {
            app.quick_search.query.push_str(&typed);
            for _ in 0..backspaces {
                app.quick_search.query.pop();
            }
            app.quick_search.nav.focus = Focus::Field;
            app.quick_search.focus_field = true;
            app.actions.push(Action::QuickSearchTyped);
        }
    }

    if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
        app.actions.push(Action::CloseQuickSearch);
        return;
    }
    if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown)) {
        app.quick_search.nav.down(songs, artists);
    }
    if app.quick_search.nav.focus != Focus::Field
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp))
    {
        app.quick_search.nav.up(best.is_some());
    }
    if app.quick_search.nav.focus == Focus::Songs
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowRight))
    {
        app.quick_search.nav.right(artists);
    }
    if app.quick_search.nav.focus == Focus::Artists
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowLeft))
    {
        app.quick_search.nav.left(songs);
    }
    if app.quick_search.nav.focus == Focus::Field {
        return;
    }
    let play = ctx.input_mut(|input| input.consume_key(Modifiers::SHIFT, Key::Enter));
    let open = if play {
        false
    } else {
        ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter))
    };
    if !play && !open {
        return;
    }
    match app.quick_search.nav.focus {
        Focus::BestBet => {
            if let Some(best) = best {
                activate_best(app, best, play);
            }
        }
        Focus::Songs => {
            if let Some(track) = results
                .as_ref()
                .and_then(|results| results.tracks.as_ref())
                .and_then(|page| page.items.get(app.quick_search.nav.song))
            {
                activate_track(app, track, play);
            }
        }
        Focus::Artists => {
            if let Some(artist) = results
                .as_ref()
                .and_then(|results| results.artists.as_ref())
                .and_then(|page| page.items.get(app.quick_search.nav.artist))
            {
                activate_artist(app, artist);
            }
        }
        Focus::Field => {}
    }
}

/// Both columns under the best bet, songs taking seven tenths of the room.
fn columns(
    app: &mut App,
    ui: &mut egui::Ui,
    results: &SearchResults,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    songs_width: f32,
    height: f32,
    folded: bool,
    shown_tracks: usize,
) {
    let total = ui.available_width();
    let artists_width = (total - songs_width - COLUMN_GAP).max(0.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.allocate_ui_with_layout(
            vec2(songs_width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(songs_width);
                let tracks = results
                    .tracks
                    .as_ref()
                    .map_or(&[][..], |page| page.items.as_slice());
                let heading = gettext(locale, "Songs");
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(heading.as_ref())
                            .font(theme::semibold(12.0))
                            .color(palette.secondary),
                    )
                    .selectable(false),
                );
                ui.add_space(2.0);
                for (index, track) in tracks.iter().take(shown_tracks).enumerate() {
                    let focused = app.quick_search.nav.focus == Focus::Songs
                        && app.quick_search.nav.song == index;
                    if track_row(ui, app, track, focused).clicked() {
                        app.quick_search.nav.focus = Focus::Songs;
                        app.quick_search.nav.song = index;
                        activate_track(app, track, false);
                    }
                }
                if songs_width < quick_search::SONGS_NEED_WIDTH
                    && tracks.len() > quick_search::FOLDED_SONGS
                {
                    let label = if folded {
                        gettext(locale, "Show all ({count})")
                            .replace("{count}", &tracks.len().to_string())
                    } else {
                        gettext(locale, "Show less").to_string()
                    };
                    let response = theme::soft_button(ui, palette, None, &label, false);
                    if response.clicked() {
                        app.actions
                            .push(Action::SetQuickSearchExpanded(!app.quick_search.expanded));
                    }
                }
            },
        );
        ui.add_space(COLUMN_GAP);
        ui.allocate_ui_with_layout(
            vec2(artists_width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(artists_width);
                let artists = results
                    .artists
                    .as_ref()
                    .map_or(&[][..], |page| page.items.as_slice());
                let heading = gettext(locale, "Artists");
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(heading.as_ref())
                            .font(theme::semibold(12.0))
                            .color(palette.secondary),
                    )
                    .selectable(false),
                );
                ui.add_space(2.0);
                for (index, artist) in artists.iter().enumerate() {
                    let focused = app.quick_search.nav.focus == Focus::Artists
                        && app.quick_search.nav.artist == index;
                    if artist_row(ui, app, artist, focused).clicked() {
                        app.quick_search.nav.focus = Focus::Artists;
                        app.quick_search.nav.artist = index;
                        activate_artist(app, artist);
                    }
                }
            },
        );
    });
}

/// The full-width card above the lists.
fn best_bet_row(ui: &mut egui::Ui, app: &App, best: &BestBet, focused: bool) -> egui::Response {
    let palette = app.palette;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 68.0), Sense::click());
    paint_focus(ui, &palette, rect, focused, response.hovered());
    let art = Rect::from_min_size(
        pos2(rect.left() + 6.0, rect.center().y - BEST_ART / 2.0),
        vec2(BEST_ART, BEST_ART),
    );
    let (title, subtitle, url, fallback) = match best {
        BestBet::Artist(artist) => (
            artist.name.clone(),
            gettext(app.locale, "Artist").to_string(),
            pick_image(&artist.images, 64).map(str::to_string),
            Icon::Music,
        ),
        BestBet::Track(track) => (
            track.name.clone(),
            track.artist_names(),
            track.image(64).map(str::to_string),
            Icon::Music,
        ),
    };
    widgets::paint_cover(
        ui,
        &palette,
        url.as_deref(),
        art,
        6.0,
        fallback,
        Some(app.backend.art()),
    );
    let left = art.right() + 12.0;
    let text_width = (rect.right() - left - 10.0).max(0.0);
    let title = widgets::ellipsized(ui, &title, theme::bold(15.0), palette.text, text_width, 1);
    ui.painter()
        .galley(pos2(left, rect.top() + 12.0), title, palette.text);
    let subtitle = widgets::ellipsized(
        ui,
        &subtitle,
        theme::regular(12.5),
        palette.secondary,
        text_width,
        1,
    );
    ui.painter()
        .galley(pos2(left, rect.top() + 34.0), subtitle, palette.secondary);
    if focused {
        response.scroll_to_me(None);
    }
    response
}

fn track_row(ui: &mut egui::Ui, app: &App, track: &Track, focused: bool) -> egui::Response {
    let subtitle = track.artist_names();
    let url = track.image(64).map(str::to_string);
    row(
        ui,
        app,
        &track.name,
        &subtitle,
        url.as_deref(),
        Icon::Music,
        focused,
    )
}

fn artist_row(ui: &mut egui::Ui, app: &App, artist: &Artist, focused: bool) -> egui::Response {
    let subtitle = gettext(app.locale, "Artist");
    let url = pick_image(&artist.images, 64).map(str::to_string);
    row(
        ui,
        app,
        &artist.name,
        &subtitle,
        url.as_deref(),
        Icon::Music,
        focused,
    )
}

fn row(
    ui: &mut egui::Ui,
    app: &App,
    title: &str,
    subtitle: &str,
    art_url: Option<&str>,
    fallback: Icon,
    focused: bool,
) -> egui::Response {
    let palette = app.palette;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    paint_focus(ui, &palette, rect, focused, response.hovered());
    let art = Rect::from_min_size(
        pos2(rect.left() + 2.0, rect.center().y - ROW_ART / 2.0),
        vec2(ROW_ART, ROW_ART),
    );
    widgets::paint_cover(
        ui,
        &palette,
        art_url,
        art,
        4.0,
        fallback,
        Some(app.backend.art()),
    );
    let left = art.right() + 8.0;
    let text_width = (rect.right() - left - 4.0).max(0.0);
    let title = widgets::ellipsized(ui, title, theme::medium(13.0), palette.text, text_width, 1);
    ui.painter()
        .galley(pos2(left, rect.top() + 3.0), title, palette.text);
    let subtitle = widgets::ellipsized(
        ui,
        subtitle,
        theme::regular(11.5),
        palette.secondary,
        text_width,
        1,
    );
    ui.painter()
        .galley(pos2(left, rect.top() + 16.0), subtitle, palette.secondary);
    if focused {
        response.scroll_to_me(None);
    }
    response
}

fn paint_focus(ui: &egui::Ui, palette: &theme::Palette, rect: Rect, focused: bool, hovered: bool) {
    if focused {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            palette.secondary.gamma_multiply(0.22),
        );
    } else if hovered {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            widgets::row_hover_fill(palette),
        );
    }
}

fn activate_best(app: &mut App, best: &BestBet, play: bool) {
    match best {
        BestBet::Artist(artist) => activate_artist(app, artist),
        BestBet::Track(track) => activate_track(app, track, play),
    }
}

fn activate_track(app: &mut App, track: &Track, play: bool) {
    if play {
        app.actions.push(Action::PlayUris {
            uris: vec![track.uri.clone()],
            index: 0,
        });
    } else if let Some(album) = track.album.as_ref().filter(|album| !album.id.is_empty()) {
        app.actions.push(Action::OpenTrackInAlbum {
            album_id: album.id.clone(),
            uri: track.uri.clone(),
            playing_uri: track.uri.clone(),
        });
    } else {
        app.actions.push(Action::OpenLink(track.uri.clone()));
    }
    app.actions.push(Action::CloseQuickSearch);
}

fn activate_artist(app: &mut App, artist: &Artist) {
    app.actions
        .push(Action::Open(Page::Artist(artist.id.clone())));
    app.actions.push(Action::CloseQuickSearch);
}
