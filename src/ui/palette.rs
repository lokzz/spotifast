//! The Ctrl/Cmd+K quick-search palette drawn over the current page.

use std::time::Instant;

use egui::{Color32, CornerRadius, Frame, Key, Margin, Modifiers, Rect, Sense, Stroke, pos2, vec2};

use crate::api::models::{Artist, PlayableItem, SearchResults, Track, pick_image};
use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Page};
use crate::quick_search::{self, BestBet, Focus};
use crate::theme::{self, Icon};

use super::widgets;

/// One side of the palette's fixed box: a fraction of the window, kept
/// between a floor and a ceiling.
#[derive(Clone, Copy)]
struct Span {
    fraction: f32,
    min: f32,
    max: f32,
}

impl Span {
    fn of(self, window: f32) -> f32 {
        (window * self.fraction).clamp(self.min, self.max)
    }
}

/// The palette's width and height. They come from the window alone, so the
/// box stays put as results arrive or disappear.
const WIDTH: Span = Span {
    fraction: 0.62,
    min: 360.0,
    max: 920.0,
};
const HEIGHT: Span = Span {
    fraction: 0.792,
    min: 418.0,
    max: 726.0,
};
/// The box's fixed distance from the window's top; it is centred across.
const TOP_OFFSET: f32 = 64.0;
/// The room the box keeps from the window's right and bottom edges.
const WINDOW_MARGIN: f32 = 24.0;
/// The frame's inner margin.
const PADDING: f32 = 16.0;
/// The gap between the songs and the artists columns.
const COLUMN_GAP: f32 = 18.0;
/// The songs column's share of the room the two columns split.
const SONGS_FRACTION: f32 = 0.60;
/// A row's art, and the room around it.
const ROW_HEIGHT: f32 = 44.0;
const ROW_ART: f32 = 34.0;
/// The gap between rows, one pixel more than the modal's general spacing.
const ROW_GAP: f32 = 7.0;
/// Where a row's title sits inside it. The artist does not sit a fixed
/// distance under the title: its bottom anchors to the art's bottom edge,
/// [`ROW_SUBTITLE_INSET`] above it (the art is ROW_ART tall, centred in
/// ROW_HEIGHT, so its bottom is 39 points into the row, and a subtitle
/// line ending 1 point above that started at 25). A taller subtitle,
/// whatever its glyphs measure, then ends on the same y instead of
/// hanging lower.
const ROW_TITLE_Y: f32 = 5.0;
const ROW_SUBTITLE_INSET: f32 = 1.0;
const BEST_ART: f32 = 56.0;
/// The same anchor for the best bet's subtitle: the art's bottom is 62
/// points into its 68-point card, and the subtitle that used to start at
/// 34 ended near 47, 15 points above that edge.
const BEST_BET_SUBTITLE_INSET: f32 = 15.0;

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.quick_search.open {
        return;
    }
    let palette = app.palette;
    let locale = app.locale;
    let box_rect = geometry(ctx.content_rect());
    let width = box_rect.width();
    let height = box_rect.height();
    let results = app.quick_search.results.clone().map(|mut results| {
        quick_search::prioritise(&app.quick_search.query, &mut results);
        results
    });
    let best = results
        .as_ref()
        .and_then(|results| quick_search::best_bet(&app.quick_search.query, results));
    let tracks = track_count(results.as_ref());
    let artists = artist_count(results.as_ref());
    let songs_width = songs_column_width(width);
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
    app.quick_search.menu_open = false;

    let field_id = egui::Id::unique("quick-search-field");
    let id = egui::Id::unique("quick-search");
    let area =
        egui::Modal::default_area(id).anchor(egui::Align2::CENTER_TOP, vec2(0.0, TOP_OFFSET));
    let response = egui::Modal::new(id)
        .area(area)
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
                .inner_margin(Margin::same(PADDING as i8))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 40,
                    spread: 0,
                    color: palette.shadow,
                }),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_height(height);
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            // A newly shown modal area gets a sizing pass, which discards the
            // first pass and with it any focus requested there. Keep asking
            // until the field holds focus across a pass, so the first Ctrl+K
            // grabs the keyboard like every later one.
            if app.quick_search.focus_field {
                if ui.memory(|memory| memory.has_focus(field_id)) {
                    app.quick_search.focus_field = false;
                } else {
                    ui.memory_mut(|memory| memory.request_focus(field_id));
                }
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
                centered_loading(ui, &palette, locale);
            }
            ui.add_space(6.0);
            if let Some(best) = &best {
                theme::section_title(ui, &palette, &gettext(locale, "Best bet"));
                ui.add_space(2.0);
                let focused = app.quick_search.nav.focus == Focus::BestBet;
                let (response, art) = best_bet_row(ui, app, best, focused);
                if response.clicked() {
                    // The cover plays; the rest of the card opens.
                    let play = matches!(best, BestBet::Track(_))
                        && response
                            .interact_pointer_pos()
                            .is_some_and(|pos| art.contains(pos));
                    activate_best(app, best, play);
                }
                if let BestBet::Track(track) = best {
                    song_context_menu(app, track, &response);
                }
                ui.add_space(8.0);
                divider(ui, &palette);
                ui.add_space(10.0);
            }
            let list_height = ui.available_height().max(0.0);
            if let Some(results) = &results {
                columns(
                    app,
                    ui,
                    results,
                    &palette,
                    locale,
                    songs_width,
                    list_height,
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
    if app.quick_search.focus_field {
        // The request landed on the field's first frame, where egui clears it
        // at the end of a sizing pass; draw again at once to take hold.
        ctx.request_repaint();
    }
    if response.should_close() {
        app.actions.push(Action::CloseQuickSearch);
    }
}

/// The palette's fixed box: centred across the window, [`TOP_OFFSET`] below
/// its top, sized from the window alone so results cannot move or resize it.
fn geometry(window: Rect) -> Rect {
    let width = WIDTH.of(window.width());
    let height = HEIGHT
        .of(window.height())
        .min((window.height() - TOP_OFFSET - WINDOW_MARGIN).max(0.0));
    Rect::from_min_size(
        pos2(window.center().x - width / 2.0, window.top() + TOP_OFFSET),
        vec2(width, height),
    )
}

/// The songs column's width inside a palette `width` wide: its share of
/// the room left after the gap between the columns.
fn songs_column_width(width: f32) -> f32 {
    ((width - COLUMN_GAP) * SONGS_FRACTION).max(0.0)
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
    // A song's context menu owns the keyboard while it is up: its playlist
    // filter takes letters and Enter, and Escape closes the menu first.
    if app.quick_search.menu_open {
        return;
    }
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
        app.quick_search.nav.down(songs, artists, best.is_some());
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

/// Both columns under the best bet, songs taking six tenths of the room.
/// Each list scrolls inside the fixed box, so its height comes from the box
/// and never from how many results there are.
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
                ui.set_height(height);
                let tracks = results
                    .tracks
                    .as_ref()
                    .map_or(&[][..], |page| page.items.as_slice());
                column_title(ui, palette, &gettext(locale, "Songs"));
                let rows_height = ui.available_height().max(0.0);
                egui::ScrollArea::vertical()
                    .id_salt("quick-search-songs")
                    .auto_shrink([false, false])
                    .max_height(rows_height)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = ROW_GAP;
                        for (index, track) in tracks.iter().take(shown_tracks).enumerate() {
                            let focused = app.quick_search.nav.focus == Focus::Songs
                                && app.quick_search.nav.song == index;
                            let (response, art) = track_row(ui, app, track, focused);
                            if response.clicked() {
                                app.quick_search.nav.focus = Focus::Songs;
                                app.quick_search.nav.song = index;
                                // The cover plays; the rest of the row opens.
                                let play = response
                                    .interact_pointer_pos()
                                    .is_some_and(|pos| art.contains(pos));
                                activate_track(app, track, play);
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
                                app.actions.push(Action::SetQuickSearchExpanded(
                                    !app.quick_search.expanded,
                                ));
                            }
                        }
                    });
            },
        );
        let (gap_rect, _) = ui.allocate_exact_size(vec2(COLUMN_GAP, height), Sense::hover());
        ui.painter().vline(
            gap_rect.center().x,
            gap_rect.y_range(),
            Stroke::new(1.0, palette.outline),
        );
        ui.allocate_ui_with_layout(
            vec2(artists_width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(artists_width);
                ui.set_height(height);
                let artists = results
                    .artists
                    .as_ref()
                    .map_or(&[][..], |page| page.items.as_slice());
                column_title(ui, palette, &gettext(locale, "Artists"));
                let rows_height = ui.available_height().max(0.0);
                egui::ScrollArea::vertical()
                    .id_salt("quick-search-artists")
                    .auto_shrink([false, false])
                    .max_height(rows_height)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = ROW_GAP;
                        for (index, artist) in artists.iter().enumerate() {
                            let focused = app.quick_search.nav.focus == Focus::Artists
                                && app.quick_search.nav.artist == index;
                            if artist_row(ui, app, artist, focused).0.clicked() {
                                app.quick_search.nav.focus = Focus::Artists;
                                app.quick_search.nav.artist = index;
                                activate_artist(app, artist);
                            }
                        }
                    });
            },
        );
    });
}

/// The loading spinner and text, centred in the block where the empty
/// prompt sits, instead of left-aligned under the field. A horizontal row
/// claims the full width, so a centred container cannot shift it: the
/// centring is a leading space of half the leftover width, as in the login
/// spinner row.
fn centered_loading(ui: &mut egui::Ui, palette: &theme::Palette, locale: crate::i18n::Locale) {
    ui.add_space(48.0);
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let galley = crate::bidi::layout(
            ui.painter(),
            &gettext(locale, "Loading…"),
            theme::regular(13.0),
            palette.secondary,
            (ui.available_width() - 18.0 - gap).max(0.0),
            1,
            Some(crate::bidi::ELLIPSIS),
        );
        let width = 18.0 + gap + galley.size().x;
        ui.add_space((ui.available_width() - width).max(0.0) / 2.0);
        theme::spinner(ui, 18.0, palette.accent);
        ui.add(egui::Label::new(galley).selectable(false));
    });
}

/// A hairline across the palette, in the frame's outline colour.
fn divider(ui: &mut egui::Ui, palette: &theme::Palette) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, palette.outline),
    );
}

fn column_title(ui: &mut egui::Ui, palette: &theme::Palette, label: &str) {
    ui.add(
        egui::Label::new(
            egui::RichText::new(label)
                .font(theme::semibold(12.0))
                .color(palette.secondary),
        )
        .selectable(false),
    );
    ui.add_space(2.0);
}

/// The full-width card above the lists, with its cover's rect so a click
/// on a track's cover can play instead of opening.
fn best_bet_row(
    ui: &mut egui::Ui,
    app: &App,
    best: &BestBet,
    focused: bool,
) -> (egui::Response, Rect) {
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
    if matches!(best, BestBet::Track(_)) {
        paint_cover_play_hover(ui, art, 6.0, response.interact_pointer_pos());
    }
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
    let subtitle_y =
        widgets::bottom_anchored_top(art.bottom(), BEST_BET_SUBTITLE_INSET, subtitle.size().y);
    ui.painter()
        .galley(pos2(left, subtitle_y), subtitle, palette.secondary);
    if focused {
        response.scroll_to_me(None);
    }
    (response, art)
}

/// A play glyph over a song's cover while the pointer rests on it, so the
/// cover reads as the play control it is.
fn paint_cover_play_hover(ui: &egui::Ui, art: Rect, radius: f32, pointer: Option<egui::Pos2>) {
    if !pointer.is_some_and(|pos| art.contains(pos)) {
        return;
    }
    ui.painter().rect_filled(
        art,
        CornerRadius::same(radius.min(127.0) as u8),
        Color32::from_black_alpha(110),
    );
    let size = (art.width() * 0.5).clamp(12.0, 32.0);
    Icon::Play
        .image(Color32::WHITE, size)
        .paint_at(ui, Rect::from_center_size(art.center(), vec2(size, size)));
}

/// A song's length as the row shows it: `m:ss`, and nothing when the
/// search answer carried no duration.
fn duration_label(duration_ms: u32) -> Option<String> {
    (duration_ms > 0).then(|| crate::util::format_duration_ms(duration_ms))
}

fn track_row(
    ui: &mut egui::Ui,
    app: &mut App,
    track: &Track,
    focused: bool,
) -> (egui::Response, Rect) {
    let subtitle = track.artist_names();
    let url = track.image(64).map(str::to_string);
    let duration = duration_label(track.duration_ms);
    let (response, art) = row(
        ui,
        app,
        &track.name,
        &subtitle,
        url.as_deref(),
        Icon::Music,
        duration.as_deref(),
        true,
        focused,
    );
    song_context_menu(app, track, &response);
    (response, art)
}

/// The ordinary song menu, as a playlist or queue row offers it. Entries
/// that navigate away close the palette behind them, as activating a row
/// does; queueing and playlist additions leave it up.
fn song_context_menu(app: &mut App, track: &Track, response: &egui::Response) {
    let before = app.actions.len();
    let shown = fastframe_ui::Menu::new().show_context(response, |ui| {
        widgets::item_menu(ui, app, &PlayableItem::Track(track.clone()), None, None);
    });
    if shown.is_some() {
        app.quick_search.menu_open = true;
    }
    if app.actions[before..]
        .iter()
        .any(|action| matches!(action, Action::Open(_) | Action::OpenSongRadio { .. }))
    {
        app.actions.push(Action::CloseQuickSearch);
    }
}

fn artist_row(
    ui: &mut egui::Ui,
    app: &App,
    artist: &Artist,
    focused: bool,
) -> (egui::Response, Rect) {
    let subtitle = gettext(app.locale, "Artist");
    let url = pick_image(&artist.images, 64).map(str::to_string);
    row(
        ui,
        app,
        &artist.name,
        &subtitle,
        url.as_deref(),
        Icon::Music,
        None,
        false,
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
    trailing: Option<&str>,
    play_cover: bool,
    focused: bool,
) -> (egui::Response, Rect) {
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
    if play_cover {
        paint_cover_play_hover(ui, art, 4.0, response.interact_pointer_pos());
    }
    let left = art.right() + 10.0;
    let right = rect.right() - 4.0;
    // A trailing label (a song's duration) keeps the text clear of it.
    // Its width budget is the space the text column actually has, not
    // `right` itself: an absolute x (`rect.right() - 4`) as a width
    // would only ellipsize past the window edge.
    let trailing_galley = trailing.map(|text| {
        widgets::ellipsized(
            ui,
            text,
            theme::regular(11.5),
            palette.secondary,
            (right - left).max(0.0),
            1,
        )
    });
    let text_right = match &trailing_galley {
        Some(galley) => (right - galley.size().x - 8.0).max(left),
        None => right,
    };
    let text_width = (text_right - left).max(0.0);
    let title = widgets::ellipsized(ui, title, theme::medium(13.5), palette.text, text_width, 1);
    ui.painter()
        .galley(pos2(left, rect.top() + ROW_TITLE_Y), title, palette.text);
    let subtitle = widgets::ellipsized(
        ui,
        subtitle,
        theme::regular(11.5),
        palette.secondary,
        text_width,
        1,
    );
    let subtitle_y =
        widgets::bottom_anchored_top(art.bottom(), ROW_SUBTITLE_INSET, subtitle.size().y);
    ui.painter()
        .galley(pos2(left, subtitle_y), subtitle, palette.secondary);
    if let Some(galley) = trailing_galley {
        let pos = pos2(
            right - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, palette.secondary);
    }
    if focused {
        response.scroll_to_me(None);
    }
    (response, art)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn window(width: f32, height: f32) -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), vec2(width, height))
    }

    /// Sizes are fractions of the window, so compare them with a tolerance.
    fn near(left: f32, right: f32) -> bool {
        (left - right).abs() < 0.01
    }

    /// The box takes its size from the window alone: the same window always
    /// gives the same box, so arriving or disappearing results cannot resize
    /// it, and it stays centred, anchored at the top, and inside the window.
    #[test]
    fn the_box_is_fixed_by_the_window_not_by_its_results() {
        let normal = geometry(window(1360.0, 860.0));
        assert!(near(normal.width(), WIDTH.of(1360.0)));
        assert!(near(normal.height(), HEIGHT.of(860.0)));
        assert_eq!(normal.top(), TOP_OFFSET);
        assert!(near(normal.center().x, 680.0));
        assert_eq!(normal, geometry(window(1360.0, 860.0)));

        let narrow = geometry(window(400.0, 500.0));
        assert_eq!(narrow.width(), WIDTH.min);
        // The floor is taller than this window can hold under its top
        // offset and bottom margin, so the window wins.
        assert!(near(narrow.height(), 500.0 - TOP_OFFSET - WINDOW_MARGIN));
        assert!(near(narrow.center().x, 200.0));
        assert!(narrow.bottom() <= 500.0 - WINDOW_MARGIN + 0.01);

        let large = geometry(window(2000.0, 1200.0));
        assert_eq!(large.width(), WIDTH.max);
        assert_eq!(large.height(), HEIGHT.max);
        assert!(near(large.center().x, 1000.0));
        assert!(large.bottom() <= 1200.0 - WINDOW_MARGIN + 0.01);

        let tiny = geometry(window(400.0, 300.0));
        assert!(near(tiny.height(), 300.0 - TOP_OFFSET - WINDOW_MARGIN));
        assert!(tiny.bottom() <= 300.0);
    }

    #[test]
    fn the_songs_column_takes_sixty_percent_of_the_split() {
        assert!(near(
            songs_column_width(1000.0),
            (1000.0 - COLUMN_GAP) * 0.60
        ));
        assert!(songs_column_width(1000.0) > songs_column_width(500.0));
        assert_eq!(songs_column_width(COLUMN_GAP), 0.0);
    }

    #[test]
    fn a_songs_duration_is_formatted_for_the_row() {
        assert_eq!(duration_label(0), None);
        assert_eq!(duration_label(61_000).as_deref(), Some("1:01"));
        assert_eq!(duration_label(225_000).as_deref(), Some("3:45"));
    }

    fn test_app() -> App {
        let root = std::env::temp_dir().join(format!(
            "spotifast-palette-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        App::new(
            &crate::backend::Waker::default(),
            crate::paths::AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            crate::app::AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        )
    }

    /// The first Ctrl+K after launch opens a brand-new modal area. Its
    /// sizing pass must not swallow the focus request: the field is focused
    /// and takes typing at once, as on every later open.
    #[test]
    fn the_first_open_focuses_the_field_and_takes_typing() {
        let mut app = test_app();
        app.backend.shutdown();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        app.quick_search.open(Instant::now(), None);
        let field_id = egui::Id::unique("quick-search-field");
        let mut run = |events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 700.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    show(&mut app, ui.ctx());
                },
            );
            output.textures_delta.clear();
        };
        run(Vec::new());
        // The area's sizing pass settles on its first frame; typing sent as
        // soon as the palette is up must land in the field.
        run(vec![egui::Event::Text("bo".into())]);
        assert_eq!(
            app.quick_search.query, "bo",
            "typing right after the first open lands in the field"
        );
        assert!(
            ctx.memory(|memory| memory.has_focus(field_id)),
            "the first open keeps the search field focused"
        );
    }

    /// A song row carries the ordinary song menu: right-clicking it offers
    /// adding the song to the queue and to a playlist.
    #[test]
    fn a_song_rows_menu_carries_add_to_queue_and_playlist() {
        fn texts(shape: &egui::epaint::Shape, found: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => found.push(text.galley.text().to_owned()),
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| texts(shape, found));
                }
                _ => {}
            }
        }
        fn click(pos: egui::Pos2, button: egui::PointerButton) -> Vec<egui::Event> {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        }
        let mut app = test_app();
        app.backend.shutdown();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let track = Track {
            name: "Song".into(),
            uri: "spotify:track:menu".into(),
            artists: vec![crate::api::models::ArtistRef {
                name: "Artist".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut found = Vec::new();
        // The first frame lays the row out to hit-test against; the click
        // lands on the next, and the menu paints after that.
        for events in [
            vec![],
            click(pos2(120.0, 22.0), egui::PointerButton::Secondary),
            vec![],
            vec![],
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(760.0, 620.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    track_row(ui, &mut app, &track, false);
                },
            );
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .for_each(|clipped| texts(&clipped.shape, &mut found));
        }
        for label in ["Add to queue", "Add to playlist"] {
            assert!(
                found.iter().any(|text| text == label),
                "the palette song menu is missing {label}: {found:?}"
            );
        }
    }

    /// A palette row's subtitle ends a fixed inset above its art's bottom
    /// edge, and the best bet's subtitle on its own art's, whatever the
    /// title above them reads: a descender-heavy or fallback-face title
    /// leaves both bottoms where they were.
    #[test]
    fn a_rows_subtitle_ends_above_the_art_whatever_the_title() {
        fn texts(shape: &egui::epaint::Shape, found: &mut Vec<(String, Rect)>) {
            match shape {
                egui::epaint::Shape::Text(text) => found.push((
                    text.galley.text().to_owned(),
                    Rect::from_min_size(text.pos, text.galley.size()),
                )),
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| texts(shape, found));
                }
                _ => {}
            }
        }
        let artist = crate::api::models::ArtistRef {
            name: "Probe Artist".into(),
            ..Default::default()
        };
        let mut app = test_app();
        app.backend.shutdown();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for title in ["A", "gypsy, juicy", "夜の歌テスト"] {
            let track = Track {
                name: title.into(),
                uri: "spotify:track:anchored".into(),
                artists: vec![artist.clone()],
                ..Default::default()
            };
            // (label, is the best bet, where its subtitle ends)
            for (label, best, expected) in [
                (
                    "row",
                    false,
                    // The art's bottom is 39 points into the 44-point row.
                    39.0 - ROW_SUBTITLE_INSET,
                ),
                (
                    "best bet",
                    true,
                    // The art's bottom is 62 points into the 68-point card.
                    62.0 - BEST_BET_SUBTITLE_INSET,
                ),
            ] {
                let mut found = Vec::new();
                for _ in 0..2 {
                    found.clear();
                    let draw = |ui: &mut egui::Ui| {
                        if best {
                            best_bet_row(ui, &app, &BestBet::Track(track.clone()), false);
                        } else {
                            row(
                                ui,
                                &app,
                                title,
                                "Probe Artist",
                                None,
                                Icon::Music,
                                None,
                                false,
                                false,
                            );
                        }
                    };
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                egui::Pos2::ZERO,
                                vec2(760.0, 200.0),
                            )),
                            events: vec![egui::Event::PointerGone],
                            ..Default::default()
                        },
                        |ui| draw(ui),
                    );
                    output.textures_delta.clear();
                    output
                        .shapes
                        .iter()
                        .for_each(|clipped| texts(&clipped.shape, &mut found));
                }
                let subtitle = found
                    .iter()
                    .find(|(text, _)| text == "Probe Artist")
                    .map(|(_, rect)| *rect)
                    .unwrap_or_else(|| panic!("{label} subtitle not drawn: {found:?}"));
                assert!(
                    (subtitle.bottom() - expected).abs() < 0.75,
                    "{label} for {title:?}: subtitle bottom {}, expected {expected}",
                    subtitle.bottom()
                );
            }
        }
    }
}
