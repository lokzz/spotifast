// TAG::AI generated code
//! The words of the playing track: a page of their own, and full screen.
//!
//! The view is the `final_v4` lyrics design ported to egui: Karaoke /
//! Synced / Unsynced tabs over one fetched result's slots; the timed tabs
//! render as a centred stack (windowed, active line centred, no scrolling)
//! or a scrolling list, switched by one setting; karaoke lines wipe word
//! by word while their mode is selected; pauses dot through, the next
//! line cascades and counts down in the centred stack; translations and
//! conversions stack as sub-lines under the originals; and a fetch overlay
//! ticks every provider a sweep tries. The old view's rendering, helpers
//! and Aa controls are gone; line growth scales a fixed layout at paint
//! time, so growing can never rewrap a line mid-transition.

use egui::emath::GuiRounding as _;
use egui::{Align, Color32, Frame, Layout, Rect, Sense, UiBuilder, pos2, vec2};

use crate::app::App;
use crate::i18n::gettext;
use crate::lyrics::{FetchedLyrics, KaraokeLine, LyricsMode, SlotLine};
use crate::lyrics_convert::ConvertTarget;
use crate::lyrics_view::{
    ComposedLine, ConvertedLine, MakePause, RichText, TimedLine, active_line_index,
    adjusted_animation_indices, centred_stack_offset, compose_lines, derive_mode,
    find_next_line_start, next_line_index, next_up_armed, next_up_glide,
    next_up_lead_ms, pause_before_timer_text, process_pause_lines, reveal_progress,
    row_transition_seconds, timer_text, window_slice,
};
use crate::model::{Action, Loadable};
use crate::settings::LyricsAlignment;
use crate::theme::{self, Icon};

use super::widgets;

/// How much bigger the active line grows in the centred stack (and how
/// much of that growth the next-up line takes halfway: 1.05).
const ACTIVE_GROWTH: f32 = 1.1;
const NEXT_UP_GROWTH: f32 = 1.05;

/// What the displayed fetched result is right now: the track store's pick,
/// or (for surfaces that seed the legacy one-list field, like the demo)
/// that list converted to slots.
fn displayed_fetched(app: &App) -> Option<FetchedLyrics> {
    if let Some(found) = app.lyrics_displayed_result() {
        return Some(found);
    }
    match &app.lyrics {
        Loadable::Loaded(Some(legacy)) => FetchedLyrics::from_legacy(legacy, "local", "Local file"),
        _ => None,
    }
}

/// Whether a timed row seeks when clicked: both a moment to seek to and
/// somewhere to go (a line at zero has nowhere further to jump).
fn seek_target(at_ms: Option<u32>) -> Option<u32> {
    at_ms.filter(|at| *at > 0)
}

fn blend(from: Color32, to: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from(egui::Rgba::from(from) * (1.0 - t) + egui::Rgba::from(to) * t)
}

/// How a growing line is laid out and painted: always at the quiet size,
/// wrapped at the full content width, then scaled to its growth at paint
/// time (the reference's CSS transform does the same). The earlier
/// two-size scheme switched the layout size — and with it the wrap width —
/// halfway through the growth, so a marginal line flipped between one
/// line and two mid-transition and the accounted stack snapped. One fixed
/// layout can never rewrap: line breaks and the row's line count are
/// invariant while it grows, and heights move only continuously. Letters
/// still come from the one size already in the font atlas (#954): scaling
/// a galley adds no new glyph sizes however long the songs go on.

/// `galley` drawn `scale` times as large, from the letters it already has
/// in the font atlas.
fn scaled(galley: std::sync::Arc<egui::Galley>, scale: f32) -> std::sync::Arc<egui::Galley> {
    if scale == 1.0 {
        return galley;
    }
    let mut shape = egui::epaint::TextShape::new(pos2(0.0, 0.0), galley, Color32::TRANSPARENT);
    shape.transform(egui::emath::TSTransform::from_scaling(scale));
    // That scales the rows and their letters, and leaves each glyph where
    // and as large as it was laid out. The emoji plugin paints its pictures
    // from the glyphs, so they go along. Y is anchored at each row's
    // topmost glyph: scaling grows the ink downward from the line's
    // top instead of drifting the glyph tops down inside their slot
    // (which read as neighbours shifting whenever a line grew).
    for placed in &mut std::sync::Arc::make_mut(&mut shape.galley).rows {
        let row_top = placed
            .row
            .glyphs
            .iter()
            .map(|glyph| glyph.pos.y)
            .fold(f32::INFINITY, f32::min);
        for glyph in &mut std::sync::Arc::make_mut(&mut placed.row).glyphs {
            glyph.pos.y = row_top + (glyph.pos.y - row_top) * scale;
            glyph.pos.x *= scale;
            glyph.advance_width *= scale;
            glyph.line_height *= scale;
            glyph.font_ascent *= scale;
            glyph.font_face_ascent *= scale;
            glyph.font_face_height *= scale;
            glyph.uv_rect.offset *= scale;
            glyph.uv_rect.size *= scale;
        }
    }
    shape.galley
}

/// How a text shape sits on the physical pixel grid.
///
/// epaint rounds every text shape's origin to a whole physical pixel when it
/// tessellates (`TessellationOptions::round_text_to_pixels`), which is what
/// keeps standing text crisp. A moving line, though, re-places its words every
/// frame: at 60 frames a second their positions move by a fraction of a pixel,
/// and rounding each of them separately turns that motion into whole pixel
/// steps, one word popping while its neighbours do not. `Continuous` keeps the
/// crisp grid for the glyphs and puts the rounded-off fraction back with a
/// transform applied *after* tessellation, so the words slide smoothly and
/// their spacing never jitters; the reference does the same by transforming
/// the finished line with CSS.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    /// Round the shape's origin onto the pixel grid and leave it there.
    Snapped,
    /// Round it for the glyphs, then move the finished shape by the
    /// rounded-off fraction. Every centred-stack row paints this
    /// way, moving or settled: toggling back to `Snapped` at rest
    /// stepped each row by its own remainder at every swap.
    Continuous,
}

/// Paints `galley` at `pos` with the given pixel-grid placement.
fn paint_galley(
    painter: &egui::Painter,
    placement: Placement,
    pos: egui::Pos2,
    galley: std::sync::Arc<egui::Galley>,
    fallback: Color32,
    override_text_color: Option<Color32>,
) {
    let snapped = pos.round_to_pixels(painter.ctx().pixels_per_point());
    let remainder = pos - snapped;
    let layer = painter.layer_id();
    let start = (placement == Placement::Continuous && remainder != egui::Vec2::ZERO).then(|| {
        painter.ctx().graphics(|graphics| {
            graphics
                .get(layer)
                .map_or(egui::layers::ShapeIdx(0), |paint| paint.next_idx())
        })
    });
    match override_text_color {
        Some(color) => painter.galley_with_override_text_color(snapped, galley, color),
        None => painter.galley(snapped, galley, fallback),
    }
    if let Some(start) = start {
        painter.ctx().graphics_mut(|graphics| {
            let paint = graphics.entry(layer);
            let end = paint.next_idx();
            paint.transform_after_rounding_range(
                start,
                end,
                egui::emath::TSTransform::from_translation(remainder),
            );
        });
    }
}

/// The reference's side margins by viewport width (100px, 150px from
/// 1024, 200px from 1280), never wider than leaves 80px of text.
fn content_margin(width: f32) -> f32 {
    let margin: f32 = if width >= 1280.0 {
        200.0
    } else if width >= 1024.0 {
        150.0
    } else {
        100.0
    };
    margin.min((width / 2.0 - 40.0).max(16.0))
}

/// The left-hand margin: 80% of the breakpoint margin, so the lyric
/// box extends further left than the reference margin (C8). The
/// right margin below is the narrower one, the timer following the
/// box's right edge.
fn content_left_margin(width: f32) -> f32 {
    content_margin(width) * 0.80
}

/// The right-hand margin: 30% of the breakpoint margin plus 20px,
/// with a floor (54px plus the same 20px) that keeps room for the
/// next-line timer (whose right edge rides 58px past the box's right
/// edge, at any font). The extra 20px on both terms is the
/// user's measured preference: the box sat a bit too close to the
/// right edge, and the timer gains the same clearance. Together with
/// the left margin above the whole box, timer included, sits further
/// right than the old full-left / 62%-right split, and wider. The
/// config cluster does not move with it: it anchors to the viewport's
/// right edge.
fn content_right_margin(width: f32) -> f32 {
    let margin = content_margin(width);
    let left = margin * 0.80;
    // The timer-room floor never widens the box past its left margin:
    // at a very small viewport the right margin is capped by the left.
    (margin * 0.30 + 20.0).max(74.0f32.min(left)).min(left)
}

/// One row's slot height in every lyrics list (centred stack, scrolling
/// list, unsynced): its content (sub-lines included, rows grow with
/// them and never overlap) over at least one nominal `font + 4` line,
/// plus the 4px the reference line-height adds
/// (`--lyrics-line-height: calc(4px + var(--lyrics-font-size))`).
/// Compact and non-compact spacing therefore agree by construction.
fn line_slot_height(content_height: f32, font_size: f32) -> f32 {
    (content_height + 4.0).max(font_size + 4.0)
}

/// How far the line-spacing setting moves the row pitch from the
/// reference default (27pt): negative tightens, positive loosens, and
/// the default reproduces the established pitch exactly in every
/// behaviour.
fn line_spacing_delta(line_spacing: f32) -> f32 {
    crate::settings::clamp_lyrics_line_spacing(line_spacing)
        - crate::settings::LYRICS_LINE_SPACING_DEFAULT
}

/// One row's full pitch in any list: slot height plus the flow item
/// spacing plus the line-spacing delta. Compact and scrolling compute
/// the same value, so their pitches agree at every setting.
fn line_pitch(slot_height: f32, item_spacing_y: f32, line_spacing: f32) -> f32 {
    slot_height + item_spacing_y + line_spacing_delta(line_spacing)
}

/// (Slot heights come from `RowVisual::ungrown_height`, measured
/// before growth scaling, so scaling can never move a slot.)

/// The natural content height of one plain text line at `font_size`:
/// the lyric face's line box, not the row's `+4` line-height padding.
/// Pause rows have no galley of their own, so they use this for both
/// their slot (so their pitch matches a text row's) and their dot
/// centre (so the dots sit where a text line's visual centre does:
/// half the content height below the row top).
fn nominal_line_content_height(painter: &egui::Painter, font_size: f32) -> f32 {
    painter
        .layout_no_wrap(
            "M".to_string(),
            theme::bold(font_size),
            Color32::WHITE,
        )
        .size()
        .y
}

/// How far one karaoke word has wiped at `position`: 0 before its start,
/// 1 by its end, blended between. Mid-word progress runs over the word
/// duration plus 0.05s — the reference's wipe transition is
/// `calc(var(--word-duration) + 0.05s)` (final_v4 style.css), with the
/// word snapping complete at its end (its completed wipe carries a 0s
/// transition and the active class). A past line reads quiet unless it
/// is still the focused line past its end, which stays lit.
fn karaoke_word_blend(
    position: u32,
    word_start: u32,
    duration: u32,
    line_focused: bool,
    line_end: Option<u32>,
    line_start: u32,
) -> f32 {
    let past =
        line_end.is_some_and(|end| position > end) || (!line_focused && position > line_start);
    if past {
        let lit = line_end.is_some_and(|end| position > end) && line_focused;
        return if lit { 1.0 } else { 0.0 };
    }
    if duration == 0 {
        return if position >= word_start { 1.0 } else { 0.0 };
    }
    if position >= word_start.saturating_add(duration) {
        return 1.0;
    }
    let span = duration.saturating_add(50);
    (position.saturating_sub(word_start) as f32 / span as f32).clamp(0.0, 1.0)
}

/// The words as a page of their own, filling the room under the top bar.
pub fn page(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    header(app, ui, &palette);
    ui.add_space(12.0);
    let viewport = ui.available_rect_before_wrap();
    body(app, ui, &palette, viewport, "page-lyrics-scroll");
}

pub fn fullscreen(app: &mut App, ui: &mut egui::Ui) {
    egui::CentralPanel::default()
        .frame(Frame::new().fill(theme::Palette::dark().window))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            background(app, ui, rect);
            let top = theme::titlebar_inset(ui.ctx()) + 24.0;
            if app.now_playing().is_some() && rect.width() >= COVER_BESIDE_MIN_WIDTH {
                with_cover(app, ui, rect, top);
                return;
            }
            let width = fullscreen_content_width(rect.width());
            let region = Rect::from_min_max(
                pos2(rect.center().x - width / 2.0, rect.top() + top),
                pos2(rect.center().x + width / 2.0, rect.bottom()),
            );
            let mut content = ui.new_child(UiBuilder::new().max_rect(region));
            header(app, &mut content, &theme::Palette::dark());
            content.add_space(20.0);
            track_heading(app, &mut content, &theme::Palette::dark());
            content.add_space(16.0);
            fullscreen_contents(app, &mut content);
        });
}

/// The widest the lyrics get beside the cover, so lines stay easy to read.
const LYRICS_BESIDE_WIDTH: f32 = 640.0;

/// The narrowest window that shows the cover beside the lyrics; narrower
/// ones keep a single column with a small cover in the heading.
const COVER_BESIDE_MIN_WIDTH: f32 = 900.0;

/// Full screen with the cover large: beside the lyrics when there are
/// words to follow, and alone in the middle when there are none, a calm
/// view of what is playing. The shell is the old fullscreen shell kept
/// whole; only its words predicate and empty states read the slot model.
fn with_cover(app: &mut App, ui: &mut egui::Ui, rect: Rect, top: f32) {
    let outer = Rect::from_min_max(
        pos2(rect.left() + 48.0, rect.top() + top),
        pos2(rect.right() - 48.0, rect.bottom() - 40.0),
    );
    let mut header_ui = ui.new_child(UiBuilder::new().max_rect(outer));
    header(app, &mut header_ui, &theme::Palette::dark());
    let below = Rect::from_min_max(
        pos2(outer.left(), header_ui.min_rect().bottom() + 24.0),
        outer.max,
    );
    // The cover moves aside only for words to read.
    let words =
        displayed_fetched(app).is_some_and(|found| !found.instrumental && found.has_content());
    let gap = 64.0;
    let queue_width = if app.show_queue_panel {
        app.settings.queue_width.clamp(
            super::queue::FULLSCREEN_COLUMN_MIN,
            super::queue::FULLSCREEN_COLUMN_MAX,
        )
    } else {
        0.0
    };
    let queue_gap = if app.show_queue_panel { gap } else { 0.0 };
    let lyrics_end = below.right() - queue_width - queue_gap;
    if app.show_queue_panel {
        let queue_rect = Rect::from_min_max(
            pos2(below.right() - queue_width, below.top()),
            pos2(below.right(), below.bottom()),
        );
        let mut queue_ui = ui.new_child(UiBuilder::new().max_rect(queue_rect));
        super::queue::fullscreen_column(app, &mut queue_ui);
    }
    if words {
        if app.show_queue_panel {
            let room = lyrics_end - below.left();
            let side = (room * 0.42).min(below.height() - 90.0).clamp(160.0, 520.0);
            let column = Rect::from_min_size(
                pos2(below.left(), below.center().y - (side + 90.0) / 2.0),
                vec2(side, side + 90.0),
            );
            big_cover(app, ui, column, Align::Min);
            let lyrics_avail = lyrics_end - column.right() - gap;
            let lyrics_width = lyrics_avail.clamp(80.0, LYRICS_BESIDE_WIDTH);
            let lyrics_x = column.right() + gap + (lyrics_avail - lyrics_width).max(0.0) / 2.0;
            let lyrics = Rect::from_min_max(
                pos2(lyrics_x, below.top()),
                pos2(lyrics_x + lyrics_width, below.bottom()),
            );
            let mut content = ui.new_child(UiBuilder::new().max_rect(lyrics));
            fullscreen_contents(app, &mut content);
        } else {
            let side = (below.width() * 0.38)
                .min(below.height() - 90.0)
                .clamp(200.0, 520.0);
            let lyrics_width = (below.width() - side - gap).min(LYRICS_BESIDE_WIDTH);
            let left = below.center().x - (side + gap + lyrics_width) / 2.0;
            let column = Rect::from_min_size(
                pos2(left, below.center().y - (side + 90.0) / 2.0),
                vec2(side, side + 90.0),
            );
            big_cover(app, ui, column, Align::Min);
            let lyrics = Rect::from_min_max(
                pos2(column.right() + gap, below.top()),
                pos2(column.right() + gap + lyrics_width, below.bottom()),
            );
            let mut content = ui.new_child(UiBuilder::new().max_rect(lyrics));
            fullscreen_contents(app, &mut content);
        }
    } else {
        let span = Rect::from_min_max(
            pos2(below.left(), below.top()),
            pos2(lyrics_end, below.bottom()),
        );
        let min_side = if app.show_queue_panel { 160.0 } else { 200.0 };
        let side = (span.height() - 140.0)
            .min(span.width() * 0.5)
            .clamp(min_side, 560.0);
        let column = Rect::from_center_size(span.center(), vec2(side, side + 90.0));
        big_cover(app, ui, column, Align::Center);
        let fetched = displayed_fetched(app);
        let (heading, detail) = if fetched.as_ref().is_some_and(|found| found.instrumental) {
            (
                gettext(app.locale, "Instrumental"),
                gettext(app.locale, "No timed lyrics for this track."),
            )
        } else {
            match &app.lyrics {
                Loadable::Loaded(_) => (
                    gettext(app.locale, "No lyrics"),
                    gettext(app.locale, "No lyrics found for this track."),
                ),
                Loadable::Failed(error) => (
                    gettext(
                        app.locale,
                        // Translators: Keep {error} unchanged. It is the original failure detail.
                        "Couldn't fetch the lyrics: {error}",
                    )
                    .replace("{error}", error)
                    .into(),
                    Default::default(),
                ),
                Loadable::NotLoaded | Loadable::Loading => {
                    (gettext(app.locale, "Loading…"), Default::default())
                }
            }
        };
        let heading = ui.painter().text(
            pos2(column.center().x, column.bottom() + 8.0),
            egui::Align2::CENTER_TOP,
            heading,
            theme::semibold(13.0),
            Color32::from_gray(200),
        );
        if matches!(app.lyrics, Loadable::Failed(_))
            && !fetched.as_ref().is_some_and(|found| found.instrumental)
        {
            let retry = Rect::from_center_size(
                pos2(column.center().x, heading.bottom() + 24.0),
                vec2(column.width(), 32.0),
            );
            let mut retry_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(retry)
                    .layout(Layout::top_down(Align::Center)),
            );
            let label = gettext(app.locale, "Try again");
            if theme::pill_button(&mut retry_ui, &theme::Palette::dark(), &label, false).clicked() {
                app.actions.push(Action::RetryLyrics);
            }
            return;
        }
        ui.painter().text(
            pos2(column.center().x, heading.bottom() + 4.0),
            egui::Align2::CENTER_TOP,
            detail,
            theme::regular(13.0),
            Color32::from_gray(170),
        );
    }
}

/// The playing song's cover filling the top of `column`, with its title and
/// artists beneath, aligned to its left edge or centred.
fn big_cover(app: &mut App, ui: &mut egui::Ui, column: Rect, align: Align) {
    let Some(now) = app.now_playing() else {
        return;
    };
    let side = column.width();
    let cover = Rect::from_min_size(column.min, vec2(side, side));
    let radius = 10.0;
    ui.painter().add(
        egui::epaint::Shadow {
            offset: [0, 18],
            blur: 48,
            spread: 0,
            color: Color32::from_black_alpha(140),
        }
        .as_shape(cover, radius),
    );
    widgets::playing_cover(
        ui,
        &theme::Palette::dark(),
        app.backend.art(),
        "fullscreen-lyrics",
        now.art_url.as_deref().or(now.art_small.as_deref()),
        cover,
        radius,
    );
    let words = Rect::from_min_max(pos2(column.left(), cover.bottom() + 18.0), column.max);
    let mut text = ui.new_child(
        UiBuilder::new()
            .max_rect(words)
            .layout(Layout::top_down(align)),
    );
    text.spacing_mut().item_spacing.y = 4.0;
    text.add(
        egui::Label::new(
            egui::RichText::new(&now.title)
                .font(theme::semibold(22.0))
                .color(Color32::WHITE),
        )
        .truncate(),
    );
    text.add(
        egui::Label::new(
            egui::RichText::new(&now.subtitle)
                .font(theme::regular(14.0))
                .color(Color32::from_gray(225)),
        )
        .truncate(),
    );
}

fn fullscreen_content_width(viewport_width: f32) -> f32 {
    let available = (viewport_width - 48.0).max(0.0);
    (viewport_width * 0.72).clamp(400.0, 960.0).min(available)
}

fn preferred_backdrop_art(small: Option<String>, large: Option<String>) -> Option<String> {
    small.or(large)
}

/// How bright the brightest of the picture may stay behind the words, so a
/// white preset reads like the dimmed art does.
#[cfg(any(test, feature = "milkdrop"))]
const BACKDROP_GLOW: f32 = 0.2;
/// The dimming's limits: even a dark preset's sparks stay this far under the
/// white of the words, and a bright one is never lost altogether.
#[cfg(any(test, feature = "milkdrop"))]
const BACKDROP_DIM: std::ops::RangeInclusive<f32> = 0.2..=0.32;

/// How much of the picture's brightness to keep, for one this bright.
#[cfg(any(test, feature = "milkdrop"))]
fn backdrop_dim(glow: f32) -> f32 {
    (BACKDROP_GLOW / glow.max(0.01)).clamp(*BACKDROP_DIM.start(), *BACKDROP_DIM.end())
}

/// MilkDrop filling `rect`, dimmed so the words stay clear whatever it draws.
/// `false` leaves the art: there is no picture yet, or none to be had.
#[cfg(feature = "milkdrop")]
fn milkdrop_backdrop(app: &mut App, ui: &mut egui::Ui, rect: Rect) -> bool {
    use crate::milkdrop::pane::{Picture, UV};
    if !app.milkdrop_behind_lyrics() {
        return false;
    }
    let ctx = ui.ctx().clone();
    let pixels = rect.size() * ctx.pixels_per_point();
    let picture = app.milkdrop_picture(&ctx, [pixels.x, pixels.y]);
    let Picture::Frame(texture) = picture else {
        if picture == Picture::Waiting {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        } else {
            // No MilkDrop to be had: as if the art was never clicked.
            app.actions.push(Action::LeaveImmersive);
        }
        return false;
    };
    app.immersive_arrived();
    let dim = ctx.animate_value_with_time(
        egui::Id::unique("lyrics-backdrop-dim"),
        backdrop_dim(app.milkdrop_glow()),
        crate::motion::seconds(&ctx, 0.5),
    );
    let tint = Color32::from_gray((dim * 255.0).round() as u8);
    ui.painter()
        .with_clip_rect(rect)
        .image(texture, rect, UV, tint);
    if app.now_playing().is_some_and(|now| now.playing) {
        theme::visualiser_frame(&ctx, Some(app.milkdrop_pane_fps()));
    }
    true
}

/// MilkDrop alone, edge to edge and at full brightness, under the root of the
/// window so that the player bar comes and goes over it without resizing it.
/// Returns whether the controls show.
#[cfg(feature = "milkdrop")]
pub fn immersive(app: &mut App, ui: &mut egui::Ui) -> bool {
    use crate::milkdrop::pane::{Picture, UV};
    let ctx = ui.ctx().clone();
    let rect = ctx.viewport_rect();
    ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
    let pixels = rect.size() * ctx.pixels_per_point();
    match app.milkdrop_picture(&ctx, [pixels.x, pixels.y]) {
        Picture::Frame(texture) => {
            ui.painter().image(texture, rect, UV, Color32::WHITE);
        }
        Picture::Waiting => ctx.request_repaint_after(std::time::Duration::from_millis(100)),
        Picture::None => app.actions.push(Action::LeaveImmersive),
    }
    if app.now_playing().is_some_and(|now| now.playing) {
        theme::visualiser_frame(&ctx, Some(app.milkdrop_pane_fps()));
    }
    let moved = ctx.input(|input| input.pointer.delta() != egui::Vec2::ZERO);
    let now = ctx.input(|input| input.time);
    let left = app.immersive_controls(moved, now);
    match left {
        Some(left) => ctx.request_repaint_after(std::time::Duration::from_secs_f64(left)),
        None => ctx.set_cursor_icon(egui::CursorIcon::None),
    }
    left.is_some()
}

/// Everything in immersive mode that is not a control: any click there brings
/// the view back.
#[cfg(feature = "milkdrop")]
pub fn immersive_click(app: &mut App, ui: &mut egui::Ui) {
    egui::CentralPanel::default()
        .frame(Frame::new())
        .show(ui, |ui| {
            let rect = ui.max_rect();
            if ui
                .interact(rect, ui.scope_id().with("immersive"), Sense::click())
                .clicked()
            {
                app.actions.push(Action::LeaveImmersive);
            }
        });
}

fn background(app: &mut App, ui: &mut egui::Ui, rect: Rect) {
    theme::apply_local(ui, &theme::Palette::dark());
    #[cfg(feature = "milkdrop")]
    if milkdrop_backdrop(app, ui, rect) {
        return;
    }
    let art = app
        .now_playing()
        .and_then(|now| preferred_backdrop_art(now.art_small, now.art_url));
    let painter = ui.painter().with_clip_rect(rect);
    // A custom background colour is the base layer under the blurred
    // art and its veil (the reference's --lyrics-color-background):
    // visible wherever the art/veil lets it through, and the whole
    // backdrop colour when no art paints.
    if let Some(color) = parse_lyrics_color(&app.settings.lyrics_background_color) {
        painter.rect_filled(rect, 0.0, color);
    }
    let image = app
        .lyrics_backdrop
        .texture(ui.ctx(), app.backend.art(), art.as_deref())
        .map(|texture| (texture.id(), texture.resolution_vec2()));
    let (tint, veil) = backdrop_layers(image.map(|_| app.lyrics_backdrop.is_opaque()));
    if let (Some((texture, size)), Some(tint)) = (image, tint) {
        let uv = cover_uv(rect.size(), size);
        let tint = tint.map(Color32::from_gray);
        painter.add(shaded_image(texture, rect, uv, tint));
    }
    if let Some(veil) = veil {
        let [top, bottom] = veil.map(Color32::from_black_alpha);
        painter.add(widgets::vertical_gradient(rect, top, bottom));
    }
}

/// How much of its light the backdrop keeps at the top of the view and at
/// the bottom. It darkens downwards, so the words and the player bar read
/// over any cover.
const BACKDROP_LIGHT: [f32; 2] = [135.0 / 255.0, 135.0 / 255.0 * 160.0 / 255.0];

/// The tint of the blurred art before anything darkens it.
const BACKDROP_ART: u8 = 180;

/// What the backdrop paints, each as its shade at the top and at the bottom
/// of the view: the tint of the blurred art, and black over the whole view.
fn backdrop_layers(art: Option<bool>) -> (Option<[u8; 2]>, Option<[u8; 2]>) {
    let black = BACKDROP_LIGHT.map(|light| (255.0 * (1.0 - light)).round() as u8);
    match art {
        Some(true) => {
            let tint = |light: f32| (f32::from(BACKDROP_ART) * light).round() as u8;
            (Some(BACKDROP_LIGHT.map(tint)), None)
        }
        Some(false) => (Some([BACKDROP_ART; 2]), Some(black)),
        None => (None, Some(black)),
    }
}

/// `texture` over `rect`, cut to `uv` and tinted from `top` down to `bottom`.
fn shaded_image(
    texture: egui::TextureId,
    rect: Rect,
    uv: Rect,
    [top, bottom]: [Color32; 2],
) -> egui::Shape {
    let mut mesh = egui::Mesh::with_texture(texture);
    for (pos, uv, color) in [
        (rect.left_top(), uv.left_top(), top),
        (rect.right_top(), uv.right_top(), top),
        (rect.right_bottom(), uv.right_bottom(), bottom),
        (rect.left_bottom(), uv.left_bottom(), bottom),
    ] {
        mesh.vertices.push(egui::epaint::Vertex { pos, uv, color });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    egui::Shape::mesh(mesh)
}

fn cover_uv(view: egui::Vec2, image: egui::Vec2) -> Rect {
    let ratio = (view.x / view.y.max(1.0)) / (image.x / image.y.max(1.0));
    let size = if ratio > 1.0 {
        vec2(1.0, 1.0 / ratio)
    } else {
        vec2(ratio, 1.0)
    };
    Rect::from_center_size(pos2(0.5, 0.5), size)
}

fn track_heading(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette) {
    if let Some(now) = app.now_playing() {
        ui.horizontal(|ui| {
            let size = 52.0;
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            widgets::playing_cover(
                ui,
                palette,
                app.backend.art(),
                "lyrics-heading",
                app.small_art(&now, size),
                rect,
                4.0,
            );
            ui.vertical(|ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&now.title)
                            .font(theme::semibold(22.0))
                            .color(palette.text),
                    )
                    .truncate(),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&now.subtitle)
                            .font(theme::regular(13.0))
                            .color(palette.secondary),
                    )
                    .truncate(),
                );
            });
        });
    }
}

fn fullscreen_contents(app: &mut App, ui: &mut egui::Ui) {
    let viewport = ui.available_rect_before_wrap();
    body(
        app,
        ui,
        &theme::Palette::dark(),
        viewport,
        "fullscreen-lyrics-scroll",
    );
}

// ---- header: mode tabs and the config cluster ------------------------------

/// The mode the tabs should mark as shown: the store derivation, falling
/// back to the legacy-derived result (demo surfaces seed only that).
fn shown_mode(app: &App) -> Option<LyricsMode> {
    if let Some(mode) = app.lyrics_mode() {
        return Some(mode);
    }
    let fetched = displayed_fetched(app)?;
    derive_mode(
        app.lyrics_track.explicit_mode,
        app.settings.lyrics_mode_lock,
        |mode| fetched.fills(mode),
    )
}

/// A mode tab's label: a bullet marks the locked tab only, as in the
/// reference (final_v4 TabBar.js prefixes `• ` to the lock link; the
/// shown tab is marked by its brightness, not a bullet).
fn mode_tab_label(app: &App, mode: LyricsMode, _shown_mode: Option<LyricsMode>) -> String {
    let name = match mode {
        LyricsMode::Karaoke => gettext(app.locale, "Karaoke"),
        LyricsMode::Synced => gettext(app.locale, "Synced"),
        LyricsMode::Unsynced => gettext(app.locale, "Unsynced"),
    };
    if app.settings.lyrics_mode_lock == Some(mode) {
        format!("\u{2022} {name}")
    } else {
        name.to_string()
    }
}

/// One mode tab: plain text (no pill), bright when shown (a bullet
/// marks the locked tab, whichever it is); click chooses it for this
/// track; double-click or right-click pins (or unpins) it as the
/// persisted lock.
fn mode_tab(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    mode: LyricsMode,
    shown_mode: Option<LyricsMode>,
) {
    let shown = shown_mode == Some(mode);
    let label = mode_tab_label(app, mode, shown_mode);
    let color = if shown {
        palette.text
    } else {
        palette.secondary
    };
    let response = ui.add(
        egui::Label::new(
            egui::RichText::new(&label)
                .font(theme::semibold(13.0))
                .color(color),
        )
        .sense(Sense::click()),
    );
    if response.double_clicked() || response.secondary_clicked() {
        app.actions.push(Action::LockLyricsMode(mode));
    } else if response.clicked() {
        app.actions.push(Action::SetLyricsMode(mode));
    }
}

fn header(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette) {
    ui.horizontal(|ui| {
        // No heading: the tabs sit where the reference puts them, at the
        // top left of the view.
        // The three data tabs are always offered, data or not; a missing
        // slot shows the unavailable face in the body.
        let shown_mode = shown_mode(app);
        let reserve = 190.0;
        let available = (ui.available_width() - reserve).max(80.0);
        let mut needed = 0.0;
        let mut widths = Vec::new();
        for mode in LyricsMode::ALL {
            let label = mode_tab_label(app, mode, shown_mode);
            let w = ui
                .painter()
                .layout_no_wrap(label, theme::semibold(13.0), palette.text)
                .size()
                .x
                + 6.0;
            widths.push(w);
            needed += w + 14.0;
        }
        if needed <= available {
            for mode in LyricsMode::ALL {
                mode_tab(app, ui, palette, mode, shown_mode);
                ui.add_space(14.0);
            }
        } else {
            // Overflow collapses into a More menu, narrowest tabs last.
            let mut shown_width = 0.0;
            let mut shown: Vec<LyricsMode> = Vec::new();
            let more_width = 64.0;
            for (mode, w) in LyricsMode::ALL.iter().zip(&widths) {
                if shown_width + w + more_width > available && !shown.is_empty() {
                    break;
                }
                shown.push(*mode);
                shown_width += w + 4.0;
            }
            for mode in &shown {
                mode_tab(app, ui, palette, *mode, shown_mode);
                ui.add_space(14.0);
            }
            let hidden: Vec<LyricsMode> = LyricsMode::ALL
                .into_iter()
                .filter(|mode| !shown.contains(mode))
                .collect();
            let response =
                theme::soft_button(ui, palette, None, &gettext(app.locale, "More"), false);
            let mut picked: Option<LyricsMode> = None;
            let mut locked: Option<LyricsMode> = None;
            fastframe_ui::Menu::new()
                .id(egui::Id::unique("lyrics-tabs-more"))
                .close_on_click_outside(true)
                .show(&response, |menu| {
                    let ui = menu.ui();
                    for mode in &hidden {
                        let label = mode_tab_label(app, *mode, shown_mode);
                        let item = ui.selectable_label(shown_mode == Some(*mode), label.as_str());
                        if item.double_clicked() || item.secondary_clicked() {
                            locked = Some(*mode);
                        } else if item.clicked() {
                            picked = Some(*mode);
                        }
                    }
                });
            if let Some(mode) = locked {
                app.actions.push(Action::LockLyricsMode(mode));
            } else if let Some(mode) = picked {
                app.actions.push(Action::SetLyricsMode(mode));
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let inside = app.lyrics_fullscreen.is_some();
            let (icon, tip) = if inside {
                (Icon::Shrink, gettext(app.locale, "Leave full screen (Esc)"))
            } else {
                (Icon::Expand, gettext(app.locale, "Full screen lyrics"))
            };
            if theme::icon_button(ui, icon, 18.0, palette.secondary, palette.text, &tip).clicked() {
                app.actions.push(Action::SetLyricsFullscreen(!inside));
            }
        });
    });
}

/// One config-cluster button: its icon centred in a dark rounded square,
/// as the reference's bottom-right icon row draws them.
fn cluster_icon_button(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    icon: Icon,
    tip: &str,
) -> egui::Response {
    let shown = egui::Frame::new()
        .fill(palette.surface)
        .corner_radius(6.0)
        .inner_margin(egui::Margin::same(7))
        .show(ui, |ui| {
            theme::icon_button(ui, icon, 16.0, palette.secondary, palette.text, tip)
        });
    // Menus anchor to the visible framed button, not the smaller
    // icon button inside it: report the frame's rect so a menu's
    // bottom-right corner lands on the button's right edge.
    let mut response = shown.inner;
    response.rect = shown.response.rect;
    response
}

/// The bottom-right config cluster: providers, translation, adjustments,
/// the lyric server, and the debug button when its setting is on. It sits
/// where the reference's cache and load icons were; there are no cache or
/// load controls in this view. Their menus anchor by the panel's
/// bottom-right corner to the clicked button's right edge
/// (`PopoverPlacement::TopEnd`, anchor shifted 5px up for a touch
/// more air above the buttons), extending left and up from it.
fn config_cluster(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette, viewport: Rect) {
    let width = 232.0;
    let rect = Rect::from_min_max(
        pos2(viewport.right() - width - 16.0, viewport.bottom() - 48.0),
        pos2(viewport.right() - 16.0, viewport.bottom() - 12.0),
    );
    let mut cluster = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    let inside = app.lyrics_fullscreen.is_some();
    let _ = inside;
    // Right-to-left layout: the last button added sits left-most. The
    // reference cluster runs debug, translation, providers, adjustments
    // left to right (final_v4 index.js), with our settings gear last.
    server_menu(app, &mut cluster, palette, viewport);
    adjustments_menu(app, &mut cluster, palette);
    providers_menu(app, &mut cluster, palette);
    if translation_button_shows(app) {
        translation_menu(app, &mut cluster, palette);
    }
    if app.settings.lyrics_debug_button {
        debug_menu(app, &mut cluster, palette);
    }
}

/// Whether the translation button shows: a synced or unsynced mode is on
/// screen, and the lines carry a detectable language, an embedded
/// translation, or an advertised one.
fn translation_button_shows(app: &mut App) -> bool {
    let Some(mode) = app.lyrics_mode() else {
        return false;
    };
    if mode == LyricsMode::Karaoke {
        return false;
    }
    let Some(result) = displayed_fetched(app) else {
        return false;
    };
    if result.translation.is_some() || !result.translation_available.is_empty() {
        return true;
    }
    let slot_lines: &[SlotLine] = match mode {
        LyricsMode::Synced => result.synced.as_deref().unwrap_or(&[]),
        LyricsMode::Unsynced => result.unsynced.as_deref().unwrap_or(&[]),
        LyricsMode::Karaoke => &[],
    };
    let texts: Vec<&str> = slot_lines.iter().map(|line| line.text.as_str()).collect();
    crate::lyrics_view::detect_language(
        &texts,
        crate::settings::clamp_lyrics_detect_threshold(app.settings.lyrics_ja_threshold),
        crate::settings::clamp_lyrics_detect_threshold(app.settings.lyrics_hans_threshold),
    )
    .is_some()
}

fn step_delta(minus: bool, plus: bool, by: f32) -> f32 {
    f32::from(i8::from(plus) - i8::from(minus)) * by
}

/// A text field row for a menu, buffered in egui memory under `id` and
/// reported when focus leaves it (Enter or clicking away). The field
/// takes `desired_width` (callers pass the room they have, less any
/// button sharing the row).
/// What a settings text field shows: its stored buffer, unless the value
/// underneath changed (a token refresh, a reset) while the field was not
/// focused, in which case it reseeds from the new value.
fn menu_text_field_value(
    stored: Option<String>,
    seeded: Option<&str>,
    current: &str,
    focused: bool,
) -> String {
    let stale = seeded != Some(current);
    if stale && !focused {
        return current.to_string();
    }
    stored.unwrap_or_else(|| current.to_string())
}

fn menu_text_field(
    ui: &mut egui::Ui,
    id: &str,
    label: &str,
    current: &str,
    hint: &str,
    desired_width: f32,
) -> Option<String> {
    ui.label(label);
    let field_id = ui.make_persistent_id(("lyrics-menu-field", id));
    let seed_id = field_id.with("seed");
    let (stored, seeded) = ui.ctx().data_mut(|data| {
        (
            data.get_temp::<String>(field_id),
            data.get_temp::<String>(seed_id),
        )
    });
    let focused = ui.memory(|memory| memory.has_focus(field_id));
    let stale = seeded.as_deref() != Some(current);
    let mut value = menu_text_field_value(stored, seeded.as_deref(), current, focused);
    let response = ui.add(
        egui::TextEdit::singleline(&mut value)
            .id(field_id)
            .hint_text(hint)
            .desired_width(desired_width.max(120.0)),
    );
    let lost = response.lost_focus();
    ui.ctx().data_mut(|data| {
        data.insert_temp(field_id, value.clone());
        if stale && !focused {
            data.insert_temp(seed_id, current.to_string());
        } else {
            data.insert_temp(seed_id, seeded.unwrap_or_else(|| current.to_string()));
        }
    });
    lost.then_some(value)
}

// ---- popups: titled narrow panels -------------------------------------------

/// A titled narrow panel, the reference popups' shape: a heading, then
/// label-left/control-right rows at a fixed width.
///
/// Backdrop treatment (A1): these popovers deliberately carry no dimmed
/// backdrop, unlike the gear settings modal (`server_menu`). The modal is
/// blocking: nothing behind it is usable while it is open, so it dims the
/// whole app. These panels are the opposite: non-blocking anchored panels
/// whose controls act on what is behind them (Providers shows the
/// searching rows, Adjustments previews live), so dimming the app would
/// hide exactly the lyrics and overlay the user is operating on. The
/// surfaces still match the modal's treatment: the same panel fill, 1px
/// outline and shadow ride on the hosting Menu (see the frame note
/// below); only the backdrop differs, and only for this reason.
fn titled_panel(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    title: &str,
    width: f32,
    rows: impl FnOnce(&mut egui::Ui),
) {
    // No fill or stroke of our own: the hosting Menu's surface is
    // the panel (its overlay fill with the 1px hairline ring). A
    // second fill inside it showed as a second edge a few points in,
    // which read as a thick border.
    egui::Frame::new()
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(width);
            theme::text(ui, title, theme::semibold(14.0), palette.text);
            ui.add_space(8.0);
            rows(ui);
        });
}

/// One panel row: the label at the left, the control right-aligned.
fn panel_row(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    label: &str,
    control: impl FnOnce(&mut egui::Ui),
) {
    let _ = locale;
    ui.horizontal(|ui| {
        // The row spans the panel's inner width edge to edge: label
        // flush left, control flush right, whatever either contains.
        ui.set_width(ui.available_width());
        let (rect, _) = ui.allocate_exact_size(egui::vec2(148.0, 22.0), egui::Sense::hover());
        ui.painter().text(
            rect.left_center(),
            egui::Align2::LEFT_CENTER,
            label,
            theme::semibold(13.0),
            palette.text,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), control);
    });
    ui.add_space(6.0);
}

/// A spinner stepper without a label cell: minus, readout, plus, in
/// FIXED columns (14px cells, a 52px value slot with the text centred
/// in it, 84px in all) painted into one allocated rect. The columns
/// land at identical x in every row regardless of readout length —
/// the previous nested-layout slot shrank to its text, so the plus
/// button drifted row by row.
fn panel_stepper(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    readout: &str,
    minus_tip: &str,
    plus_tip: &str,
) -> (bool, bool) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(84.0, 18.0), egui::Sense::hover());
    let minus_rect = Rect::from_min_size(rect.min, egui::vec2(14.0, 18.0));
    let plus_rect = Rect::from_min_size(
        pos2(rect.right() - 14.0, rect.min.y),
        egui::vec2(14.0, 18.0),
    );
    let minus_r = ui.interact(minus_rect, response.id.with("minus"), Sense::click());
    let plus_r = ui.interact(plus_rect, response.id.with("plus"), Sense::click());
    let minus_color = if minus_r.hovered() {
        palette.text
    } else {
        palette.secondary
    };
    let plus_color = if plus_r.hovered() {
        palette.text
    } else {
        palette.secondary
    };
    theme::paint_icon(ui, Icon::Minus, minus_rect, 14.0, minus_color);
    theme::paint_icon(ui, Icon::Plus, plus_rect, 14.0, plus_color);
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        readout,
        theme::regular(13.0),
        palette.secondary,
    );
    let minus_clicked = minus_r.clicked();
    let plus_clicked = plus_r.clicked();
    minus_r
        .clone()
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    plus_r
        .clone()
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    minus_r.on_hover_text(minus_tip.to_string());
    plus_r.on_hover_text(plus_tip.to_string());
    (minus_clicked, plus_clicked)
}

/// The locked form of `panel_stepper`: the same minus/readout/plus
/// drawn inert, with the denied cursor over the whole control so it
/// reads as locked, not clickable.
fn panel_stepper_locked(ui: &mut egui::Ui, palette: &theme::Palette, readout: &str) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(84.0, 18.0), egui::Sense::hover());
    response.on_hover_cursor(egui::CursorIcon::NotAllowed);
    theme::paint_icon(
        ui,
        Icon::Minus,
        Rect::from_center_size(
            pos2(rect.left() + 7.0, rect.center().y),
            egui::vec2(14.0, 14.0),
        ),
        14.0,
        palette.dim,
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        readout,
        theme::regular(13.0),
        palette.dim,
    );
    theme::paint_icon(
        ui,
        Icon::Plus,
        Rect::from_center_size(
            pos2(rect.right() - 7.0, rect.center().y),
            egui::vec2(14.0, 14.0),
        ),
        14.0,
        palette.dim,
    );
}

/// Whether the demo asked for this menu or modal to open for a capture
/// (`--demo-show lyrics-providers-menu` and friends). Never in a normal
/// build: the flag only exists under the demo feature.
fn demo_lyrics_menu(app: &App, name: &str) -> bool {
    #[cfg(feature = "demo")]
    {
        app.winamp.demo_lyrics_menu.as_deref() == Some(name)
    }
    #[cfg(not(feature = "demo"))]
    {
        let _ = (app, name);
        false
    }
}

/// Whether a `panel_popup_dropdown` popup was open as of the previous
/// pass. The fastframe popover's outside-click check only knows its
/// own overlay registry — an egui ComboBox popup lives in egui's popup
/// memory, so clicking its options reads as "outside" and used to
/// close the whole panel menu. Menus hosting a popup dropdown feed
/// this into `close_on_click_outside` so the popover stays open while
/// its dropdown popup is up.
fn dropdown_popup_was_open(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("lyrics-dropdown-popup-open");
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|data| data.get_temp::<(u64, bool)>(id))
        .is_some_and(|(seen_pass, open)| open && seen_pass + 1 >= pass)
}

/// Records this pass's dropdown-popup open state (accumulated across
/// calls within the pass, so several dropdowns in one panel share it).
fn note_dropdown_popup_open(ctx: &egui::Context, open: bool) {
    let id = egui::Id::unique("lyrics-dropdown-popup-open");
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| {
        let was = data
            .get_temp::<(u64, bool)>(id)
            .is_some_and(|(seen_pass, was_open)| seen_pass == pass && was_open);
        data.insert_temp(id, (pass, was || open));
    });
}

/// A dropdown anywhere (settings modal, panel menus): a button at the
/// given width opening a normal overlay popup selector anchored
/// directly under the button (its top-left at the button's
/// bottom-left), the popup as wide as the button. No inline
/// expansion, so opening or choosing never shifts the surrounding
/// layout. The popup is a plain `Area`, not an egui `Popup`: egui
/// allows only one popup per viewport, so a ComboBox popup inside a
/// fastframe popover menu replaced the menu's own popup registration
/// and the popover closed itself (`follow_popup_memory`). Returns
/// the chosen value.
fn panel_popup_dropdown(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    id: &str,
    current_label: &str,
    options: &[(String, String)],
    selected_value: &str,
    width: f32,
) -> Option<String> {
    let state_id = ui.make_persistent_id(("lyrics-popup-dropdown", id.to_string()));
    let mut open = ui
        .ctx()
        .data_mut(|data| data.get_temp::<bool>(state_id))
        .unwrap_or(false);
    // The demo's settings-dropdown capture asks for this one by name
    // (preset in server_menu); in a normal build the temp is never set.
    if ui
        .ctx()
        .data(|data| data.get_temp::<String>(egui::Id::unique("lyrics-demo-open-dropdown")))
        .as_deref()
        == Some(id)
    {
        open = true;
    }
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 22.0), egui::Sense::click());
    response
        .clone()
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        open = !open;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, palette.surface);
    if response.hovered() {
        painter.rect_filled(rect, 4.0, palette.text.gamma_multiply(0.08));
    }
    painter.rect_stroke(
        rect,
        4.0,
        egui::Stroke::new(1.0, palette.outline),
        egui::StrokeKind::Inside,
    );
    painter.text(
        pos2(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        current_label,
        theme::regular(13.0),
        palette.text,
    );
    painter.text(
        pos2(rect.right() - 8.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        if open { "▴" } else { "▾" },
        theme::regular(13.0),
        palette.secondary,
    );
    let mut picked = None;
    if open {
        let area = egui::Area::new(state_id.with("popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(rect.left(), rect.bottom() + 2.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(palette.panel)
                    .stroke(egui::Stroke::new(1.0, palette.outline))
                    .corner_radius(6.0)
                    .inner_margin(egui::Margin::same(4))
                    .shadow(egui::epaint::Shadow {
                        offset: [0, 4],
                        blur: 12,
                        spread: 0,
                        color: palette.shadow,
                    })
                    .show(ui, |ui| {
                        ui.set_width((width - 8.0).max(40.0));
                        for (label, value) in options {
                            if value.starts_with('\0') {
                                theme::text(ui, label.as_str(), theme::regular(12.0), palette.dim);
                                continue;
                            }
                            if ui
                                .selectable_label(selected_value == value.as_str(), label.as_str())
                                .clicked()
                            {
                                picked = Some(value.clone());
                                open = false;
                            }
                        }
                    });
            });
        // Clicking outside the button and popup, or Escape, closes
        // just the dropdown (the host panel/modal stays).
        let escaped = ui
            .ctx()
            .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let area_rect = area.response.rect;
        let pressed_outside = ui.ctx().input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::PointerButton { pos, pressed: true, .. }
                    if !rect.contains(*pos)
                        && !area_rect.contains(*pos))
            })
        });
        if escaped || pressed_outside {
            open = false;
        }
    }
    note_dropdown_popup_open(ui.ctx(), open);
    ui.ctx().data_mut(|data| data.insert_temp(state_id, open));
    picked
}

/// One labelled toggle as a panel row's right-aligned check. Painted
/// here rather than with egui's checkbox: inside the fastframe Menu
/// (sizing pass, then discarded passes while it settles its size) the
/// egui widget's tick did not follow the value it was given — the debug
/// menu showed ticks with their settings off. The box and tick are
/// drawn from `checked` directly, and a click reports the flipped
/// value through `out`.
fn panel_toggle(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    checked: bool,
    out: &mut Option<bool>,
) {
    let mut value = checked;
    let (rect, response) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    if response.clicked() {
        value = !value;
        *out = Some(value);
    }
    let painter = ui.painter();
    let fill = if response.hovered() {
        palette.surface_hover
    } else {
        palette.surface
    };
    painter.rect_filled(rect, 3.0, fill);
    painter.rect_stroke(
        rect,
        3.0,
        egui::Stroke::new(1.0, palette.outline),
        egui::StrokeKind::Inside,
    );
    if value {
        painter.add(egui::Shape::line(
            vec![
                pos2(rect.left() + 4.0, rect.center().y),
                pos2(rect.center().x - 1.0, rect.bottom() - 4.0),
                pos2(rect.right() - 4.0, rect.top() + 4.0),
            ],
            egui::Stroke::new(1.6, palette.text),
        ));
    }
}

// ---- Providers menu ---------------------------------------------------------

/// The Providers panel: a titled narrow panel whose dropdown picks the
/// displayed result (weaker-slot counts ride inside it as display-only
/// entries), and outlined Find one more / Find all buttons.
#[allow(clippy::too_many_lines)]
fn providers_menu(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette) {
    let locale = app.locale;
    let response = cluster_icon_button(ui, palette, Icon::ListMusic, &gettext(locale, "Providers"));
    let mode = app.lyrics_mode();
    let displayed_id = app.lyrics_track.displayed_id.clone();
    // Scoped to the current track's own session: a background
    // prefetch searching must not hide this menu
    // (`OptionsMenu.js:246-309`).
    let searching_rows: Vec<String> = app.lyrics_current_searching_providers();
    let mut picked: Option<String> = None;
    let mut find_one = false;
    let mut find_all = false;
    // Find during a running sweep was silently dropped app-side; show
    // that instead of offering a dead button.
    let searching = app.lyrics_searching();
    fastframe_ui::Menu::new()
        .id(egui::Id::unique("lyrics-providers-menu"))
        .default_open(demo_lyrics_menu(app, "lyrics-providers-menu"))
        .close_on_click_outside(!dropdown_popup_was_open(ui.ctx()))
        .placement(fastframe_ui::PopoverPlacement::TopEnd)
        .show_beside(
            &response,
            response.rect.translate(egui::vec2(0.0, -5.0)),
            |menu| {
                let ui = menu.ui();
                titled_panel(
                    ui,
                    palette,
                    &gettext(locale, "Lyrics providers"),
                    240.0,
                    |ui| {
                        // "Looking in X…" rides above the dropdown, which
                        // stays usable while the current track searches
                        // (`OptionsMenu.js:246-309`); only the find
                        // buttons give way to the loading lines.
                        if !searching_rows.is_empty() {
                            for id in &searching_rows {
                                theme::text(
                                    ui,
                                    format!(
                                        "{} {}",
                                        gettext(locale, "Looking in"),
                                        provider_display_name(app, id)
                                    ),
                                    theme::regular(13.0),
                                    palette.secondary,
                                );
                            }
                        }
                        let results = &app.lyrics_track.results;
                        let mut ordered: Vec<&FetchedLyrics> = Vec::new();
                        if let Some(found) = results
                            .iter()
                            .find(|r| r.source_id == displayed_id && displayed_id.is_some())
                        {
                            ordered.push(found);
                        }
                        for result in results {
                            let listed = ordered.iter().any(|held| std::ptr::eq(*held, result));
                            let holds = match mode {
                                Some(mode) => result.fills(mode),
                                None => result.has_content(),
                            };
                            if !listed && holds {
                                ordered.push(result);
                            }
                        }
                        if ordered.is_empty() {
                            theme::text(
                                ui,
                                gettext(locale, "No lyrics stored for this track yet"),
                                theme::regular(13.0),
                                palette.secondary,
                            );
                        } else {
                            // The dropdown picks the displayed result, as a
                            // labelled row like every other panel. The
                            // weaker-slot counts (unlisted results holding a
                            // strictly weaker slot than the shown mode) ride
                            // along as display-only dropdown entries: the
                            // reference's disabled select options, never
                            // panel rows of their own.
                            let current = ordered[0];
                            let current_label = provider_row_label(current, true, locale);
                            let mut options: Vec<(String, String)> = ordered
                                .iter()
                                .map(|result| {
                                    (
                                        provider_row_label(result, false, locale),
                                        result.source_id.clone().unwrap_or_default(),
                                    )
                                })
                                .collect();
                            if let Some(shown_mode) = mode {
                                for weaker in LyricsMode::ALL {
                                    let strength = |m: LyricsMode| match m {
                                        LyricsMode::Karaoke => 3,
                                        LyricsMode::Synced => 2,
                                        LyricsMode::Unsynced => 1,
                                    };
                                    if strength(weaker) >= strength(shown_mode) {
                                        continue;
                                    }
                                    let count = results
                                        .iter()
                                        .filter(|result| {
                                            !ordered.iter().any(|held| std::ptr::eq(*held, *result))
                                                && result.fills(weaker)
                                        })
                                        .count();
                                    if count > 0 {
                                        options.push((
                                            format!(
                                                "[{}] {} {}",
                                                weaker_letter(weaker),
                                                count,
                                                if count == 1 {
                                                    gettext(locale, "provider")
                                                } else {
                                                    gettext(locale, "providers")
                                                }
                                            ),
                                            format!("\0{}", weaker_letter(weaker)),
                                        ));
                                    }
                                }
                            }
                            let selected_value = current.source_id.clone().unwrap_or_default();
                            if let Some(id) = panel_popup_dropdown(
                                ui,
                                palette,
                                "providers",
                                &current_label,
                                &options,
                                &selected_value,
                                ui.available_width(),
                            ) {
                                picked = Some(id);
                            }
                        }
                        ui.add_space(8.0);
                        if searching_rows.is_empty() {
                            // The two find buttons centred as a pair (the
                            // panel title above stays left-aligned, like
                            // every other titled panel), under one collective
                            // 1px border rather than a stroke on each button:
                            // the dropdown above already replaced any
                            // "Provider" field label, so the pair is one
                            // control group, not two outlined boxes. They stay
                            // disabled while a sweep searches.
                            ui.vertical_centered(|ui| {
                                egui::Frame::new()
                                    .stroke(egui::Stroke::new(1.0, palette.outline))
                                    .corner_radius(6.0)
                                    .inner_margin(egui::Margin::same(4))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            if ui
                                                .add_enabled(
                                                    !searching,
                                                    egui::Button::new(egui::RichText::new(
                                                        gettext(locale, "Find one more"),
                                                    ))
                                                    .fill(palette.surface),
                                                )
                                                .clicked()
                                            {
                                                find_one = true;
                                            }
                                            ui.add_space(8.0);
                                            if ui
                                                .add_enabled(
                                                    !searching,
                                                    egui::Button::new(egui::RichText::new(
                                                        gettext(locale, "Find all"),
                                                    ))
                                                    .fill(palette.surface),
                                                )
                                                .clicked()
                                            {
                                                find_all = true;
                                            }
                                        });
                                    });
                            });
                        }
                    },
                );
            },
        );
    if let Some(id) = picked {
        app.actions.push(Action::SelectLyricsResult(id));
    } else if find_one {
        app.actions.push(Action::FindMoreLyrics);
    } else if find_all {
        app.actions.push(Action::FindAllLyrics);
    }
}

fn provider_row_label(
    result: &FetchedLyrics,
    current: bool,
    locale: crate::i18n::Locale,
) -> String {
    let name = result
        .source_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| result.source_id.as_deref().unwrap_or("?"));
    let name = if result.fallback {
        gettext(locale, "Fallback ({name})").replace("{name}", name)
    } else {
        name.to_string()
    };
    if current {
        gettext(locale, "{name} (current)").replace("{name}", &name)
    } else {
        name
    }
}

/// One provider's transport tags with the reference's colours
/// (final_v4 Settings.js PROXY_TAG_MARKUP): every tag in the roster's
/// transport list renders, in list order. Lyricsify additionally
/// carries CORS: its solver is reached through the CORS proxy
/// (final_v4 index.js proxies [CORS, FLARESOLVERR]), which the server
/// roster does not repeat. Unknown tags are dropped, as in the
/// reference.
fn transport_tags(id: &str, transports: &[String]) -> Vec<(&'static str, Color32)> {
    let mut wanted: Vec<String> = transports
        .iter()
        .map(|tag| tag.trim().to_ascii_uppercase())
        .collect();
    if id == "lyricsify"
        && wanted.contains(&"FLARESOLVERR".to_string())
        && !wanted.contains(&"CORS".to_string())
    {
        wanted.insert(0, "CORS".to_string());
    }
    wanted
        .iter()
        .filter_map(|tag| match tag.as_str() {
            "CORS" => Some(("[CORS]", Color32::from_rgb(0x21, 0xdf, 0x65))),
            "FLARESOLVERR" => Some(("[FlareSolverr]", Color32::from_rgb(0xff, 0xcc, 0x00))),
            "DIRECT" => Some(("[Direct]", Color32::from_rgb(0xc7, 0xc7, 0xc7))),
            _ => None,
        })
        .collect()
}

fn provider_display_name(app: &App, id: &str) -> String {
    if let Some(result) = app
        .lyrics_track
        .results
        .iter()
        .find(|result| result.source_id.as_deref() == Some(id))
    {
        return provider_row_label(result, false, app.locale);
    }
    app.lyrics_roster
        .iter()
        .find(|provider| provider.id == id && !provider.display_name.is_empty())
        .map(|provider| provider.display_name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// The plain display name an overlay row paints (E3): the roster's
/// registry name first (the reference's `displayName(id)`), then a
/// stored result's own `source_name`, then whatever name the row
/// carries, then the raw id. Never the row label's Fallback/current
/// decorations: the reference underlines and prints the bare name.
fn overlay_provider_name(app: &App, row: &crate::lyrics_view::OverlayRow) -> String {
    if let Some(provider) = app
        .lyrics_roster
        .iter()
        .find(|provider| provider.id == row.id && !provider.display_name.is_empty())
    {
        return provider.display_name.clone();
    }
    if let Some(name) = app
        .lyrics_track
        .results
        .iter()
        .find(|result| result.source_id.as_deref() == Some(row.id.as_str()))
        .and_then(|result| result.source_name.as_deref())
        .filter(|name| !name.is_empty())
    {
        return name.to_string();
    }
    if !row.name.is_empty() {
        return row.name.clone();
    }
    row.id.clone()
}

fn weaker_letter(mode: LyricsMode) -> &'static str {
    match mode {
        LyricsMode::Karaoke => "K",
        LyricsMode::Synced => "S",
        LyricsMode::Unsynced => "U",
    }
}

// ---- Conversions menu -------------------------------------------------------

/// The Conversions panel: provider, display placement, language override,
/// display mode and the convert toggle as label-left/dropdown-right rows
/// — exactly the reference menu's items (detection rates live only on
/// the Settings page there too).
fn translation_menu(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette) {
    let locale = app.locale;
    let response = cluster_icon_button(ui, palette, Icon::Globe, &gettext(locale, "Translation"));
    let result = displayed_fetched(app);
    let family_modes: Option<(&'static str, Vec<&'static str>, String)> = {
        let language = language_code(app, result.as_ref());
        let settings = &app.settings;
        language
            .as_deref()
            .and_then(crate::lyrics_view::friendly_language)
            .map(|family| {
                let (options, current): (Vec<&'static str>, String) = match family {
                    "japanese" => (
                        vec!["furigana", "romaji", "hiragana", "katakana"],
                        settings.lyrics_mode_japanese.clone(),
                    ),
                    "korean" => (vec!["romaja"], settings.lyrics_mode_korean.clone()),
                    _ => (
                        vec!["cn", "hk", "tw", "pinyin"],
                        settings.lyrics_mode_chinese.clone(),
                    ),
                };
                (family, options, current)
            })
    };
    let settings = &app.settings;
    let source = settings.lyrics_translation_source.clone();
    let display = settings.lyrics_translation_display;
    let override_code = settings.lyrics_detect_language_override.clone();
    let convert_on = settings.lyrics_convert;
    let mut new_source: Option<String> = None;
    let mut new_display: Option<crate::settings::LyricsTranslationDisplay> = None;
    let mut new_override: Option<String> = None;
    let mut new_mode: Option<String> = None;
    let mut new_convert: Option<bool> = None;
    fastframe_ui::Menu::new()
        .id(egui::Id::unique("lyrics-translation-menu"))
        .default_open(demo_lyrics_menu(app, "lyrics-conversions-menu"))
        .close_on_click_outside(!dropdown_popup_was_open(ui.ctx()))
        .placement(fastframe_ui::PopoverPlacement::TopEnd)
        .show_beside(
            &response,
            response.rect.translate(egui::vec2(0.0, -5.0)),
            |menu| {
                let ui = menu.ui();
                titled_panel(ui, palette, &gettext(locale, "Conversions"), 280.0, |ui| {
                    // Translation provider.
                    let mut provider_options: Vec<(String, String)> =
                        vec![(gettext(locale, "None").to_string(), "none".to_string())];
                    if let Some(result) = &result {
                        if result.translation.is_some() {
                            provider_options.push((
                                "Chinese (Netease)".to_string(),
                                "neteaseTranslation".to_string(),
                            ));
                        }
                        if let Some(translation) = &result.translation
                            && let Some(language) = translation.language.as_deref()
                            && !translation.lines.is_empty()
                        {
                            provider_options.push((
                                musixmatch_language_label(language),
                                format!("musixmatchTranslation:{language}"),
                            ));
                        }
                        // Advertised languages (the synthetic `en?`
                        // one-shot included) are selectable: choosing
                        // one pulls its lines on demand through the
                        // app's translation cache, and failure says so
                        // instead of silently doing nothing.
                        for language in &result.translation_available {
                            let value = format!("musixmatchTranslation:{language}");
                            if !provider_options.iter().any(|(_, held)| held == &value) {
                                provider_options.push((
                                    musixmatch_language_label(language),
                                    value,
                                ));
                            }
                        }
                    }
                    let current_label = provider_options
                        .iter()
                        .find(|(_, value)| value == &source)
                        .map(|(label, _)| label.clone())
                        .unwrap_or_else(|| gettext(locale, "None").to_string());
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Translation Provider"),
                        |ui| {
                            if let Some(value) = panel_popup_dropdown(
                                ui,
                                palette,
                                "translation-provider",
                                &current_label,
                                &provider_options,
                                &source,
                                ui.available_width(),
                            ) {
                                new_source = Some(value);
                            }
                        },
                    );
                    // Translation display.
                    let display_options: Vec<(String, String)> = vec![
                        (
                            gettext(locale, "Replace").to_string(),
                            "replace".to_string(),
                        ),
                        (
                            gettext(locale, "Below original").to_string(),
                            "below".to_string(),
                        ),
                    ];
                    let display_value = match display {
                        crate::settings::LyricsTranslationDisplay::Replace => "replace",
                        crate::settings::LyricsTranslationDisplay::Below => "below",
                    };
                    let display_label = display_options
                        .iter()
                        .find(|(_, value)| value == display_value)
                        .map(|(label, _)| label.clone())
                        .unwrap_or_default();
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Translation Display"),
                        |ui| {
                            if let Some(value) = panel_popup_dropdown(
                                ui,
                                palette,
                                "translation-display",
                                &display_label,
                                &display_options,
                                display_value,
                                ui.available_width(),
                            ) {
                                new_display = Some(if value == "below" {
                                    crate::settings::LyricsTranslationDisplay::Below
                                } else {
                                    crate::settings::LyricsTranslationDisplay::Replace
                                });
                            }
                        },
                    );
                    // Language override.
                    let override_options: Vec<(String, String)> = vec![
                        (gettext(locale, "Off").to_string(), "off".to_string()),
                        (
                            gettext(locale, "Chinese (Simplified)").to_string(),
                            "zh-hans".to_string(),
                        ),
                        (
                            gettext(locale, "Chinese (Traditional)").to_string(),
                            "zh-hant".to_string(),
                        ),
                        (gettext(locale, "Japanese").to_string(), "ja".to_string()),
                        (gettext(locale, "Korean").to_string(), "ko".to_string()),
                    ];
                    let override_label = override_options
                        .iter()
                        .find(|(_, value)| value == &override_code)
                        .map(|(label, _)| label.clone())
                        .unwrap_or_else(|| gettext(locale, "Off").to_string());
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Language Override"),
                        |ui| {
                            if let Some(value) = panel_popup_dropdown(
                                ui,
                                palette,
                                "translation-override",
                                &override_label,
                                &override_options,
                                &override_code,
                                ui.available_width(),
                            ) {
                                new_override = Some(value);
                            }
                        },
                    );
                    // Display mode for the detected/overridden family.
                    if let Some((_, options, current)) = &family_modes {
                        let mode_options: Vec<(String, String)> = options
                            .iter()
                            .map(|option| {
                                let mut label = option.to_string();
                                if let Some(first) = label.get_mut(0..1) {
                                    first.make_ascii_uppercase();
                                }
                                (label, option.to_string())
                            })
                            .collect();
                        let current_label = mode_options
                            .iter()
                            .find(|(_, value)| value == current)
                            .map(|(label, _)| label.clone())
                            .unwrap_or_default();
                        panel_row(
                            ui,
                            palette,
                            locale,
                            &gettext(locale, "Display Mode"),
                            |ui| {
                                if let Some(value) = panel_popup_dropdown(
                                    ui,
                                    palette,
                                    "translation-display-mode",
                                    &current_label,
                                    &mode_options,
                                    current,
                                    ui.available_width(),
                                ) {
                                    new_mode = Some(value);
                                }
                            },
                        );
                    }
                    panel_row(ui, palette, locale, &gettext(locale, "Convert"), |ui| {
                        panel_toggle(ui, palette, convert_on, &mut new_convert);
                    });
                    // Detection rates are not menu controls (the reference
                    // exposes them only on the Settings page, Advanced);
                    // they stay settings with the reference defaults.
                });
            },
        );
    if let Some(source) = new_source {
        app.actions.push(Action::SetLyricsTranslationSource(source));
    }
    if let Some(display) = new_display {
        app.actions
            .push(Action::SetLyricsTranslationDisplay(display));
    }
    if let Some(override_code) = new_override {
        app.actions
            .push(Action::SetLyricsDetectLanguageOverride(override_code));
    }
    if let Some(mode) = new_mode {
        let family = family_modes.as_ref().map(|(family, _, _)| *family);
        match family {
            Some("japanese") => app.actions.push(Action::SetLyricsJapaneseMode(mode)),
            Some("korean") => app.actions.push(Action::SetLyricsKoreanMode(mode)),
            _ => app.actions.push(Action::SetLyricsChineseMode(mode)),
        }
    }
    if let Some(on) = new_convert {
        app.actions.push(Action::SetLyricsConvert(on));
    }
}

/// A Musixmatch language's menu label, the synthetic fetch entry included.
fn musixmatch_language_label(language: &str) -> String {
    if language == "en?" {
        "Eng (fetch) (Musixmatch)".to_string()
    } else {
        format!("{} (Musixmatch)", language.to_uppercase())
    }
}

// ---- Adjustments menu -------------------------------------------------------

/// The Adjustments panel: font size (in both popups and the modal in
/// the reference) plus the per-track controls that are not already
/// canonical in Settings (track delay, track tempo with its override,
/// compact), matching the reference's division (final_v4
/// OptionsMenu.js Adjustments vs Settings.js).
#[allow(clippy::too_many_lines)]
fn adjustments_menu(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette) {
    let locale = app.locale;
    let response = cluster_icon_button(
        ui,
        palette,
        Icon::AudioLines,
        &gettext(locale, "Adjustments"),
    );
    let settings = &app.settings;
    let centred = settings.lyrics_centred_stack;
    let track_delay = app
        .lyrics_uri
        .as_deref()
        .and_then(|uri| app.lyrics_track_delays.get(uri).copied())
        .unwrap_or_default();
    let tempo_on = settings.lyrics_tempo_override;
    let tempo_value = crate::settings::clamp_lyrics_tempo_value(settings.lyrics_tempo_value);
    // With the override off the readout is the song's own tempo period
    // (the reference's liveTempo), not the pinned value it would use.
    let live_tempo = app
        .lyrics_uri
        .as_deref()
        .and_then(|uri| {
            app.lyrics_tempo_cache
                .iter()
                .rev()
                .find(|(held_uri, _)| held_uri == uri)
        })
        .map(|(_, bpm)| crate::lyrics_view::tempo_period_seconds(*bpm));
    // Off shows the song's own tempo, or unknown when none was
    // measured — never the pinned value it would use while on.
    let shown_tempo = live_tempo.map(|period| period as f32);
    let font_size = crate::settings::clamp_lyrics_font_size(settings.lyrics_font_size);
    let char_height = crate::settings::clamp_lyrics_char_height(settings.lyrics_char_height);
    let subline_size = crate::settings::clamp_lyrics_subline_size(settings.lyrics_subline_size);
    let mut new_centred: Option<bool> = None;
    let mut new_track: Option<i32> = None;
    let mut new_tempo_on: Option<bool> = None;
    let mut new_tempo: Option<f32> = None;
    let mut new_font: Option<f32> = None;
    let mut new_char_height: Option<f32> = None;
    let mut new_subline_size: Option<f32> = None;
    fastframe_ui::Menu::new()
        .id(egui::Id::unique("lyrics-adjustments-menu"))
        .default_open(demo_lyrics_menu(app, "lyrics-adjustments-menu"))
        .close_on_click_outside(true)
        .placement(fastframe_ui::PopoverPlacement::TopEnd)
        .show_beside(
            &response,
            response.rect.translate(egui::vec2(0.0, -5.0)),
            |menu| {
                let ui = menu.ui();
                titled_panel(ui, palette, &gettext(locale, "Adjustments"), 270.0, |ui| {
                    // Font size lives in both popups and the modal in
                    // the reference (OptionsMenu.js:579-586): same
                    // stepper, same action, same 4pt step.
                    panel_row(ui, palette, locale, &gettext(locale, "Font size"), |ui| {
                        let (minus, plus) = panel_stepper(
                            ui,
                            palette,
                            &format!("{font_size:.0}"),
                            &gettext(locale, "Smaller text"),
                            &gettext(locale, "Larger text"),
                        );
                        if minus || plus {
                            new_font = Some(font_size + step_delta(minus, plus, 4.0));
                        }
                    });
                    panel_row(ui, palette, locale, &gettext(locale, "Char height"), |ui| {
                        let (minus, plus) = panel_stepper(
                            ui,
                            palette,
                            &format!("{char_height:.1}x"),
                            &gettext(locale, "Decrease"),
                            &gettext(locale, "Increase"),
                        );
                        if minus || plus {
                            new_char_height = Some(crate::settings::clamp_lyrics_char_height(
                                char_height + step_delta(minus, plus, 0.1),
                            ));
                        }
                    });
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Sub-line text size"),
                        |ui| {
                            let (minus, plus) = panel_stepper(
                                ui,
                                palette,
                                &format!("{subline_size:.2}x"),
                                &gettext(locale, "Decrease"),
                                &gettext(locale, "Increase"),
                            );
                            if minus || plus {
                                new_subline_size =
                                    Some(crate::settings::clamp_lyrics_subline_size(
                                        subline_size + step_delta(minus, plus, 0.05),
                                    ));
                            }
                        },
                    );
                    panel_row(ui, palette, locale, &gettext(locale, "Track delay"), |ui| {
                        let (minus, plus) = panel_stepper(
                            ui,
                            palette,
                            &format!("{track_delay}"),
                            &gettext(locale, "Decrease"),
                            &gettext(locale, "Increase"),
                        );
                        if minus || plus {
                            new_track = Some(track_delay + step_delta(minus, plus, 250.0) as i32);
                        }
                    });
                    panel_row(ui, palette, locale, &gettext(locale, "Track tempo"), |ui| {
                        if tempo_on {
                            let (minus, plus) = panel_stepper(
                                ui,
                                palette,
                                &format!("{tempo_value:.2}s"),
                                &gettext(locale, "Decrease"),
                                &gettext(locale, "Increase"),
                            );
                            if minus || plus {
                                new_tempo = Some(tempo_value + step_delta(minus, plus, 0.05));
                            }
                        } else {
                            // Locked while the override is off: no buttons
                            // to click, and the denied cursor says so. The
                            // value shown is the song's own tempo, or
                            // unknown when none was measured for it.
                            let readout = match shown_tempo {
                                Some(period) => format!("{period:.2}s"),
                                None => "--.--s".to_string(),
                            };
                            panel_stepper_locked(ui, palette, &readout);
                        }
                    });
                    panel_row(ui, palette, locale, &gettext(locale, "Override"), |ui| {
                        panel_toggle(ui, palette, tempo_on, &mut new_tempo_on);
                    });
                    panel_row(ui, palette, locale, &gettext(locale, "Compact"), |ui| {
                        panel_toggle(ui, palette, centred, &mut new_centred);
                    });
                });
            },
        );
    if let Some(on) = new_centred {
        app.actions.push(Action::SetLyricsCentredStack(on));
    }
    if let Some(delay) = new_track {
        app.actions.push(Action::SetLyricsTrackDelayMs(delay));
    }
    if let Some(on) = new_tempo_on {
        app.actions.push(Action::SetLyricsTempoOverride(on));
    }
    if let Some(seconds) = new_tempo {
        app.actions.push(Action::SetLyricsTempoValue(seconds));
    }
    if let Some(size) = new_font {
        app.actions.push(Action::SetLyricsFontSize(size));
    }
    if let Some(height) = new_char_height {
        app.actions.push(Action::SetLyricsCharHeight(height));
    }
    if let Some(size) = new_subline_size {
        app.actions.push(Action::SetLyricsSublineSize(size));
    }
}

/// The language code conversion would run under: the override when set,
/// else detection over the displayed slot's original lines (cached per
/// uri/result/slot; the thresholds are part of the cache key).
fn language_code(app: &mut App, result: Option<&FetchedLyrics>) -> Option<String> {
    let override_code = app.settings.lyrics_detect_language_override.clone();
    if override_code != "off" && !override_code.is_empty() {
        return Some(override_code);
    }
    let result = result?;
    let mode = app.lyrics_mode()?;
    let lines: &[SlotLine] = match mode {
        LyricsMode::Synced => result.synced.as_deref().unwrap_or(&[]),
        LyricsMode::Unsynced => result.unsynced.as_deref().unwrap_or(&[]),
        LyricsMode::Karaoke => result.synced.as_deref().unwrap_or(&[]),
    };
    let key = format!(
        "{}|{}|{}|{}|{}",
        app.lyrics_uri.as_deref().unwrap_or_default(),
        result.source_id.as_deref().unwrap_or("?"),
        mode.name(),
        app.settings.lyrics_ja_threshold,
        app.settings.lyrics_hans_threshold,
    );
    if let Some((held_key, held)) = &app.lyrics_language_cache
        && held_key == &key
    {
        return held.clone();
    }
    let use_original = lines
        .first()
        .and_then(|line| line.original_text.as_ref())
        .is_some();
    let texts: Vec<&str> = lines
        .iter()
        .map(|line| {
            if use_original {
                line.original_text.as_deref().unwrap_or(&line.text)
            } else {
                &line.text
            }
        })
        .collect();
    let detected = crate::lyrics_view::detect_language(
        &texts,
        crate::settings::clamp_lyrics_detect_threshold(app.settings.lyrics_ja_threshold),
        crate::settings::clamp_lyrics_detect_threshold(app.settings.lyrics_hans_threshold),
    )
    .map(str::to_string);
    app.lyrics_language_cache = Some((key, detected.clone()));
    detected
}

// ---- Provider Server settings modal ------------------------------------------

/// The modal rows' description column width. Text fields on modal rows
/// are sized against it (A3): a field taking the whole 602px panel
/// interior read far wider than the 300px description column beside it,
/// while a field sharing its row with a button shrank under any guessed
/// reserve. Fields now measure their trailing button and take the rest
/// of the row, at least the label column's width where the row has room.
const MODAL_LABEL_WIDTH: f32 = 300.0;

/// The width a [`theme::pill_button`] labelled `label` will take,
/// measured from the same medium 13px text it draws, plus its padding:
/// reserving a guessed constant let a wider label push the button onto
/// the next line, away from the field it belongs beside.
fn pill_button_width(ui: &egui::Ui, label: &str) -> f32 {
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::medium(13.0), Color32::WHITE)
        .size()
        .x;
    text_w + 32.0
}

/// A modal-row text field's width: what is left of `available` after the
/// trailing button(s) and their spacing, floored so the field never
/// collapses under the label width the row allots it.
fn modal_field_width(available: f32, reserve: f32) -> f32 {
    (available - reserve).max(120.0)
}

/// One modal row: description (label plus its dim sub-note) on the left,
/// the control right-aligned, in two fresh columns per row — no shared
/// grid id for egui to warn about (the old menu reused one grid id for
/// every section and painted duplicate-ID warnings over the panel).
fn modal_row(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    label: &str,
    desc: Option<&str>,
    control: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(MODAL_LABEL_WIDTH);
            theme::text(ui, label, theme::semibold(13.0), palette.text);
            if let Some(desc) = desc {
                ui.add_space(2.0);
                theme::text(ui, desc, theme::regular(12.0), palette.dim);
            }
        });
        // The control cell is height-capped: an uncapped right-to-left
        // child inherits the scroll area's full height and stretches
        // every row to fill the panel.
        ui.allocate_ui_with_layout(
            egui::vec2(ui.available_width(), 28.0),
            Layout::right_to_left(Align::Center),
            control,
        );
    });
    ui.add_space(8.0);
}

/// A section divider, the dump's `> Title` headings with their rule.
fn modal_section(ui: &mut egui::Ui, palette: &theme::Palette, title: &str) {
    ui.add_space(10.0);
    theme::text(ui, &format!("> {title}"), theme::bold(15.0), palette.text);
    ui.separator();
    ui.add_space(8.0);
}

/// A switch as the reference draws it: a check button, lit when on.
/// Off paints the empty square instead of a dimmed check, so the glyph
/// never shows a tick the setting does not back.
fn modal_switch(ui: &mut egui::Ui, palette: &theme::Palette, checked: bool) -> bool {
    let color = if checked { palette.text } else { palette.dim };
    let icon = if checked { Icon::Check } else { Icon::Square };
    theme::icon_button(ui, icon, 16.0, palette.secondary, color, "").clicked()
}

/// The lyric server settings as a centred modal (the reference config
/// container): title and close, dimmed backdrop behind, its own scroll,
/// width-constrained so nothing reaches past the window edge. Sections
/// follow the dump: Options, Providers, Provider Server, Proxy Services,
/// Debug; rows only exist where the corresponding surface is ported.
fn server_menu(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette, viewport: Rect) {
    let locale = app.locale;
    let id = ui.make_persistent_id("lyrics-server-modal-open");
    let mut open = ui
        .ctx()
        .data_mut(|data| data.get_temp::<bool>(id))
        .unwrap_or(false);
    let response = cluster_icon_button(
        ui,
        palette,
        Icon::Settings,
        &gettext(locale, "Lyric server"),
    );
    if response.clicked() {
        open = !open;
    }
    // The demo's modal captures open it without a click.
    if demo_lyrics_menu(app, "lyrics-settings-modal")
        || demo_lyrics_menu(app, "lyrics-settings-modal-short")
        || demo_lyrics_menu(app, "lyrics-settings-dropdown")
    {
        open = true;
    }
    if !open {
        ui.ctx().data_mut(|data| data.insert_temp(id, false));
        return;
    }
    let settings = &app.settings;
    let font_size = crate::settings::clamp_lyrics_font_size(settings.lyrics_font_size);
    let line_spacing = crate::settings::clamp_lyrics_line_spacing(settings.lyrics_line_spacing);
    let char_spacing = crate::settings::clamp_lyrics_char_spacing(settings.lyrics_char_spacing);
    let char_height = crate::settings::clamp_lyrics_char_height(settings.lyrics_char_height);
    let subline_size = crate::settings::clamp_lyrics_subline_size(settings.lyrics_subline_size);
    let global_delay = crate::settings::clamp_lyrics_delay_ms(settings.lyrics_global_delay_ms);
    let nextup = crate::settings::clamp_lyrics_nextup_time(settings.lyrics_nextup_time);
    let alignment = settings.lyrics_alignment;
    let fullscreen_key_setting = settings.lyrics_fullscreen_key.clone();
    let lines_before = settings.lyrics_lines_before;
    let lines_after = settings.lyrics_lines_after;
    let nextup_scroll = settings.lyrics_nextup_scroll;
    let timer_on = settings.lyrics_nextline_timer;
    let background_color = settings.lyrics_background_color.clone();
    let active_color = settings.lyrics_active_color.clone();
    let nextup_color = settings.lyrics_nextup_color.clone();
    let inactive_color = settings.lyrics_inactive_color.clone();
    let highlight_color = settings.lyrics_highlight_color.clone();
    let ja_threshold = settings.lyrics_ja_threshold;
    let hans_threshold = settings.lyrics_hans_threshold;
    let server_enabled = settings.lyrics_server_enabled;
    let server_url = settings.lyrics_server_url.clone();
    let proxy_on = settings.lyrics_server_proxy;
    let proxy_template = settings.lyrics_server_proxy_template.clone();
    let flare_url = settings.lyrics_server_flaresolverr_url.clone();
    let debug_on = settings.lyrics_debug_button;
    let roster = app.lyrics_roster.clone();
    let disabled = settings.lyrics_server_disabled_providers.clone();
    let preferred = settings.lyrics_server_providers.clone();
    let values = settings.lyrics_server_values.clone();
    let status = if app.lyrics_server_unreachable {
        gettext(locale, "unreachable").to_string()
    } else {
        match &app.lyrics_server_meta {
            Some(meta) if !meta.server_version.is_empty() => {
                gettext(locale, "connected ({version})").replace("{version}", &meta.server_version)
            }
            Some(_) => gettext(locale, "connected").into_owned(),
            None => gettext(locale, "not checked yet").to_string(),
        }
    };
    let mut close = false;
    let mut new_delay: Option<i32> = None;
    let mut new_font: Option<f32> = None;
    let mut new_line_spacing: Option<f32> = None;
    let mut new_char_spacing: Option<f32> = None;
    let mut new_char_height: Option<f32> = None;
    let mut new_subline_size: Option<f32> = None;
    let mut new_nextup: Option<f32> = None;
    let mut new_alignment: Option<LyricsAlignment> = None;
    let mut new_fullscreen_key: Option<String> = None;
    let mut new_before: Option<u32> = None;
    let mut new_after: Option<u32> = None;
    let mut new_scroll: Option<bool> = None;
    let mut new_timer: Option<bool> = None;
    let mut new_background_color: Option<String> = None;
    let mut new_active_color: Option<String> = None;
    let mut new_nextup_color: Option<String> = None;
    let mut new_inactive_color: Option<String> = None;
    let mut new_highlight_color: Option<String> = None;
    let mut new_ja: Option<u32> = None;
    let mut new_hans: Option<u32> = None;
    let mut toggled: Vec<(String, bool)> = Vec::new();
    let mut reordered: Option<Vec<String>> = None;
    let mut edited: Vec<(String, String, String)> = Vec::new();
    let mut new_enabled: Option<bool> = None;
    let mut new_proxy: Option<bool> = None;
    let mut new_url: Option<String> = None;
    let mut test_server = false;
    let mut mint_musixmatch = false;
    let mut new_template: Option<String> = None;
    let mut new_flare: Option<String> = None;
    let mut reset_template = false;
    let mut reset_flare = false;
    let mut new_debug: Option<bool> = None;
    let mut clear_cache = false;

    let ctx = ui.ctx().clone();
    // The demo's dropdown capture presets the Alignment popup open.
    #[cfg(feature = "demo")]
    if demo_lyrics_menu(app, "lyrics-settings-dropdown") {
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique("lyrics-demo-open-dropdown"),
                "modal-alignment".to_string(),
            )
        });
    }
    // A real modal: its backdrop dims the whole app (overlay blocks and
    // every button included, exactly as the Ctrl+K palette dims), the
    // panel sits topmost, and a click on the backdrop (or Esc) closes it.
    // `viewport` is the lyrics body's room (above the player bar), not
    // the whole window: the panel centres on it and fits it with ~20px
    // to spare top and bottom, so its bottom edge never reaches into
    // the player bar.
    let panel_width = 620.0f32.min((viewport.width() - 48.0).max(280.0));
    // Panel height arithmetic: the whole panel (frame padding, title
    // row, scroll viewport) fits the body viewport minus ~20px top
    // and bottom. The scroll viewport's height is the measured
    // content height capped there, so the panel's bottom edge is the
    // last row plus the frame's bottom padding: no reserved strip
    // and no dead space, at any content height or window size. The
    // measurement comes from the previous frame because a modal
    // Area's sizing pass would otherwise shrink the scroll viewport
    // to the area's measured size instead of the cap.
    let cap_scroll = (viewport.height() - 40.0 - 76.0).max(160.0);
    let measured_id = id.with("content-height");
    let measured = ctx
        .data_mut(|data| data.get_temp::<f32>(measured_id))
        .unwrap_or(cap_scroll);
    let panel_max_height = measured.min(cap_scroll);
    let mut measured_now: Option<f32> = None;
    let modal_offset = viewport.center() - ctx.content_rect().center();
    let modal_area =
        egui::Modal::default_area(id).anchor(egui::Align2::CENTER_CENTER, modal_offset);
    let modal = egui::Modal::new(id)
        .area(modal_area)
        .backdrop_color(Color32::from_black_alpha(if palette.dark {
            190
        } else {
            150
        }))
        .frame(
            egui::Frame::new()
                .fill(palette.panel)
                .stroke(egui::Stroke::new(1.0, palette.outline))
                .corner_radius(10.0)
                .inner_margin(egui::Margin::same(20))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 40,
                    spread: 0,
                    color: palette.shadow,
                }),
        )
        .show(&ctx, |ui| {
                    ui.set_width(panel_width);
                    // The title row and its space are 36pt: this makes
                    // the panel exactly the scroll cap plus its title
                    // block, and it is also what makes the modal Area's
                    // sizing pass measure the panel at the cap instead
                    // of its default height (without it the scroll
                    // viewport stops at the measured area height).
                    ui.set_min_height(panel_max_height + 36.0);
                    ui.horizontal(|ui| {
                        theme::text(
                            ui,
                            gettext(locale, "Lyrics settings"),
                            theme::bold(16.0),
                            palette.text,
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if theme::icon_button(
                                ui,
                                Icon::X,
                                16.0,
                                palette.secondary,
                                palette.text,
                                &gettext(locale, "Close"),
                            )
                            .clicked()
                            {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let scroll_output = egui::ScrollArea::vertical()
                        .max_height(panel_max_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // Rows stop 18px short of the scroll
                            // viewport's right edge, so the scrollbar
                            // sits in clear space, never inside text.
                            ui.set_width(panel_width - 18.0);
                            // > Options
                            modal_section(ui, palette, &gettext(locale, "Options"));
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Global delay"),
                                Some("Offset (in ms) across all tracks."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{global_delay}"),
                                        &gettext(locale, "Decrease"),
                                        &gettext(locale, "Increase"),
                                    );
                                    if minus || plus {
                                        new_delay = Some(global_delay.saturating_add(
                                            step_delta(minus, plus, 250.0) as i32,
                                        ));
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Font size"),
                                Some("(or Ctrl + Mouse scroll in main app)"),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{font_size:.0}"),
                                        &gettext(locale, "Smaller text"),
                                        &gettext(locale, "Larger text"),
                                    );
                                    if minus || plus {
                                        new_font =
                                            Some(font_size + step_delta(minus, plus, 4.0));
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Line spacing"),
                                Some("Space between lyric lines, in points."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{line_spacing:.0} pt"),
                                        &gettext(locale, "Less space"),
                                        &gettext(locale, "More space"),
                                    );
                                    if minus || plus {
                                        new_line_spacing = Some(
                                            crate::settings::clamp_lyrics_line_spacing(
                                                line_spacing + step_delta(minus, plus, 4.0),
                                            ),
                                        );
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Char spacing"),
                                Some("Character spacing in lyric lines. 1.0 is the font's natural spacing."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{char_spacing:.2}x"),
                                        &gettext(locale, "Decrease"),
                                        &gettext(locale, "Increase"),
                                    );
                                    if minus || plus {
                                        new_char_spacing = Some(
                                            crate::settings::clamp_lyrics_char_spacing(
                                                char_spacing + step_delta(minus, plus, 0.05),
                                            ),
                                        );
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Char height"),
                                Some("Glyph height in lyric lines. 1.0 is the font's natural height."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{char_height:.1}x"),
                                        &gettext(locale, "Decrease"),
                                        &gettext(locale, "Increase"),
                                    );
                                    if minus || plus {
                                        new_char_height = Some(
                                            crate::settings::clamp_lyrics_char_height(
                                                char_height + step_delta(minus, plus, 0.1),
                                            ),
                                        );
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Sub-line text size"),
                                Some("Text size for translations and converted lines under the main line. 1.0 is the default size."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{subline_size:.2}x"),
                                        &gettext(locale, "Decrease"),
                                        &gettext(locale, "Increase"),
                                    );
                                    if minus || plus {
                                        new_subline_size = Some(
                                            crate::settings::clamp_lyrics_subline_size(
                                                subline_size + step_delta(minus, plus, 0.05),
                                            ),
                                        );
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Next-up time"),
                                Some("Synced lyrics: how long before its start the next line takes the next-up colour. 0 disables it."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{nextup:.2}s"),
                                        &gettext(locale, "Decrease"),
                                        &gettext(locale, "Increase"),
                                    );
                                    if minus || plus {
                                        new_nextup =
                                            Some(nextup + step_delta(minus, plus, 0.25));
                                    }
                                },
                            );
                            let alignment_options: Vec<(String, String)> = vec![
                                (gettext(locale, "Left").to_string(), "left".to_string()),
                                (gettext(locale, "Centre").to_string(), "centre".to_string()),
                                (gettext(locale, "Right").to_string(), "right".to_string()),
                            ];
                            let alignment_value = match alignment {
                                LyricsAlignment::Left => "left",
                                LyricsAlignment::Centre => "centre",
                                LyricsAlignment::Right => "right",
                            };
                            let alignment_label = alignment_options
                                .iter()
                                .find(|(_, value)| value == alignment_value)
                                .map(|(label, _)| label.clone())
                                .unwrap_or_default();
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Alignment"),
                                None,
                                |ui| {
                                    if let Some(value) = panel_popup_dropdown(
                                        ui,
                                        palette,
                                        "modal-alignment",
                                        &alignment_label,
                                        &alignment_options,
                                        alignment_value,
                                        150.0,
                                    ) {
                                        new_alignment = Some(match value.as_str() {
                                            "left" => LyricsAlignment::Left,
                                            "right" => LyricsAlignment::Right,
                                            _ => LyricsAlignment::Centre,
                                        });
                                    }
                                },
                            );
                            // Fullscreen hotkey (Settings.js:1146-1149
                            // ConfigHotkey; default f12 there, while
                            // unset here keeps this app's F key).
                            let mut hotkey_options: Vec<(String, String)> = vec![(
                                gettext(locale, "F (default)").to_string(),
                                String::new(),
                            )];
                            for n in 1..=12 {
                                hotkey_options
                                    .push((format!("F{n}"), format!("f{n}")));
                            }
                            let hotkey_label = if fullscreen_key_setting.is_empty() {
                                gettext(locale, "F (default)").to_string()
                            } else {
                                fullscreen_key_setting.to_ascii_uppercase()
                            };
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Fullscreen hotkey"),
                                None,
                                |ui| {
                                    if let Some(value) = panel_popup_dropdown(
                                        ui,
                                        palette,
                                        "modal-fullscreen-key",
                                        &hotkey_label,
                                        &hotkey_options,
                                        &fullscreen_key_setting,
                                        150.0,
                                    ) {
                                        new_fullscreen_key = Some(value);
                                    }
                                },
                            );
                            for (label, current, out) in [
                                (
                                    gettext(locale, "Compact synced: Lines to show before"),
                                    lines_before,
                                    &mut new_before,
                                ),
                                (
                                    gettext(locale, "Compact synced: Lines to show after"),
                                    lines_after,
                                    &mut new_after,
                                ),
                            ] {
                                let options: Vec<(String, String)> = (0..=4)
                                    .map(|n| (n.to_string(), n.to_string()))
                                    .collect();
                                let current_value = current.to_string();
                                let row_id = format!("modal-lines-{label}");
                                modal_row(ui, palette, &label.to_string(), None, |ui| {
                                    if let Some(value) = panel_popup_dropdown(
                                        ui,
                                        palette,
                                        &row_id,
                                        &current_value,
                                        &options,
                                        &current_value,
                                        150.0,
                                    ) && let Ok(parsed) = value.parse::<u32>()
                                    {
                                        *out = Some(parsed);
                                    }
                                });
                            }
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Compact Synced: Next-up scroll"),
                                None,
                                |ui| {
                                    if modal_switch(ui, palette, nextup_scroll) {
                                        new_scroll = Some(!nextup_scroll);
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Compact Synced: Next-line timer"),
                                None,
                                |ui| {
                                    if modal_switch(ui, palette, timer_on) {
                                        new_timer = Some(!timer_on);
                                    }
                                },
                            );
                            // The reference's five colour inputs
                            // (Settings.js:1187-1217), as hex text
                            // fields: empty resets that role to its
                            // theme default, an unparseable entry is
                            // ignored rather than stored.
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Background color"),
                                None,
                                |ui| {
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "lyrics-background-color",
                                        "",
                                        &background_color,
                                        "#rrggbb",
                                        ui.available_width(),
                                    ) {
                                        let trimmed = value.trim();
                                        if trimmed.is_empty() {
                                            new_background_color = Some(String::new());
                                        } else if let Some(color) =
                                            parse_lyrics_color(trimmed)
                                        {
                                            new_background_color =
                                                Some(format_lyrics_color(color));
                                        }
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Active text color"),
                                None,
                                |ui| {
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "lyrics-active-color",
                                        "",
                                        &active_color,
                                        "#rrggbb",
                                        ui.available_width(),
                                    ) {
                                        let trimmed = value.trim();
                                        if trimmed.is_empty() {
                                            new_active_color = Some(String::new());
                                        } else if let Some(color) =
                                            parse_lyrics_color(trimmed)
                                        {
                                            new_active_color =
                                                Some(format_lyrics_color(color));
                                        }
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Next-up text color"),
                                Some("Synced lyrics: the line that is about to take over, during the lead time before its start."),
                                |ui| {
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "lyrics-nextup-color",
                                        "",
                                        &nextup_color,
                                        "#rrggbb",
                                        ui.available_width(),
                                    ) {
                                        let trimmed = value.trim();
                                        if trimmed.is_empty() {
                                            new_nextup_color = Some(String::new());
                                        } else if let Some(color) =
                                            parse_lyrics_color(trimmed)
                                        {
                                            new_nextup_color =
                                                Some(format_lyrics_color(color));
                                        }
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Inactive text color"),
                                None,
                                |ui| {
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "lyrics-inactive-color",
                                        "",
                                        &inactive_color,
                                        "#rrggbb",
                                        ui.available_width(),
                                    ) {
                                        let trimmed = value.trim();
                                        if trimmed.is_empty() {
                                            new_inactive_color = Some(String::new());
                                        } else if let Some(color) =
                                            parse_lyrics_color(trimmed)
                                        {
                                            new_inactive_color =
                                                Some(format_lyrics_color(color));
                                        }
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Highlight text background"),
                                None,
                                |ui| {
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "lyrics-highlight-color",
                                        "",
                                        &highlight_color,
                                        "#rrggbb",
                                        ui.available_width(),
                                    ) {
                                        let trimmed = value.trim();
                                        if trimmed.is_empty() {
                                            new_highlight_color = Some(String::new());
                                        } else if let Some(color) =
                                            parse_lyrics_color(trimmed)
                                        {
                                            new_highlight_color =
                                                Some(format_lyrics_color(color));
                                        }
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Text convertion: Japanese Detection threshold (Advanced)"),
                                Some("Checks if whenever Kana is dominant in lyrics. If the result passes the threshold, it's most likely Japanese, and vice versa. This setting is in percentage."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{ja_threshold}"),
                                        &gettext(locale, "Decrease"),
                                        &gettext(locale, "Increase"),
                                    );
                                    if minus || plus {
                                        new_ja = Some(
                                            (ja_threshold as i32
                                                + step_delta(minus, plus, 5.0) as i32)
                                                .clamp(0, 100) as u32,
                                        );
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Text convertion: Traditional-Simplified Detection threshold (Advanced)"),
                                Some("Checks if whenever Traditional or Simplified is dominant in lyrics. If the result passes the threshold, it's most likely Simplified, and vice versa. This setting is in percentage."),
                                |ui| {
                                    let (minus, plus) = panel_stepper(
                                        ui,
                                        palette,
                                        &format!("{hans_threshold}"),
                                        &gettext(locale, "Decrease"),
                                        &gettext(locale, "Increase"),
                                    );
                                    if minus || plus {
                                        new_hans = Some(
                                            (hans_threshold as i32
                                                + step_delta(minus, plus, 5.0) as i32)
                                                .clamp(0, 100) as u32,
                                        );
                                    }
                                },
                            );

                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Clear Memory Cache"),
                                Some("Loaded lyrics are cached in memory for faster reloading. Press this button to clear the cached lyrics from memory."),
                                |ui| {
                                    if theme::pill_button(
                                        ui,
                                        palette,
                                        &gettext(locale, "Clear memory cache"),
                                        false,
                                    )
                                    .clicked()
                                    {
                                        clear_cache = true;
                                    }
                                },
                            );

                            // > Providers (the server roster)
                            modal_section(ui, palette, &gettext(locale, "Providers"));
                            if roster.is_empty() {
                                theme::text(
                                    ui,
                                    gettext(locale, "No roster yet. Run a fetch first."),
                                    theme::regular(13.0),
                                    palette.dim,
                                );
                            } else {
                                let merged =
                                    crate::lyrics_server::ServerConfig {
                                        enabled: server_enabled,
                                        url: server_url.clone(),
                                        proxy: proxy_on,
                                        proxy_template: proxy_template.clone(),
                                        flaresolverr_url: flare_url.clone(),
                                        providers: preferred.clone(),
                                        disabled: disabled.clone(),
                                        values: values.clone(),
                                    }
                                    .merged_queue(&roster);
                                for provider in &roster {
                                    let on = !disabled.contains(&provider.id);
                                    ui.horizontal(|ui| {
                                        // Fixed text column: name, description
                                        // and tags wrap/truncate inside the
                                        // panel width minus the controls'
                                        // reserve, so a long label (Musixmatch)
                                        // cannot widen the row and push the
                                        // chevrons/checkbox out of alignment
                                        // row to row.
                                        let text_width =
                                            (ui.available_width() - 96.0).max(120.0);
                                        ui.vertical(|ui| {
                                            ui.set_width(text_width);
                                            // Name, description and transport
                                            // tags stack at natural line
                                            // height with no extra gaps.
                                            ui.spacing_mut().item_spacing.y = 0.0;
                                            theme::text(
                                                ui,
                                                &provider.display_name,
                                                theme::semibold(13.0),
                                                palette.text,
                                            );
                                            if !provider.desc.is_empty() {
                                                theme::text(
                                                    ui,
                                                    &provider.desc,
                                                    theme::regular(12.0),
                                                    palette.dim,
                                                );
                                            }
                                            let tags =
                                                transport_tags(&provider.id, &provider.transport);
                                            if !tags.is_empty() {
                                                ui.horizontal(|ui| {
                                                    ui.set_width(text_width);
                                                    for (tag, color) in tags {
                                                        theme::text(
                                                            ui,
                                                            tag,
                                                            theme::regular(12.0),
                                                            color,
                                                        );
                                                    }
                                                });
                                            }
                                        });
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                let mut new_on: Option<bool> = None;
                                                panel_toggle(ui, palette, on, &mut new_on);
                                                if let Some(checked) = new_on {
                                                    toggled
                                                        .push((provider.id.clone(), checked));
                                                }
                                                let position = merged
                                                    .iter()
                                                    .position(|id| id == &provider.id);
                                                if let Some(index) = position {
                                                    if theme::icon_button(
                                                        ui,
                                                        Icon::ChevronDown,
                                                        12.0,
                                                        palette.secondary,
                                                        palette.text,
                                                        &gettext(locale, "Move down"),
                                                    )
                                                    .clicked()
                                                        && index + 1 < merged.len()
                                                    {
                                                        let mut next = merged.clone();
                                                        next.swap(index, index + 1);
                                                        reordered = Some(next);
                                                    }
                                                    if theme::icon_button(
                                                        ui,
                                                        Icon::ChevronUp,
                                                        12.0,
                                                        palette.secondary,
                                                        palette.text,
                                                        &gettext(locale, "Move up"),
                                                    )
                                                    .clicked()
                                                        && index > 0
                                                    {
                                                        let mut next = merged.clone();
                                                        next.swap(index, index - 1);
                                                        reordered = Some(next);
                                                    }
                                                }
                                            },
                                        );
                                    });
                                    // Musixmatch keeps its token field
                                    // even when the roster declares no
                                    // token item: synthesize the one item
                                    // shape the branch below keys on, so
                                    // the field (and its Refresh mint
                                    // path) exists either way.
                                    let synthetic_token;
                                    let config_items: &[crate::lyrics_server::RosterConfigItem] =
                                        if provider.id == "musixmatch"
                                            && !provider
                                                .config
                                                .iter()
                                                .any(|item| item.key == "token")
                                        {
                                            synthetic_token = vec![
                                                crate::lyrics_server::RosterConfigItem {
                                                    key: "token".to_string(),
                                                    label: "User token".to_string(),
                                                    kind: "secret".to_string(),
                                                    generated: true,
                                                    ..Default::default()
                                                },
                                            ];
                                            &synthetic_token
                                        } else {
                                            &provider.config
                                        };
                                    for item in config_items {
                                        // Generated items are client-supplied
                                        // (the reference excludes them from
                                        // its fields too): the Spotify token
                                        // rides in sweep auth and is never
                                        // typed here. The one exception is
                                        // Musixmatch's token, which keeps its
                                        // field plus a Refresh button below.
                                        if item.generated
                                            && !(provider.id == "musixmatch" && item.key == "token")
                                        {
                                            continue;
                                        }
                                        // The Spotify token never gets an
                                        // entry field here, generated or
                                        // not: when the session minted one
                                        // it travels as `auth.spotifyToken`
                                        // and the sweep body strips any
                                        // stored values token
                                        // (`lyrics_server::SweepBody::request_json`),
                                        // so a typed field would only ever
                                        // be a second, competing token.
                                        if provider.id == "spotify" && item.key == "token" {
                                            continue;
                                        }
                                        let current = values
                                            .get(&provider.id)
                                            .and_then(|held| held.get(&item.key))
                                            .cloned()
                                            .or_else(|| {
                                                item.default.as_ref().and_then(|value| {
                                                    value.as_str().map(str::to_string)
                                                })
                                            })
                                            .unwrap_or_default();
                                        if item.kind == "select" && !item.options.is_empty() {
                                            modal_row(ui, palette, &item.label, None, |ui| {
                                                    let options: Vec<(String, String)> =
                                                        item.options
                                                            .iter()
                                                            .map(|option| {
                                                                (
                                                                    option.clone(),
                                                                    option.clone(),
                                                                )
                                                            })
                                                            .collect();
                                                    let label = if current.is_empty() {
                                                        options
                                                            .first()
                                                            .map(|(label, _)| label.clone())
                                                            .unwrap_or_default()
                                                    } else {
                                                        current.clone()
                                                    };
                                                    if let Some(value) = panel_popup_dropdown(
                                                        ui,
                                                        palette,
                                                        &format!(
                                                            "provider-select-{}-{}",
                                                            provider.id, item.key
                                                        ),
                                                        &label,
                                                        &options,
                                                        &current,
                                                        150.0,
                                                    ) {
                                                        edited.push((
                                                            provider.id.clone(),
                                                            item.key.clone(),
                                                            value,
                                                        ));
                                                    }
                                                },
                                            );
                                        } else if provider.id == "musixmatch" && item.key == "token" {
                                            // The one generated token the
                                            // user may also paste by hand,
                                            // with the reference's Refresh
                                            // button beside the field
                                            // (minting runs in the backend;
                                            // the token is never logged).
                                            // No label text: label + field +
                                            // button overflowed the panel
                                            // width and pushed the button
                                            // out from under the field.
                                            ui.horizontal(|ui| {
                                                // Measured reserve, not a
                                                // guessed constant: the
                                                // Refresh button stays
                                                // beside its field instead
                                                // of wrapping under it
                                                // when the reserve undershoots
                                                // the button's real width.
                                                let field_width = modal_field_width(
                                                    ui.available_width(),
                                                    pill_button_width(
                                                        ui,
                                                        &gettext(locale, "Refresh token"),
                                                    ) + 8.0,
                                                );
                                                let field_edit = menu_text_field(
                                                    ui,
                                                    &format!("{}:{}", provider.id, item.key),
                                                    "",
                                                    &current,
                                                    &item.hint.clone().unwrap_or_default(),
                                                    field_width,
                                                );
                                                if theme::pill_button(
                                                    ui,
                                                    palette,
                                                    &gettext(locale, "Refresh token"),
                                                    false,
                                                )
                                                .clicked()
                                                {
                                                    mint_musixmatch = true;
                                                    // The mint replaces the
                                                    // field's value: a blur
                                                    // commit from this same
                                                    // frame must not put the
                                                    // old token back.
                                                    edited.retain(|(id, key, _)| {
                                                        !(id == &provider.id
                                                            && key == &item.key)
                                                    });
                                                } else if let Some(value) = field_edit {
                                                    edited.push((
                                                        provider.id.clone(),
                                                        item.key.clone(),
                                                        value,
                                                    ));
                                                }
                                            });
                                        } else {
                                            // Label left, field right in
                                            // the full control column (the
                                            // label column's width less its
                                            // spacing at this panel width),
                                            // like every other modal row.
                                            let mut field_edit = None;
                                            modal_row(
                                                ui,
                                                palette,
                                                &item.label,
                                                None,
                                                |ui| {
                                                    field_edit = menu_text_field(
                                                        ui,
                                                        &format!(
                                                            "{}:{}",
                                                            provider.id, item.key
                                                        ),
                                                        "",
                                                        &current,
                                                        &item.hint.clone().unwrap_or_default(),
                                                        ui.available_width(),
                                                    );
                                                },
                                            );
                                            if let Some(value) = field_edit {
                                                edited.push((
                                                    provider.id.clone(),
                                                    item.key.clone(),
                                                    value,
                                                ));
                                            }
                                        }
                                    }
                                    ui.add_space(8.0);
                                }
                            }

                            // > Provider Server
                            modal_section(ui, palette, &gettext(locale, "Provider Server"));
                            theme::text(
                                ui,
                                gettext(
                                    locale,
                                    "Runs the provider fetch layer in a standalone server (server_v1/). Off = the local fallback chain answers.",
                                ),
                                theme::regular(12.0),
                                palette.dim,
                            );
                            ui.add_space(6.0);
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Use provider server"),
                                None,
                                |ui| {
                                    if modal_switch(ui, palette, server_enabled) {
                                        new_enabled = Some(!server_enabled);
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Route provider server through the CORS proxy"),
                                None,
                                |ui| {
                                    if modal_switch(ui, palette, proxy_on) {
                                        new_proxy = Some(!proxy_on);
                                    }
                                },
                            );
                            // Label left, controls right, like every
                            // other modal row: inside the right-to-left
                            // control cell the button lands at the right
                            // edge and the field fills what is left of it.
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Server URL"),
                                None,
                                |ui| {
                                    let field_width = modal_field_width(
                                        ui.available_width(),
                                        pill_button_width(ui, &gettext(locale, "Test")) + 8.0,
                                    );
                                    if theme::pill_button(
                                        ui,
                                        palette,
                                        &gettext(locale, "Test"),
                                        false,
                                    )
                                    .clicked()
                                    {
                                        test_server = true;
                                    }
                                    ui.add_space(8.0);
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "server-url",
                                        "",
                                        &server_url,
                                        crate::settings::DEFAULT_LYRICS_SERVER_URL,
                                        field_width,
                                    ) {
                                        new_url = Some(value);
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Server status"),
                                None,
                                |ui| {
                                    theme::text(
                                        ui,
                                        &status,
                                        theme::regular(13.0),
                                        palette.text,
                                    );
                                },
                            );

                            // > Proxy Services
                            modal_section(ui, palette, &gettext(locale, "Proxy Services"));
                            theme::text(
                                ui,
                                gettext(
                                    locale,
                                    "Changes apply to the next fetch. {url} in the CORS proxy template is replaced with the request URL.",
                                ),
                                theme::regular(12.0),
                                palette.dim,
                            );
                            ui.add_space(6.0);
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "CORS Proxy"),
                                None,
                                |ui| {
                                    let field_width = modal_field_width(
                                        ui.available_width(),
                                        pill_button_width(ui, &gettext(locale, "Reset")) + 8.0,
                                    );
                                    if theme::pill_button(
                                        ui,
                                        palette,
                                        &gettext(locale, "Reset"),
                                        false,
                                    )
                                    .clicked()
                                    {
                                        reset_template = true;
                                    }
                                    ui.add_space(8.0);
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "server-proxy-template",
                                        "",
                                        &proxy_template,
                                        "CORS Proxy Template",
                                        field_width,
                                    ) {
                                        new_template = Some(value);
                                    }
                                },
                            );
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "FlareSolverr"),
                                None,
                                |ui| {
                                    let field_width = modal_field_width(
                                        ui.available_width(),
                                        pill_button_width(ui, &gettext(locale, "Reset")) + 8.0,
                                    );
                                    if theme::pill_button(
                                        ui,
                                        palette,
                                        &gettext(locale, "Reset"),
                                        false,
                                    )
                                    .clicked()
                                    {
                                        reset_flare = true;
                                    }
                                    ui.add_space(8.0);
                                    if let Some(value) = menu_text_field(
                                        ui,
                                        "server-flaresolverr",
                                        "",
                                        &flare_url,
                                        "FlareSolverr URL",
                                        field_width,
                                    ) {
                                        new_flare = Some(value);
                                    }
                                },
                            );

                            // > Debug
                            modal_section(ui, palette, &gettext(locale, "Debug"));
                            modal_row(
                                ui,
                                palette,
                                &gettext(locale, "Show debug button"),
                                Some("Adds a debug button next to the lyrics providers button (fetch-overlay controls)."),
                                |ui| {
                                    if modal_switch(ui, palette, debug_on) {
                                        new_debug = Some(!debug_on);
                                    }
                                },
                            );
                        });
                    measured_now = Some(scroll_output.content_size.y);
        });
    if let Some(height) = measured_now {
        ctx.data_mut(|data| data.insert_temp(measured_id, height));
    }
    // A dropdown popup dismissal (backdrop click / Esc) closes only
    // the dropdown, not the modal under it.
    if modal.should_close() && !dropdown_popup_was_open(&ctx) {
        close = true;
    }
    ctx.data_mut(|data| data.insert_temp(id, open && !close));
    if let Some(delay) = new_delay {
        app.actions.push(Action::SetLyricsGlobalDelayMs(delay));
    }
    if let Some(size) = new_font {
        app.actions.push(Action::SetLyricsFontSize(size));
    }
    if let Some(spacing) = new_line_spacing {
        app.actions.push(Action::SetLyricsLineSpacing(spacing));
    }
    if let Some(spacing) = new_char_spacing {
        app.actions.push(Action::SetLyricsCharSpacing(spacing));
    }
    if let Some(height) = new_char_height {
        app.actions.push(Action::SetLyricsCharHeight(height));
    }
    if let Some(size) = new_subline_size {
        app.actions.push(Action::SetLyricsSublineSize(size));
    }
    if let Some(seconds) = new_nextup {
        app.actions.push(Action::SetLyricsNextupTime(seconds));
    }
    if let Some(alignment) = new_alignment {
        app.actions.push(Action::SetLyricsAlignment(alignment));
    }
    if let Some(key) = new_fullscreen_key {
        app.actions.push(Action::SetLyricsFullscreenKey(key));
    }
    if let Some(count) = new_before {
        app.actions.push(Action::SetLyricsLinesBefore(count));
    }
    if let Some(count) = new_after {
        app.actions.push(Action::SetLyricsLinesAfter(count));
    }
    if let Some(on) = new_scroll {
        app.actions.push(Action::SetLyricsNextupScroll(on));
    }
    if let Some(on) = new_timer {
        app.actions.push(Action::SetLyricsNextlineTimer(on));
    }
    if let Some(color) = new_background_color {
        app.actions.push(Action::SetLyricsBackgroundColor(color));
    }
    if let Some(color) = new_active_color {
        app.actions.push(Action::SetLyricsActiveColor(color));
    }
    if let Some(color) = new_nextup_color {
        app.actions.push(Action::SetLyricsNextupColor(color));
    }
    if let Some(color) = new_inactive_color {
        app.actions.push(Action::SetLyricsInactiveColor(color));
    }
    if let Some(color) = new_highlight_color {
        app.actions.push(Action::SetLyricsHighlightColor(color));
    }
    if let Some(threshold) = new_ja {
        app.actions.push(Action::SetLyricsJaThreshold(threshold));
    }
    if let Some(threshold) = new_hans {
        app.actions.push(Action::SetLyricsHansThreshold(threshold));
    }
    if let Some(on) = new_enabled {
        app.actions.push(Action::SetLyricsServerEnabled(on));
    }
    if let Some(on) = new_proxy {
        app.actions.push(Action::SetLyricsServerProxy(on));
    }
    if let Some(url) = new_url {
        app.actions.push(Action::SetLyricsServerUrl(url));
    }
    if test_server {
        app.actions.push(Action::TestLyricsServer);
    }
    if mint_musixmatch {
        app.actions.push(Action::RefreshMusixmatchToken);
    }
    if let Some(template) = new_template {
        app.actions
            .push(Action::SetLyricsServerProxyTemplate(template));
    }
    if let Some(url) = new_flare {
        app.actions
            .push(Action::SetLyricsServerFlaresolverrUrl(url));
    }
    if let Some(on) = new_debug {
        app.actions.push(Action::SetLyricsDebugButton(on));
    }
    if clear_cache {
        app.actions.push(Action::ClearLyricsMemoryCache);
    }
    if let Some(order) = reordered {
        app.actions.push(Action::SetLyricsServerProviders(order));
    }
    for (id, on) in toggled {
        app.actions
            .push(Action::SetLyricsServerProviderEnabled(id, on));
    }
    for (provider, key, value) in edited {
        app.actions
            .push(Action::SetLyricsServerProviderValue(provider, key, value));
    }
    // Resets come last: clicking one blurs a field in the same frame, and
    // its commit must not overwrite the reset.
    if reset_template {
        app.actions.push(Action::SetLyricsServerProxyTemplate(
            crate::settings::DEFAULT_LYRICS_PROXY_TEMPLATE.to_string(),
        ));
    }
    if reset_flare {
        app.actions.push(Action::SetLyricsServerFlaresolverrUrl(
            crate::settings::DEFAULT_LYRICS_FLARESOLVERR_URL.to_string(),
        ));
    }
}

/// The debug menu, only reachable while its setting shows the bug button:
/// the reference's five controls (OptionsMenu.js:673-709) in its order:
/// console logging, disable overlay line removal (our Keep overlay
/// blocks), fake overlay search, start at deletion, clear overlay,
/// plus our Debug button row that hides the button again.
fn debug_menu(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette) {
    let locale = app.locale;
    let response = cluster_icon_button(ui, palette, Icon::CircleAlert, &gettext(locale, "Debug"));
    let no_remove = app.settings.lyrics_overlay_no_remove;
    let debug_on = app.settings.lyrics_debug_button;
    let console_logging = app.settings.lyrics_overlay_debug;
    let test_deletion = app.settings.lyrics_overlay_test_deletion;
    let mut new_no_remove: Option<bool> = None;
    let mut new_debug: Option<bool> = None;
    let mut new_console: Option<bool> = None;
    let mut new_test_deletion: Option<bool> = None;
    let mut run_fake = false;
    let mut clear_overlay = false;
    fastframe_ui::Menu::new()
        .id(egui::Id::unique("lyrics-debug-menu"))
        .default_open(demo_lyrics_menu(app, "lyrics-debug-menu"))
        .close_on_click_outside(true)
        .placement(fastframe_ui::PopoverPlacement::TopEnd)
        .show_beside(
            &response,
            response.rect.translate(egui::vec2(0.0, -5.0)),
            |menu| {
                let ui = menu.ui();
                titled_panel(ui, palette, &gettext(locale, "Debug"), 240.0, |ui| {
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Console logging"),
                        |ui| {
                            panel_toggle(ui, palette, console_logging, &mut new_console);
                        },
                    );
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Keep overlay blocks"),
                        |ui| {
                            panel_toggle(ui, palette, no_remove, &mut new_no_remove);
                        },
                    );
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Fake overlay search"),
                        |ui| {
                            if theme::pill_button(
                                ui,
                                palette,
                                &gettext(locale, "Run test"),
                                false,
                            )
                            .clicked()
                            {
                                run_fake = true;
                            }
                        },
                    );
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Start at deletion"),
                        |ui| {
                            panel_toggle(ui, palette, test_deletion, &mut new_test_deletion);
                        },
                    );
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Clear overlay"),
                        |ui| {
                            if theme::pill_button(
                                ui,
                                palette,
                                &gettext(locale, "Clear overlay"),
                                false,
                            )
                            .clicked()
                            {
                                clear_overlay = true;
                            }
                        },
                    );
                    panel_row(
                        ui,
                        palette,
                        locale,
                        &gettext(locale, "Debug button"),
                        |ui| {
                            panel_toggle(ui, palette, debug_on, &mut new_debug);
                        },
                    );
                });
            },
        );
    if let Some(on) = new_no_remove {
        app.actions.push(Action::SetLyricsOverlayNoRemove(on));
    }
    if let Some(on) = new_debug {
        app.actions.push(Action::SetLyricsDebugButton(on));
    }
    if let Some(on) = new_console {
        app.actions.push(Action::SetLyricsOverlayDebug(on));
    }
    if let Some(on) = new_test_deletion {
        app.actions.push(Action::SetLyricsOverlayTestDeletion(on));
    }
    if run_fake {
        app.actions.push(Action::RunFakeOverlay);
    }
    if clear_overlay {
        app.actions.push(Action::ClearLyricsOverlay);
    }
}

// ---- body: state resolution, composition, rendering -------------------------

/// One timed display row: composed text (synced) or karaoke words with
/// their below-row material resolved.
enum TimedRow {
    Text(ComposedLine),
    Kara(KaraokeLine, Option<String>),
}

impl TimedLine for TimedRow {
    fn start_ms(&self) -> u32 {
        match self {
            TimedRow::Text(line) => line.start_ms(),
            TimedRow::Kara(line, _) => line.start_ms(),
        }
    }
    fn end_ms(&self) -> Option<u32> {
        match self {
            TimedRow::Text(line) => line.end_ms(),
            TimedRow::Kara(line, _) => line.end_ms(),
        }
    }
    fn pause(&self) -> bool {
        match self {
            TimedRow::Text(line) => line.pause(),
            TimedRow::Kara(line, _) => line.pause(),
        }
    }
}

impl MakePause for TimedRow {
    fn pause_at(start_ms: u32, end_ms: u32) -> Self {
        TimedRow::Text(ComposedLine::pause_at(start_ms, end_ms))
    }
}

/// Parses a stored lyric colour: `#rgb`, `#rrggbb` or `#rrggbbaa`
/// (the reference's colour inputs accept CSS colour strings; hex is
/// the subset this app stores back). Anything else reads as unset.
fn parse_lyrics_color(text: &str) -> Option<Color32> {
    let hex = text.trim().strip_prefix('#')?;
    let pair = |at: usize| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok();
    match hex.len() {
        3 => {
            let digit = |at: usize| {
                u8::from_str_radix(hex.get(at..at + 1)?, 16)
                    .ok()
                    .map(|n| n * 16 + n)
            };
            Some(Color32::from_rgb(digit(0)?, digit(1)?, digit(2)?))
        }
        6 => Some(Color32::from_rgb(pair(0)?, pair(2)?, pair(4)?)),
        8 => Some(Color32::from_rgba_unmultiplied(
            pair(0)?,
            pair(2)?,
            pair(4)?,
            pair(6)?,
        )),
        _ => None,
    }
}

/// The stored spelling of a parsed lyric colour, for the settings
/// field: `#rrggbb`, or `#rrggbbaa` when alpha carries information.
fn format_lyrics_color(color: Color32) -> String {
    // `Color32` stores premultiplied alpha, so `r()`/`g()`/`b()` are
    // the premultiplied bytes, not the unmultiplied CSS values the
    // stored spelling holds: writing those back darkened every
    // translucent colour (`#11223344` was stored as `#05090e44`).
    // Convert back to unmultiplied first. That conversion is exact
    // at alpha 255 and lossy below it (premultiplication to `u8`
    // cannot be undone exactly, and alpha 0 discards the RGB), which
    // is ecolor's documented behaviour for this pair of conversions.
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{:02x}{:02x}{:02x}", r, g, b)
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", r, g, b, a)
    }
}

/// The view colours: the sung line takes the palette's text colour
/// (white on dark, as the reference's active colour defaults to its text
/// colour — never the accent), inactive lines the quiet tone, next-up
/// its own step between them. Each role takes the user's custom colour
/// from settings when one is stored (the reference's five colour
/// inputs); unset keeps the theme derivation, except next-up, whose
/// unset default is the reference's own (subtext at 0.8 alpha,
/// index.js:182 `rgba(var(--spice-rgb-subtext),0.8)`).
struct RowColours {
    active: Color32,
    quiet: Color32,
    next_up: Color32,
}

fn row_colours(app: &App, palette: &theme::Palette) -> RowColours {
    let quiet_default = if palette.dark {
        palette
            .text
            .gamma_multiply(if app.milkdrop_behind_lyrics() {
                0.62
            } else {
                0.42
            })
    } else {
        palette.secondary
    };
    let quiet = parse_lyrics_color(&app.settings.lyrics_inactive_color)
        .unwrap_or(quiet_default);
    // The reference's nextup-color default verbatim: the subtext
    // colour at 0.8 alpha, replacing the old fixed blend between the
    // quiet and active tones.
    let next_up_default = palette.secondary.gamma_multiply(0.8);
    let active =
        parse_lyrics_color(&app.settings.lyrics_active_color).unwrap_or(palette.text);
    RowColours {
        next_up: parse_lyrics_color(&app.settings.lyrics_nextup_color)
            .unwrap_or(next_up_default),
        active,
        quiet,
    }
}

/// The hover/highlight colour: the user's highlight colour when one
/// is stored, else the active colour (the previous behaviour).
fn lyrics_highlight_color(app: &App, fallback: Color32) -> Color32 {
    parse_lyrics_color(&app.settings.lyrics_highlight_color).unwrap_or(fallback)
}

/// The words in the wide layout. `viewport` is the room the body gets;
/// the centred stack fills it, the scrolling list scrolls inside it.
fn body(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    viewport: Rect,
    salt: &'static str,
) {
    // Ctrl+wheel over the words resizes them, as the reference does.
    if ui.rect_contains_pointer(viewport) {
        let wheel = ui.input(|input| {
            (input.modifiers.ctrl || input.modifiers.command) && input.smooth_scroll_delta.y != 0.0
        });
        if wheel {
            let delta = ui.input(|input| input.smooth_scroll_delta.y);
            let size = crate::settings::clamp_lyrics_font_size(app.settings.lyrics_font_size);
            let next = size + delta.signum() * 4.0;
            if next != size {
                app.actions.push(Action::SetLyricsFontSize(next));
            }
        }
    }
    let (playing_timed, credit_result) = render_body(app, ui, palette, viewport, salt);
    config_cluster(app, ui, palette, viewport);
    if let Some(found) = &credit_result {
        credit_caption(app, ui, palette, viewport, found);
    }
    overlay_blocks(app, ui, palette, viewport);
    if app
        .lyrics_overlay
        .has_animating_block_at(app.lyrics_now_ms())
    {
        // Overlay motion paints at 60fps only while a block is painting
        // geometry or opacity motion, including its creation slide, its
        // final margin collapse in `Gone`, and even paused or showing
        // unsynced lyrics.
        ui.ctx()
            .request_repaint_after(crate::lyrics_view::OVERLAY_FPS_RATE);
    } else if !app.lyrics_overlay.blocks.is_empty() {
        // A static block (Fetching, a hold, or a debug-frozen removal)
        // still needs the lifecycle ticker and searching dots, but never
        // the whole-window 60fps repaint.
        ui.ctx()
            .request_repaint_after(crate::lyrics_view::OVERLAY_STATIC_RATE);
    }
    if playing_timed.is_some() {
        // The reference's position ticker runs at 50ms for both timed
        // pages (final_v4 Pages.js `useTrackPosition`); the synced
        // page kept 100ms here, which the timer and pause dots felt.
        ui.ctx()
            .request_repaint_after(crate::lyrics_view::APP_FPS_RATE);
    }
}

/// The provider credit caption at the viewport's bottom right, who
/// provided the words plus copyright. It sits above the config cluster
/// with a real 10px gap and fully inside the viewport, buttons unmoved:
/// the strip below the cluster is only 12px tall, so a caption there
/// either sat ~3px from the cluster and ran past the viewport bottom
/// (the old placement) or overlapped the buttons. Above the cluster is
/// the one placement that keeps all three constraints at once.
fn credit_caption(
    app: &App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    viewport: Rect,
    result: &FetchedLyrics,
) {
    // A local file's own words carry no credit, as in the reference.
    if result.fallback && result.source_id.as_deref() == Some("local") {
        return;
    }
    let name = result
        .source_name
        .clone()
        .filter(|name| !name.is_empty())
        .or_else(|| result.source_id.clone());
    let Some(name) = name else {
        return;
    };
    let mut text = gettext(app.locale, "Lyrics provided by {name}")
        .replace("{name}", &name)
        .to_string();
    if let Some(copyright) = &result.copyright {
        for line in copyright.lines() {
            let line = line.trim();
            if !line.is_empty() {
                text.push_str(&format!(" • {line}"));
            }
        }
    }
    // The cluster rect's top edge (`config_cluster`: bottom-48), less a
    // real 10px gap: the caption's bottom edge lands there, so the text
    // (11px) sits fully inside the viewport above the buttons.
    let caption_bottom = viewport.bottom() - 48.0 - 10.0;
    ui.painter().text(
        pos2(viewport.right() - 16.0, caption_bottom),
        egui::Align2::RIGHT_BOTTOM,
        text,
        theme::regular(11.0),
        palette.dim,
    );
}

/// Renders the state and the lines; returns the mode when a timed view is
/// playing (for the repaint cadence) and the displayed result (for the
/// credit caption), each when there is one.
fn render_body(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    viewport: Rect,
    salt: &'static str,
) -> (Option<LyricsMode>, Option<FetchedLyrics>) {
    let Some(now) = app.now_playing() else {
        centred_state(
            ui,
            palette,
            viewport,
            Icon::Mic,
            &gettext(app.locale, "Nothing playing"),
            &gettext(app.locale, "Play a song to see its lyrics."),
        );
        return (None, None);
    };
    // Resolve the mode and the displayed result over stored results (or
    // the legacy-derived one for surfaces that seed the old field).
    let has_stored = !app.lyrics_track.results.is_empty();
    let derived_mode = derive_mode(
        app.lyrics_track.explicit_mode,
        app.settings.lyrics_mode_lock,
        |mode| {
            if has_stored {
                app.lyrics_track.results.iter().any(|r| r.fills(mode))
            } else {
                displayed_fetched(app).is_some_and(|found| found.fills(mode))
            }
        },
    );
    let result = match derived_mode {
        Some(mode) => {
            if has_stored {
                app.lyrics_pick(mode).cloned()
            } else {
                displayed_fetched(app)
            }
        }
        None => displayed_fetched(app),
    };
    let Some(result) = result else {
        match &app.lyrics {
            Loadable::NotLoaded | Loadable::Loading => {
                centred_loading(ui, palette, app.locale, viewport);
            }
            Loadable::Failed(error) => {
                let message = gettext(
                    app.locale,
                    // Translators: Keep {error} unchanged. It is the original failure detail.
                    "Couldn't fetch the lyrics: {error}",
                )
                .replace("{error}", error);
                if centred_error(ui, palette, app.locale, viewport, &message) {
                    app.actions.push(Action::RetryLyrics);
                }
            }
            Loadable::Loaded(_) => {
                centred_no_lyrics(ui, palette, app.locale, viewport);
            }
        }
        return (None, None);
    };
    if result.instrumental {
        centred_state(
            ui,
            palette,
            viewport,
            Icon::Music,
            &gettext(app.locale, "Instrumental"),
            &gettext(app.locale, "No timed lyrics for this track."),
        );
        return (None, None);
    }
    let Some(mode) = derived_mode else {
        unavailable_face(ui, palette, viewport);
        return (None, None);
    };
    if !result.fills(mode) {
        unavailable_face(ui, palette, viewport);
        return (None, None);
    }

    let delay = app.lyrics_delay_for(&now.uri);
    let position =
        (i64::from(now.position_ms) + i64::from(delay)).clamp(0, i64::from(u32::MAX)) as u32;
    let settings = &app.settings;
    let font_size = crate::settings::clamp_lyrics_font_size(settings.lyrics_font_size);
    let display_below =
        settings.lyrics_translation_display == crate::settings::LyricsTranslationDisplay::Below;
    let colours = row_colours(app, palette);
    // Leading pause rows, prepended after `process_pause_lines` so
    // they are always there whatever the first line's start: two in
    // the centred stack, one in the scrolling list — the reference's
    // compact page prepends two empty lines to the processed lyrics
    // and its expanded page one (final_v4 Pages.js), where ours
    // prepended before processing and dropped the row whenever the
    // first line started sooner than the 8s pause threshold.
    let leading_pauses = if settings.lyrics_centred_stack { 2 } else { 1 };

    match mode {
        LyricsMode::Unsynced => {
            let lines = result.unsynced.clone().unwrap_or_default();
            let composed = compose_for(app, &result, mode, &lines, display_below);
            unsynced_rows(app, ui, palette, viewport, &composed, font_size, &colours);
            (None, Some(result.clone()))
        }
        LyricsMode::Synced => {
            let lines = result.synced.clone().unwrap_or_default();
            let composed = compose_for(app, &result, mode, &lines, display_below);
            let mut rows: Vec<TimedRow> = (0..leading_pauses)
                .map(|_| TimedRow::Text(ComposedLine::pause_at(0, 0)))
                .collect();
            rows.extend(
                process_pause_lines(&composed)
                    .into_iter()
                    .map(TimedRow::Text),
            );
            timed_rows(
                app,
                ui,
                palette,
                viewport,
                salt,
                &now.uri,
                rows,
                position,
                font_size,
                &colours,
                false,
                now.playing,
            );
            (now.playing.then_some(mode), Some(result.clone()))
        }
        LyricsMode::Karaoke => {
            let lines = result.karaoke.clone().unwrap_or_default();
            // No below-row material for karaoke: the reference's
            // karaoke branch paints the raw karaoke lines, never the
            // composed (converted/stacked) synced slot (final_v4
            // index.js karaoke branch), so the synced slot's material
            // is not carried under the word wipe.
            let processed = process_pause_lines(&lines);
            let mut rows: Vec<TimedRow> = (0..leading_pauses)
                .map(|_| TimedRow::Kara(KaraokeLine::pause_at(0, 0), None))
                .collect();
            rows.extend(
                processed
                    .into_iter()
                    .map(|line| TimedRow::Kara(line, None)),
            );
            timed_rows(
                app,
                ui,
                palette,
                viewport,
                salt,
                &now.uri,
                rows,
                position,
                font_size,
                &colours,
                true,
                now.playing,
            );
            (now.playing.then_some(mode), Some(result.clone()))
        }
    }
}

/// A block of `height` centred in `viewport` both ways: the reference
/// overlay's loading and empty states sit in the middle of the view, not
/// anchored to its top-left.
fn centred_block(viewport: Rect, height: f32) -> Rect {
    Rect::from_center_size(
        viewport.center(),
        vec2(viewport.width(), height.min(viewport.height())),
    )
}

/// The loading spinner and its word, centred in the view.
fn centred_loading(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    viewport: Rect,
) {
    let painter = ui.painter().clone();
    let label = gettext(locale, "Loading…");
    let font = theme::regular(13.0);
    let text_w = painter
        .layout_no_wrap(label.to_string(), font.clone(), palette.secondary)
        .size()
        .x;
    let spinner_size = 18.0;
    let total = spinner_size + 8.0 + text_w;
    let centre = viewport.center();
    let spinner_rect = Rect::from_center_size(
        pos2(centre.x - total / 2.0 + spinner_size / 2.0, centre.y),
        vec2(spinner_size, spinner_size),
    );
    let mut child = ui.new_child(UiBuilder::new().max_rect(spinner_rect));
    theme::spinner(&mut child, spinner_size, palette.accent);
    painter.text(
        pos2(centre.x - total / 2.0 + spinner_size + 8.0, centre.y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        palette.secondary,
    );
}

/// A centred empty state: icon tile, title and body centred in the
/// lyrics area (below the mode tabs, above the player bar — the
/// `viewport` every caller passes).
fn centred_state(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    viewport: Rect,
    icon: Icon,
    title: &str,
    body: &str,
) {
    // tile 48 + gap 12 + title + gap 4 + body
    let block = centred_block(viewport, 98.0);
    let painter = ui.painter().clone();
    let tile = Rect::from_min_size(block.min, vec2(48.0, 48.0));
    let tile = Rect::from_center_size(pos2(block.center().x, tile.center().y), vec2(48.0, 48.0));
    painter.rect_filled(tile, 10.0, palette.secondary.gamma_multiply(0.16));
    theme::paint_icon(ui, icon, tile, 24.0, palette.dim);
    let title_rect = painter.text(
        pos2(block.center().x, tile.bottom() + 12.0),
        egui::Align2::CENTER_TOP,
        title,
        theme::semibold(15.0),
        palette.text,
    );
    painter.text(
        pos2(block.center().x, title_rect.bottom() + 4.0),
        egui::Align2::CENTER_TOP,
        body,
        theme::regular(12.0),
        palette.secondary,
    );
}

/// The no-lyrics state, centred in the lyrics area.
fn centred_no_lyrics(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    viewport: Rect,
) {
    centred_state(
        ui,
        palette,
        viewport,
        Icon::Mic,
        &gettext(locale, "No lyrics"),
        &gettext(locale, "No lyrics found for this track."),
    );
}

/// The fetch-failure state: the message (one line, cut with an
/// ellipsis past the column width, as `theme::text` cut it) over a
/// Try again pill, the whole block centred vertically in the lyrics
/// area by its measured height. Returns whether retry was clicked.
fn centred_error(
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    locale: crate::i18n::Locale,
    viewport: Rect,
    message: &str,
) -> bool {
    let column_width = (viewport.width() * 0.6).min(560.0);
    let galley = crate::bidi::layout(
        ui.painter(),
        message,
        theme::regular(13.0),
        palette.text,
        column_width,
        1,
        Some(crate::bidi::ELLIPSIS),
    );
    let (message_w, message_h) = (galley.size().x, galley.size().y);
    // The pill row's height at this size; the 12px gap rides with it in
    // the measured block, so the block centres on what is painted.
    const RETRY_ROW: f32 = 32.0;
    let block_h = message_h + 12.0 + RETRY_ROW;
    let top = viewport.center().y - block_h / 2.0;
    ui.painter().galley(
        pos2(viewport.center().x - message_w / 2.0, top),
        galley,
        palette.text,
    );
    let retry_rect = Rect::from_min_size(
        pos2(
            viewport.center().x - column_width / 2.0,
            top + message_h + 12.0,
        ),
        vec2(column_width, RETRY_ROW),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(retry_rect)
            .layout(Layout::top_down(Align::Center)),
    );
    theme::pill_button(&mut child, palette, &gettext(locale, "Try again"), false).clicked()
}

/// The `(• _ • )` face for a mode no stored result fills, centred in
/// the lyrics area like the other empty states, at the reference's
/// unavailable-page size and weight (final_v4 style.css:
/// `font-size: 88px; font-weight: 700`).
fn unavailable_face(ui: &mut egui::Ui, palette: &theme::Palette, viewport: Rect) {
    ui.painter().text(
        viewport.center(),
        egui::Align2::CENTER_CENTER,
        "(• _ • )",
        theme::bold(88.0),
        palette.secondary,
    );
}

/// The ALT lines for `result` through the on-demand translation cache
/// first (`fetch.js` `translationLines`): a pulled `(uri, source,
/// language)` entry wins, else the embedded lines show and cache for
/// the next visit or provider pick.
fn alt_lines_for(app: &mut App, result: &FetchedLyrics) -> Option<Vec<SlotLine>> {
    let source_setting = app.settings.lyrics_translation_source.clone();
    let (source, language): (&str, &str) =
        if let Some(language) = source_setting.strip_prefix("musixmatchTranslation:") {
            (
                "musixmatchTranslation",
                if language == "en?" { "en" } else { language },
            )
        } else if source_setting == "neteaseTranslation" {
            ("neteaseTranslation", "")
        } else {
            return alt_lines(&app.settings, result).map(<[SlotLine]>::to_vec);
        };
    if let Some(cached) = app.cached_lyrics_translation(source, language) {
        return Some(cached);
    }
    let embedded = alt_lines(&app.settings, result).map(<[SlotLine]>::to_vec);
    if let Some(lines) = &embedded {
        app.cache_lyrics_translation(source, language, lines.clone());
    }
    embedded
}

/// The ALT (provider translation) lines for `result`, when the selected
/// source has embedded lines to show. An advertised-but-not-embedded
/// Musixmatch language has none until pulled, and leaves the
/// originals untouched.
fn alt_lines<'a>(
    settings: &crate::settings::Settings,
    result: &'a FetchedLyrics,
) -> Option<&'a [SlotLine]> {
    let source = settings.lyrics_translation_source.as_str();
    if source == "neteaseTranslation" {
        return result.translation.as_ref().map(|t| t.lines.as_slice());
    }
    if let Some(language) = source.strip_prefix("musixmatchTranslation:") {
        let translation = result.translation.as_ref()?;
        let held = translation.language.as_deref()?;
        if held.eq_ignore_ascii_case(language) && !translation.lines.is_empty() {
            return Some(translation.lines.as_slice());
        }
    }
    None
}

/// Composition for one slot: conversion (cached per provider/slot/target)
/// plus the translation source selected in settings. Returns the display
/// lines; conversion derives at render time and is never stored in the
/// result.
fn compose_for(
    app: &mut App,
    result: &FetchedLyrics,
    slot: LyricsMode,
    lines: &[SlotLine],
    display_below: bool,
) -> Vec<ComposedLine> {
    let target_is_pinyin = app.settings.lyrics_mode_chinese == "pinyin"
        && crate::lyrics_view::friendly_language(
            &language_code(app, Some(result)).unwrap_or_default(),
        ) == Some("chinese");
    let converted = converted_for(app, result, slot, lines);
    let alt = alt_lines_for(app, result);
    compose_lines(
        lines,
        alt.as_deref(),
        converted.as_deref(),
        target_is_pinyin,
        display_below,
    )
}

/// The cached conversion for these lines, computed on first use. `None`
/// when convert is off, the language has no conversion, or the target is
/// the language itself.
fn converted_for(
    app: &mut App,
    result: &FetchedLyrics,
    slot: LyricsMode,
    lines: &[SlotLine],
) -> Option<Vec<ConvertedLine>> {
    if !app.settings.lyrics_convert || lines.is_empty() {
        return None;
    }
    // Karaoke word arrays never convert; the synced slot converts instead
    // and its text becomes the karaoke below-row material.
    let language = language_code(app, Some(result))?;
    let friendly = crate::lyrics_view::friendly_language(&language)?;
    let target_setting = match friendly {
        "japanese" => app.settings.lyrics_mode_japanese.clone(),
        "korean" => app.settings.lyrics_mode_korean.clone(),
        _ => app.settings.lyrics_mode_chinese.clone(),
    };
    let target = ConvertTarget::from_setting(&target_setting)?;
    // The key carries everything the result depends on: the provider and
    // slot, the target, the detected language, and a fingerprint of the
    // lines themselves. Without the language and lines, a threshold flip
    // or a refetched track reuses a conversion derived from other text
    // (a stale no-op would pin forever).
    let fingerprint = {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        app.lyrics_uri
            .as_deref()
            .unwrap_or_default()
            .hash(&mut hasher);
        lines.len().hash(&mut hasher);
        for line in lines {
            line.text.hash(&mut hasher);
            line.at_ms.hash(&mut hasher);
            line.original_text.hash(&mut hasher);
        }
        hasher.finish()
    };
    let key = format!(
        "{}:{}:{}:{}:{fingerprint:016x}",
        result.source_id.as_deref().unwrap_or("?"),
        slot.name(),
        target_setting,
        language
    );
    if let Some(cached) = app.lyrics_conversions.get(&key) {
        return Some(cached.clone());
    }
    // A missing Japanese dictionary is a failure, not a no-op: leave the
    // cache alone so the next paint retries (the reference never caches
    // undefined). Deterministic no-ops (same-language Chinese, unknown
    // pairs) pin as an empty set.
    if language == "ja" && !app.lyrics_converter.ja_available() {
        return None;
    }
    let converted = app.lyrics_converter.convert_lines(lines, &language, target);
    match converted.clone() {
        Some(converted) => {
            app.lyrics_conversions.insert(key, converted.clone());
            Some(converted)
        }
        None if crate::lyrics_convert::Converter::is_noop(&language, target) => {
            app.lyrics_conversions.insert(key, Vec::new());
            None
        }
        None => None,
    }
}

// ---- row layout -------------------------------------------------------------

/// Splits `text` into pieces that each fit `wrap` (in the units `measure`
/// returns), cutting at character boundaries. A single character wider
/// than the column stays on its own piece rather than looping forever.
fn chunk_text(text: &str, wrap: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let total = text.len();
    // Only positions between whole grapheme clusters are cut points: a
    // combining mark, variation selector, skin tone, tag, joiner or the
    // second half of a flag pair must stay with the character it rides
    // on, or the break turns the cluster into garbage.
    let mut ends: Vec<usize> = Vec::new();
    for index in 1..chars.len() {
        if is_safe_cut(&chars, index) {
            ends.push(chars[index].0);
        }
    }
    ends.push(total);
    let mut chunks = Vec::new();
    let mut begin = 0usize;
    while begin < total {
        if measure(&text[begin..]) <= wrap {
            chunks.push(text[begin..].to_string());
            break;
        }
        let candidates: Vec<usize> = ends.iter().copied().filter(|end| *end > begin).collect();
        let Some(&first) = candidates.first() else {
            chunks.push(text[begin..].to_string());
            break;
        };
        if measure(&text[begin..first]) > wrap {
            // One cluster wider than the column: it stays alone.
            chunks.push(text[begin..first].to_string());
            begin = first;
            continue;
        }
        let (mut fits, mut over) = (0usize, candidates.len() - 1);
        while over - fits > 1 {
            let middle = (fits + over) / 2;
            if measure(&text[begin..candidates[middle]]) <= wrap {
                fits = middle;
            } else {
                over = middle;
            }
        }
        chunks.push(text[begin..candidates[fits]].to_string());
        begin = candidates[fits];
    }
    chunks
}

/// Whether the text may be cut before `chars[index]`: not before a mark
/// that rides the preceding letter, not after a zero-width joiner, and
/// not inside a regional-indicator (flag) pair.
fn is_safe_cut(chars: &[(usize, char)], index: usize) -> bool {
    let previous = chars[index - 1].1;
    let next = chars[index].1;
    if previous == '\u{200d}' {
        return false;
    }
    if next == '\u{200d}' || next == '\u{200c}' {
        return false;
    }
    if cluster_extends(next) {
        return false;
    }
    let regional = |c: char| ('\u{1f1e6}'..='\u{1f1ff}').contains(&c);
    !(regional(previous) && regional(next))
}

/// Characters that must never start a line: combining marks, variation
/// selectors, emoji modifiers and tag characters.
fn cluster_extends(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036f
        | 0x1ab0..=0x1aff
        | 0x1dc0..=0x1dff
        | 0x20d0..=0x20ff
        | 0xfe20..=0xfe2f
        | 0xfe00..=0xfe0f
        | 0x1f3fb..=0x1f3ff
        | 0xe0100..=0xe01ef
        | 0xe0020..=0xe007f)
}

/// Words laid out as rows: per-word galleys with pitch widths (glyph
/// width plus the scaled space after the word, except at row ends),
/// the width of each wrapped sub-row, and the total height. All in
/// scaled (growth-applied) coordinates.
#[derive(Clone)]
struct WordRows {
    words: Vec<(std::sync::Arc<egui::Galley>, f32, usize)>,
    row_widths: Vec<f32>,
    /// Text rows only; the reading strips are in `ruby_heights`.
    height: f32,
    /// Ruby readings above each text row: (row, x within the row, the
    /// segment's width, galley), all in scaled coordinates.
    ruby: Vec<(usize, f32, f32, std::sync::Arc<egui::Galley>)>,
    /// Each row's reading strip height (reading height plus the 2px gap
    /// above the text), zero for a row with no readings.
    ruby_heights: Vec<f32>,
    /// Height before growth scaling (slot heights come from this, so
    /// scaling can never move neighbouring rows).
    ungrown_height: f32,
}

impl WordRows {
    /// Text plus every reading strip.
    fn total_height(&self) -> f32 {
        self.height + self.ruby_heights.iter().sum::<f32>()
    }
}

/// The scaled space advance between words: the font's own space width
/// times the (clamped) character-spacing multiplier — the space glyph
/// scales with every other English glyph. At 1.0 this is exactly the
/// natural advance the single-galley layout produced. Callers charge
/// it only beside an English word (see `galley_has_english`); between
/// two non-English words the natural advance stands.
fn char_space_advance(space_width: f32, multiplier: f32) -> f32 {
    space_width * crate::settings::clamp_lyrics_char_spacing(multiplier)
}

/// Whether `chr` is drawn by the English (interface) face, and so takes
/// the character spacing and height multipliers. epaint's laid-out
/// `Glyph` carries only the character, never the face that drew it
/// (no font name or family rides along), and the family key names the
/// same slot whichever interface face is selected (JetBrains Mono or
/// Inter). So the script decides: printable ASCII (letters, digits,
/// punctuation, space), the Latin-1 supplement, Latin Extended-A and -B,
/// Latin Extended Additional, and combining marks (which ride on a
/// Latin base). Every other script (CJK, kana, hangul, Arabic, Hebrew,
/// emoji, icons) stays natural. Limits: a Greek or Cyrillic glyph the
/// interface face draws stays natural, and a rare Latin-range glyph only
/// a fallback face draws scales.
fn is_english_glyph(chr: char) -> bool {
    matches!(
        chr,
        '\u{20}'..='\u{7e}'
            | '\u{a0}'..='\u{ff}'
            | '\u{100}'..='\u{17f}'
            | '\u{180}'..='\u{24f}'
            | '\u{300}'..='\u{36f}'
            | '\u{1e00}'..='\u{1eff}'
    )
}

/// The natural advance total of the English glyphs in `galley`: the
/// part of its width the spacing multiplier stretches.
fn english_advance_sum(galley: &egui::Galley) -> f32 {
    galley
        .rows
        .iter()
        .flat_map(|placed| placed.row.glyphs.iter())
        .filter(|glyph| is_english_glyph(glyph.chr))
        .map(|glyph| glyph.advance_width)
        .sum()
}

/// Whether any glyph in `galley` is drawn by the English face.
fn galley_has_english(galley: &egui::Galley) -> bool {
    galley
        .rows
        .iter()
        .flat_map(|placed| placed.row.glyphs.iter())
        .any(|glyph| is_english_glyph(glyph.chr))
}

/// Scales every English glyph's advance (its position and width) by
/// the character-spacing multiplier, leaving glyph ink sizes alone:
/// tracking without resizing the letters. At 1.0 the galley is
/// returned untouched, so the default rendering is byte-identical to
/// the natural layout.
///
/// Letter-spacing is translation, never glyph scaling: a mesh vertex
/// is glyph position plus an offset inside the glyph, so multiplying
/// vertex x positions would stretch or squeeze the letter shapes
/// themselves. Instead each glyph's vertices are moved by the same
/// delta its position moves, leaving
/// every inside-glyph offset, the ink, exactly as shaped. Vertex
/// ranges come from `Glyph::first_vertex` (the mesh is built glyph by
/// glyph in `row.glyphs` order, extra combining glyphs right after
/// their owner, so each range runs to the next glyph's first vertex).
/// Chosen over baking `extra_letter_spacing` into the layout jobs:
/// this one function serves every layout path (word-by-word, karaoke,
/// ruby, RTL whole-line) with the multiplier semantics the wrap and
/// pitch maths already assume, and shaping is untouched either way.
///
/// `char_height` is the matching vertical multiplier, and unlike
/// spacing it does stretch the ink: glyph positions and mesh vertices
/// scale in Y around the row's topmost glyph position (the `scaled`
/// growth anchor, which for a uniform row is its baseline), and the
/// glyph height metrics and uv rect Y follow. Horizontal advances,
/// wrap and pitch maths are untouched, and so are the line boxes:
/// `row.size.y` and the galley rect height stay natural, so taller
/// ink overflows its line box instead of moving neighbour lines,
/// exactly as a paint-time growth scale already may. At 1.0 both
/// multipliers leave the galley byte-identical to the natural layout.
///
/// Both multipliers reach English glyphs only (see
/// `is_english_glyph`): a non-English glyph keeps its natural
/// advance, ink height and metrics, and moves only by the extra
/// advance its English neighbours to its left gained. Horizontal
/// shifts therefore accumulate in visual (left to right) order,
/// grouping glyphs that share an x position (a combining mark
/// rides its base letter's shift), rather than scaling positions
/// about the row origin as a uniform run would.
fn char_spaced(
    galley: std::sync::Arc<egui::Galley>,
    multiplier: f32,
    char_height: f32,
) -> std::sync::Arc<egui::Galley> {
    let multiplier = crate::settings::clamp_lyrics_char_spacing(multiplier);
    let vertical = crate::settings::clamp_lyrics_char_height(char_height);
    if multiplier == 1.0 && vertical == 1.0 {
        return galley;
    }
    let mut galley = (*galley).clone();
    let mut any_english = false;
    let mut widest_right: Option<f32> = None;
    for placed in &mut galley.rows {
        // The row's placement and the tessellated ink both move: epaint
        // paints from the mesh, so scaling only the layout would leave
        // the letters where they were drawn and spread only the gaps.
        // A row with no English glyph stays where it was laid out.
        let english: Vec<bool> = placed
            .row
            .glyphs
            .iter()
            .map(|glyph| is_english_glyph(glyph.chr))
            .collect();
        let row_has_english = english.iter().any(|&flag| flag);
        any_english |= row_has_english;
        if row_has_english {
            placed.pos.x *= multiplier;
        }
        let placed_origin = placed.pos.x;
        let row = std::sync::Arc::make_mut(&mut placed.row);
        // The vertical anchor, in row-local coordinates like both the
        // glyph positions and the mesh vertices: the topmost glyph
        // position in the row (the same anchor `scaled` grows from).
        let row_top = row
            .glyphs
            .iter()
            .map(|glyph| glyph.pos.y)
            .fold(f32::INFINITY, f32::min);
        let vertex_count = row.visuals.mesh.vertices.len();
        let starts: Vec<usize> = row
            .glyphs
            .iter()
            .map(|glyph| glyph.first_vertex as usize)
            .collect();
        // Horizontal shifts accumulate from the left in visual order:
        // a glyph moves by the extra advance of the English glyphs
        // left of it, so a non-English run keeps its natural advances
        // and a following English glyph starts after them. Glyphs at
        // the same x (a combining mark on its base) share one shift.
        let mut order: Vec<usize> = (0..row.glyphs.len()).collect();
        order.sort_by(|&left, &right| {
            row.glyphs[left]
                .pos
                .x
                .partial_cmp(&row.glyphs[right].pos.x)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut deltas = vec![0.0f32; row.glyphs.len()];
        let mut cumulative = 0.0f32;
        let mut total_extra = 0.0f32;
        let mut group_start = 0;
        while group_start < order.len() {
            let x = row.glyphs[order[group_start]].pos.x;
            let mut group_end = group_start + 1;
            while group_end < order.len() && row.glyphs[order[group_end]].pos.x == x {
                group_end += 1;
            }
            for &index in &order[group_start..group_end] {
                deltas[index] = cumulative;
            }
            for &index in &order[group_start..group_end] {
                if english[index] {
                    let extra = row.glyphs[index].advance_width * (multiplier - 1.0);
                    cumulative += extra;
                    total_extra += extra;
                }
            }
            group_start = group_end;
        }
        for (index, glyph) in row.glyphs.iter_mut().enumerate() {
            glyph.pos.x += deltas[index];
            if english[index] {
                glyph.advance_width *= multiplier;
                if vertical != 1.0 && row_top.is_finite() {
                    glyph.pos.y = row_top + (glyph.pos.y - row_top) * vertical;
                    glyph.line_height *= vertical;
                    glyph.font_ascent *= vertical;
                    glyph.font_face_ascent *= vertical;
                    glyph.font_face_height *= vertical;
                    glyph.uv_rect.offset.y *= vertical;
                    glyph.uv_rect.size.y *= vertical;
                }
            }
        }
        // Recompute the bounds from the shifted glyph vertices rather
        // than scaling the old ones: a shifted glyph's ink edge moves
        // by its own delta, not by the multiplier.
        let mut bounds: Option<egui::Rect> = None;
        for (index, delta) in deltas.iter().enumerate() {
            let start = starts[index].min(vertex_count);
            let end = starts
                .get(index + 1)
                .copied()
                .unwrap_or(vertex_count)
                .min(vertex_count)
                .max(start);
            for vertex in &mut row.visuals.mesh.vertices[start..end] {
                if *delta != 0.0 {
                    vertex.pos.x += delta;
                }
                if english[index] && vertical != 1.0 && row_top.is_finite() {
                    vertex.pos.y = row_top + (vertex.pos.y - row_top) * vertical;
                }
            }
            for vertex in &row.visuals.mesh.vertices[start..end] {
                match &mut bounds {
                    Some(current) => {
                        current.min.x = current.min.x.min(vertex.pos.x);
                        current.min.y = current.min.y.min(vertex.pos.y);
                        current.max.x = current.max.x.max(vertex.pos.x);
                        current.max.y = current.max.y.max(vertex.pos.y);
                    }
                    None => bounds = Some(egui::Rect::from_min_max(vertex.pos, vertex.pos)),
                }
            }
        }
        match bounds {
            Some(bounds) => row.visuals.mesh_bounds = bounds,
            None => {
                // No ink to measure (a whitespace-only row): the left
                // edge keeps its place and the right edge takes the
                // English extra, as the shifted vertices would have.
                row.visuals.mesh_bounds.max.x += total_extra;
                if row_has_english && vertical != 1.0 && row_top.is_finite() {
                    row.visuals.mesh_bounds.min.y =
                        row_top + (row.visuals.mesh_bounds.min.y - row_top) * vertical;
                    row.visuals.mesh_bounds.max.y =
                        row_top + (row.visuals.mesh_bounds.max.y - row_top) * vertical;
                }
            }
        }
        row.size.x += total_extra;
        let right = placed_origin + row.size.x;
        widest_right = Some(match widest_right {
            Some(widest) => widest.max(right),
            None => right,
        });
    }
    if any_english {
        galley.rect.min.x *= multiplier;
    }
    match widest_right {
        Some(right) => galley.rect.max.x = right.max(galley.rect.min.x),
        None => galley.rect.max.x *= multiplier,
    }
    std::sync::Arc::new(galley)
}

/// Lays out `text` word by word at `font` (unscaled size), wrapping at
/// `wrap` (unscaled), then scales every galley by `scale`. Inter-word
/// glyph advances scale by the character-spacing multiplier. Right-to-left
/// text keeps the whole-line shaping (per-word shaping would break
/// joining) but is split into one entry per wrapped row, so the row's
/// alignment applies to short rows too.
fn layout_word_rows(
    painter: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    wrap: f32,
    scale: f32,
    char_spacing: f32,
    char_height: f32,
) -> WordRows {
    #[cfg(test)]
    count_row_layout();
    if crate::bidi::has_rtl(text) {
        // A line that merely starts with Latin can still hold a Hebrew or
        // Arabic phrase: any RTL run means the whole line must be shaped
        // and reordered as one, or the phrase's words come out in logical
        // order instead of reading order.
        // The English share of the multiplier is charged into the wrap
        // width: non-English advances stay natural, so a layout wrapped
        // at the plain width would paint wider than the column by the
        // English extra alone. The share is measured on the whole line
        // (rows may vary a little around it).
        let spaced_wrap = {
            let multiplier = crate::settings::clamp_lyrics_char_spacing(char_spacing);
            let laid_once = painter.layout_no_wrap(text.to_string(), font.clone(), color);
            let natural: f32 = laid_once.rows.iter().map(|row| row.row.size.x).sum();
            let english = english_advance_sum(&laid_once);
            let effective = if natural > 0.0 {
                (natural + english * (multiplier - 1.0)) / natural
            } else {
                1.0
            };
            wrap.max(1.0) / effective
        };
        let laid = crate::bidi::layout(painter, text, font, color, spaced_wrap, usize::MAX, None);
        let ungrown_rows: Vec<f32> = laid.rows.iter().map(|row| row.row.size.y).collect();
        let galley = scaled(char_spaced(laid, char_spacing, char_height), scale);
        // One galley per wrapped row: each keeps the row's reordered
        // glyphs but starts at the origin, so the painter's alignment
        // positions every row on its own instead of hanging short rows
        // off the widest row's right edge.
        let mut words: Vec<(std::sync::Arc<egui::Galley>, f32, usize)> = Vec::new();
        let mut row_widths = Vec::new();
        let mut height = 0.0f32;
        let mut ungrown_height = 0.0f32;
        for (index, placed) in galley.rows.iter().enumerate() {
            let mut row = placed.clone();
            row.pos = egui::Pos2::ZERO;
            let width = row.row.size.x;
            let row_height = row.row.size.y;
            let mut single = (*galley).clone();
            single.rect =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, row_height));
            single.rows = vec![row];
            words.push((std::sync::Arc::new(single), width, index));
            row_widths.push(width);
            height += row_height;
            ungrown_height += ungrown_rows.get(index).copied().unwrap_or(0.0);
        }
        return WordRows {
            words,
            row_widths,
            height,
            ruby: Vec::new(),
            ruby_heights: Vec::new(),
            ungrown_height,
        };
    }
    let space_unscaled = painter
        .layout_no_wrap(" ".to_string(), font.clone(), color)
        .size()
        .x;
    let advance = char_space_advance(space_unscaled * scale, char_spacing);
    let natural_space = space_unscaled * scale;
    let wrap_scaled = wrap.max(1.0) * scale;
    // First pass: scaled word widths and row breaks. A token wider than
    // the column (a Japanese sentence with no spaces, a long URL) is cut
    // at character boundaries into glued pieces: each piece is its own
    // row-sized unit, with no inter-word space charged between the
    // pieces of one token. Without this the token stays on one row and
    // paints past the lyric column.
    let mut laid: Vec<(std::sync::Arc<egui::Galley>, f32, f32, bool)> = Vec::new();
    for token in text.split_whitespace() {
        let laid_out = |piece: &str| {
            let unscaled = char_spaced(
                crate::bidi::layout_line(painter, piece.to_string(), font.clone(), color),
                char_spacing,
                char_height,
            );
            let ungrown_height = unscaled.size().y;
            let galley = scaled(unscaled, scale);
            (galley.clone(), galley.size().x, ungrown_height)
        };
        let measure = |piece: &str| laid_out(piece).1;
        let whole = laid_out(token);
        if whole.1 <= wrap_scaled {
            laid.push((whole.0, whole.1, whole.2, false));
            continue;
        }
        for (piece, chunk) in chunk_text(token, wrap_scaled, measure).iter().enumerate() {
            let (galley, width, ungrown_height) = laid_out(chunk);
            laid.push((galley, width, ungrown_height, piece > 0));
        }
    }
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut current_width = 0.0f32;
    for (index, (_, w, _, glue)) in laid.iter().enumerate() {
        // A word gap takes the spacing multiplier only beside an
        // English word: the space wears the English face, but a gap
        // between two non-English words is part of their natural
        // layout and stays at 1.0.
        let gap = if current.is_empty() || *glue {
            0.0
        } else if galley_has_english(&laid[index].0)
            || current
                .last()
                .is_some_and(|&previous| galley_has_english(&laid[previous].0))
        {
            advance
        } else {
            natural_space
        };
        if !current.is_empty() && current_width + gap + w > wrap_scaled {
            rows.push(std::mem::take(&mut current));
            current_width = 0.0;
            current_width += w;
            current.push(index);
            continue;
        }
        current_width += gap + w;
        current.push(index);
    }
    if !current.is_empty() || rows.is_empty() {
        rows.push(current);
    }
    // Second pass: pitch widths (advance after every word but the
    // row's last, none before a glued continuation), row widths, heights.
    let mut words: Vec<(std::sync::Arc<egui::Galley>, f32, usize)> = Vec::new();
    let mut row_widths: Vec<f32> = Vec::new();
    let mut height = 0.0f32;
    let mut ungrown_height = 0.0f32;
    for (row_index, row) in rows.iter().enumerate() {
        let mut row_width = 0.0f32;
        let mut row_height = 0.0f32;
        let mut row_ungrown = 0.0f32;
        for (position, index) in row.iter().enumerate() {
            let (galley, w, ungrown, _) = &laid[*index];
            row_height = row_height.max(galley.size().y);
            row_ungrown = row_ungrown.max(*ungrown);
            let pitch = if position + 1 < row.len() {
                let next_glue = laid[row[position + 1]].3;
                let gap = if galley_has_english(galley)
                    || galley_has_english(&laid[row[position + 1]].0)
                {
                    advance
                } else {
                    natural_space
                };
                w + if next_glue { 0.0 } else { gap }
            } else {
                *w
            };
            row_width += pitch;
            words.push((galley.clone(), pitch, row_index));
        }
        row_widths.push(row_width);
        height += row_height;
        ungrown_height += row_ungrown;
    }
    WordRows {
        words,
        row_widths,
        height,
        ruby: Vec::new(),
        ruby_heights: Vec::new(),
        ungrown_height,
    }
}

/// Lays out ruby segments into wrapped rows, one galley per row, with
/// each segment's reading in a strip above the row that holds the
/// segment. Readings therefore follow wrapped rows instead of drifting
/// by the width of the rows before them.
#[allow(clippy::too_many_arguments)]
fn layout_ruby_rows(
    painter: &egui::Painter,
    segments: &[crate::lyrics_view::RubySeg],
    font: &egui::FontId,
    reading_font: &egui::FontId,
    color: Color32,
    wrap: f32,
    scale: f32,
    char_spacing: f32,
    char_height: f32,
) -> WordRows {
    let spacing = crate::settings::clamp_lyrics_char_spacing(char_spacing);
    let wrap_scaled = wrap.max(1.0) * scale;
    let measure = |text: &str| {
        // The width the spaced galley will actually take: natural
        // width plus the spacing extra on its English glyphs alone.
        let laid = painter.layout_no_wrap(text.to_string(), font.clone(), color);
        let natural: f32 = laid.rows.iter().map(|row| row.row.size.x).sum();
        let english = english_advance_sum(&laid);
        (natural + english * (spacing - 1.0)) * scale
    };
    let mut rows: Vec<String> = Vec::new();
    let mut row_widths: Vec<f32> = Vec::new();
    let mut ruby: Vec<(usize, f32, f32, std::sync::Arc<egui::Galley>)> = Vec::new();
    let mut ruby_heights: Vec<f32> = Vec::new();
    let mut row_text = String::new();
    let mut row_width = 0.0f32;
    let mut row_reading = 0.0f32;
    for segment in segments {
        let reading_galley = segment.reading.as_ref().map(|reading| {
            // Readings take the same English-only spacing as the base
            // text they sit over, then the row's growth scale.
            scaled(
                char_spaced(
                    painter.layout_no_wrap(reading.clone(), reading_font.clone(), color),
                    char_spacing,
                    char_height,
                ),
                scale,
            )
        });
        let mut pieces = vec![segment.text.clone()];
        if measure(&segment.text) > wrap_scaled {
            pieces = chunk_text(&segment.text, wrap_scaled, measure);
        }
        for (piece_index, piece) in pieces.iter().enumerate() {
            let width = measure(piece);
            if !row_text.is_empty() && row_width + width > wrap_scaled {
                rows.push(std::mem::take(&mut row_text));
                row_widths.push(row_width);
                ruby_heights.push(row_reading);
                row_width = 0.0;
                row_reading = 0.0;
            }
            let row = rows.len();
            if piece_index == 0
                && let Some(reading) = &reading_galley
            {
                ruby.push((row, row_width, width, reading.clone()));
                row_reading = row_reading.max(reading.size().y + 2.0);
            }
            row_text.push_str(piece);
            row_width += width;
        }
    }
    rows.push(row_text);
    row_widths.push(row_width);
    ruby_heights.push(row_reading);
    let mut words: Vec<(std::sync::Arc<egui::Galley>, f32, usize)> = Vec::new();
    let mut height = 0.0f32;
    let mut ungrown_height = 0.0f32;
    for (row_index, text) in rows.iter().enumerate() {
        let unscaled = crate::bidi::layout_line(painter, text.clone(), font.clone(), color);
        let ungrown_text = unscaled.size().y;
        let galley = scaled(char_spaced(unscaled, char_spacing, char_height), scale);
        height += galley.size().y;
        ungrown_height += ungrown_text;
        if ruby_heights[row_index] > 0.0 {
            // The strip's pre-growth height mirrors the shaped reading.
            let reading_unscaled = ruby
                .iter()
                .find(|(row, ..)| *row == row_index)
                .map_or(0.0, |(.., reading)| reading.size().y / scale.max(0.001));
            ungrown_height += reading_unscaled + 2.0;
        }
        words.push((galley, row_widths[row_index], row_index));
    }
    WordRows {
        words,
        row_widths,
        height,
        ruby,
        ruby_heights,
        ungrown_height,
    }
}

/// Counts row layouts in tests, to prove the scrolling list reuses them.
/// Thread-local so parallel tests cannot see each other's counts.
#[cfg(test)]
thread_local! {
    pub(crate) static ROW_LAYOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn count_row_layout() {
    ROW_LAYOUTS.with(|count| count.set(count.get() + 1));
}

/// The laid-out rows of a scrolling list, reused until an input that
/// shapes them changes. One cache per surface (the track is part of the
/// key), so a track change replaces it instead of accumulating.
#[derive(Clone, Default)]
struct RowVisualCache {
    key: Option<VisualKey>,
    rows: std::collections::HashMap<(usize, [u8; 4], bool), RowVisual>,
}

#[derive(Clone, PartialEq, Eq)]
struct VisualKey {
    uri: String,
    width: u32,
    font: u32,
    char_spacing: u32,
    char_height: u32,
    subline_size: u32,
    karaoke: bool,
}

/// A row's layout from the cache, shaping it only on a miss.
fn cached_visual(
    ctx: &egui::Context,
    id: egui::Id,
    key: &VisualKey,
    row: usize,
    colour: Color32,
    hovered: bool,
    make: impl FnOnce() -> RowVisual,
) -> RowVisual {
    let mut cache = ctx
        .data_mut(|data| data.get_temp::<RowVisualCache>(id))
        .unwrap_or_default();
    if cache.key.as_ref() != Some(key) {
        cache = RowVisualCache {
            key: Some(key.clone()),
            rows: std::collections::HashMap::new(),
        };
    }
    let entry = cache
        .rows
        .entry((row, colour.to_array(), hovered))
        .or_insert_with(make);
    let visual = entry.clone();
    ctx.data_mut(|data| data.insert_temp(id, cache));
    visual
}

/// One laid-out row: galleys ready to paint, with heights accounted.
#[derive(Clone)]
struct RowVisual {
    /// The main text galley (text rows), already scaled for growth.
    main: Option<std::sync::Arc<egui::Galley>>,
    /// Ruby readings above each text row: (row, x within the row, the
    /// segment's width, galley), all in scaled coordinates.
    ruby: Vec<(usize, f32, f32, std::sync::Arc<egui::Galley>)>,
    /// Each row's reading strip height (reading plus the 2px gap), zero
    /// where the row has no readings.
    ruby_heights: Vec<f32>,
    /// The reading strips' total height (timers ride the text below it).
    ruby_height: f32,
    /// Main/karaoke words: (galley, pitch width incl. the scaled space
    /// after the word except at row ends, sub-row index).
    words: Vec<(std::sync::Arc<egui::Galley>, f32, usize)>,
    /// Karaoke only: the provider word each painted piece comes from
    /// (split pieces share their word's index), so wiping follows the
    /// right word even after empty words were dropped from the layout.
    word_indices: Vec<usize>,
    /// Main sub-row widths, for alignment.
    word_row_widths: Vec<f32>,
    /// Whether words run right to left.
    rtl: bool,
    /// Karaoke words paint through the per-word colour callback (their
    /// galleys bake a placeholder colour); plain text words paint with
    /// their baked lit colours.
    karaoke_words: bool,
    stacked: Option<WordRows>,
    below: Option<WordRows>,
    /// The main block's width (widest wrapped line), scaled.
    main_width: f32,
    /// Ruby strip + main block height.
    main_height: f32,
    /// Everything stacked: ruby + main + sub-rows below it.
    content_height: f32,
    /// The same height before growth scaling: slot heights come from
    /// this, so scaling a line can never move its neighbours.
    ungrown_height: f32,
}

impl RowVisual {
    fn empty() -> Self {
        RowVisual {
            main: None,
            ruby: Vec::new(),
            ruby_height: 0.0,
            ruby_heights: Vec::new(),
            words: Vec::new(),
            word_indices: Vec::new(),
            word_row_widths: Vec::new(),
            rtl: false,
            karaoke_words: false,
            stacked: None,
            below: None,
            main_width: 0.0,
            main_height: 0.0,
            content_height: 0.0,
            ungrown_height: 0.0,
        }
    }
}

/// Lays out one composed text row at `font_size`, grown by `grown` through
/// paint-time scaling of the fixed layout (see the note at `scaled`'s
/// callers). Colours are baked per piece.
fn layout_text_row(
    painter: &egui::Painter,
    line: &ComposedLine,
    width: f32,
    font_size: f32,
    grown: f32,
    main_color: Color32,
    stacked_color: Color32,
    below_color: Color32,
    char_spacing: f32,
    char_height: f32,
    subline_size: f32,
) -> RowVisual {
    // Fixed layout: drawn at the quiet size, wrapped at the full width,
    // scaled only at paint. Growing can then never rewrap the line.
    let (drawn, scale) = (1.0f32, grown);
    let subline = crate::settings::clamp_lyrics_subline_size(subline_size);
    let wrap = width.max(1.0);
    let font = theme::bold(font_size * drawn);
    let mut visual = RowVisual::empty();
    // Main text, with ruby readings measured segment by segment.
    // Plain text lays out word by word so character spacing can scale
    // scales only the space advances; ruby lays out per segment into
    // wrapped rows with each row's readings above it.
    let mut ungrown = 0.0f32;
    if let RichText::Plain(text) = &line.main {
        let rows = layout_word_rows(
            painter,
            text,
            font.clone(),
            main_color,
            wrap,
            scale,
            char_spacing,
            char_height,
        );
        ungrown += rows.ungrown_height;
        visual.main_width = rows.row_widths.iter().copied().fold(0.0f32, f32::max);
        visual.main_height = rows.height;
        visual.words = rows.words;
        visual.word_row_widths = rows.row_widths;
    }
    if let RichText::Ruby(segments) = &line.main {
        let reading_font = theme::regular(font_size * 0.45 * drawn);
        let rows = layout_ruby_rows(
            painter,
            segments,
            &font,
            &reading_font,
            main_color,
            wrap,
            scale,
            char_spacing,
            char_height,
        );
        ungrown += rows.ungrown_height;
        visual.main_width = rows.row_widths.iter().copied().fold(0.0f32, f32::max);
        visual.words = rows.words;
        visual.word_row_widths = rows.row_widths;
        visual.ruby_height = rows.ruby_heights.iter().sum();
        visual.ruby = rows.ruby;
        visual.ruby_heights = rows.ruby_heights;
        visual.main_height = rows.height;
    }
    let mut height = visual.ruby_height + visual.main_height;
    if let Some(stacked) = &line.stacked {
        let rows = match stacked {
            RichText::Ruby(segments) => {
                let reading_font = theme::regular(font_size * 0.75 * 0.45 * drawn * subline);
                layout_ruby_rows(
                    painter,
                    segments,
                    &theme::bold(font_size * 0.75 * drawn * subline),
                    &reading_font,
                    stacked_color,
                    wrap,
                    scale,
                    char_spacing,
                    char_height,
                )
            }
            RichText::Plain(text) => layout_word_rows(
                painter,
                text,
                theme::bold(font_size * 0.75 * drawn * subline),
                stacked_color,
                wrap,
                scale,
                char_spacing,
                char_height,
            ),
        };
        ungrown += 2.0 + rows.ungrown_height;
        height += 2.0 + rows.total_height();
        visual.stacked = Some(rows);
    }
    if let Some(below) = &line.below {
        let rows = match below {
            RichText::Ruby(segments) => {
                let reading_font = theme::regular(font_size * 0.45 * drawn * subline);
                layout_ruby_rows(
                    painter,
                    segments,
                    &theme::bold(font_size * drawn * subline),
                    &reading_font,
                    below_color,
                    wrap,
                    scale,
                    char_spacing,
                    char_height,
                )
            }
            RichText::Plain(text) => layout_word_rows(
                painter,
                text,
                theme::bold(font_size * drawn * subline),
                below_color,
                wrap,
                scale,
                char_spacing,
                char_height,
            ),
        };
        ungrown += 2.0 + rows.ungrown_height;
        height += 2.0 + rows.total_height();
        visual.below = Some(rows);
    }
    visual.content_height = height;
    visual.ungrown_height = ungrown;
    visual
}

/// Lays out one karaoke row: each word its own galley (coloured at paint
/// time), wrapped into sub-rows at `width`.
fn layout_karaoke_row(
    painter: &egui::Painter,
    line: &KaraokeLine,
    below_text: Option<&str>,
    width: f32,
    font_size: f32,
    grown: f32,
    below_color: Color32,
    char_spacing: f32,
    char_height: f32,
    subline_size: f32,
) -> RowVisual {
    #[cfg(test)]
    count_row_layout();
    let subline = crate::settings::clamp_lyrics_subline_size(subline_size);
    // Fixed layout as in layout_text_row: words laid out at the quiet
    // size and wrapped at the full width (compared in scaled coords),
    // so sub-row breaks never move while the line grows. Spaces are
    // the plaintext's own: a part carries a trailing space, or the
    // next part a leading one (the marker the reference puts on the
    // first syllable of a word), exactly where a space belongs
    // between words. Parts of one word carry neither, so they join
    // with no gap and keep their own timings. Trimmed spaces become
    // that many scaled advances before the part they precede.
    let (drawn, scale) = (1.0f32, grown);
    let font = theme::bold(font_size * drawn);
    let mut visual = RowVisual::empty();
    // Word order is made visual per row below (maximal RTL runs are
    // reversed), so the painter lays every row out left to right.
    visual.rtl = false;
    visual.karaoke_words = true;
    let wrap = width.max(1.0) * scale;
    let space_unscaled = painter
        .layout_no_wrap(" ".to_string(), font.clone(), Color32::WHITE)
        .size()
        .x;
    let advance = char_space_advance(space_unscaled * scale, char_spacing);
    let natural_space = space_unscaled * scale;
    // The fourth field is the count of plaintext spaces before the
    // piece: leading spaces of its part, plus trailing spaces of
    // every part since the previous piece, all-space parts included.
    let mut laid: Vec<(std::sync::Arc<egui::Galley>, f32, f32, usize, usize, bool)> =
        Vec::new();
    let mut spaces_before = 0usize;
    for (word_index, word) in line.words.iter().enumerate() {
        let raw = word.text.as_str();
        let leading = raw.bytes().take_while(|byte| *byte == b' ').count();
        let text = raw.trim_start_matches(' ').trim_end_matches(' ');
        if text.is_empty() {
            spaces_before += leading;
            continue;
        }
        spaces_before += leading;
        let trailing = raw.len() - raw.trim_end_matches(' ').len();
        let gap_before = spaces_before;
        spaces_before = trailing;
        let laid_out = |piece: &str| {
            let unscaled = char_spaced(
                crate::bidi::layout_line(painter, piece.to_string(), font.clone(), Color32::WHITE),
                char_spacing,
                char_height,
            );
            let ungrown_height = unscaled.size().y;
            let galley = scaled(unscaled, scale);
            (galley.clone(), galley.size().x, ungrown_height)
        };
        let measure = |piece: &str| laid_out(piece).1;
        let whole = laid_out(text);
        let rtl_word = crate::bidi::has_rtl(text);
        if whole.1 <= wrap {
            laid.push((whole.0, whole.1, whole.2, gap_before, word_index, rtl_word));
            continue;
        }
        // A word wider than the column is cut at character boundaries;
        // every piece keeps the word's index so the wipe still follows
        // the provider's timing.
        for (piece, chunk) in chunk_text(text, wrap, measure).iter().enumerate() {
            let (galley, width, ungrown_height) = laid_out(chunk);
            laid.push((
                galley,
                width,
                ungrown_height,
                if piece == 0 { gap_before } else { 0 },
                word_index,
                rtl_word,
            ));
        }
    }
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut current_width = 0.0f32;
    for (index, (_, w, _, spaces, _, _)) in laid.iter().enumerate() {
        // As in layout_word_rows: a gap scales only beside an
        // English piece.
        let gap = if current.is_empty() {
            0.0
        } else if galley_has_english(&laid[index].0)
            || current
                .last()
                .is_some_and(|&previous| galley_has_english(&laid[previous].0))
        {
            *spaces as f32 * advance
        } else {
            *spaces as f32 * natural_space
        };
        if !current.is_empty() && current_width + gap + w > wrap {
            rows.push(std::mem::take(&mut current));
            current_width = *w;
            current.push(index);
            continue;
        }
        current_width += gap + w;
        current.push(index);
    }
    if !current.is_empty() || rows.is_empty() {
        rows.push(current);
    }
    // Read order: reverse each maximal run of right-to-left words so a
    // Hebrew phrase inside a Latin line reads correctly. Word indices
    // ride along, so the karaoke wipe still follows provider timing.
    // Space counts rotate with the run, so each gap stays between the
    // same neighbours: the run's leading gap precedes its first
    // visual piece and the inner gaps follow in reverse order.
    for row in &mut rows {
        let mut start = 0;
        while start < row.len() {
            if laid[row[start]].5 {
                let mut end = start;
                while end + 1 < row.len() && laid[row[end + 1]].5 {
                    end += 1;
                }
                let gaps: Vec<usize> = row[start..=end]
                    .iter()
                    .map(|index| laid[*index].3)
                    .collect();
                row[start..=end].reverse();
                let rotated: Vec<usize> = std::iter::once(gaps[0])
                    .chain(gaps[1..].iter().rev().copied())
                    .collect();
                for (position, index) in row[start..=end].iter().enumerate() {
                    laid[*index].3 = rotated[position];
                }
                start = end + 1;
            } else {
                start += 1;
            }
        }
    }
    let mut heights: Vec<f32> = Vec::new();
    let mut ungrown = 0.0f32;
    for (row_index, row) in rows.iter().enumerate() {
        let mut row_width = 0.0f32;
        let mut row_height = 0.0f32;
        let mut row_ungrown = 0.0f32;
        for (position, index) in row.iter().enumerate() {
            let (galley, w, word_ungrown, _, word_index, _) = &laid[*index];
            row_height = row_height.max(galley.size().y);
            row_ungrown = row_ungrown.max(*word_ungrown);
            let pitch = if position + 1 < row.len() {
                let gap = if galley_has_english(galley)
                    || galley_has_english(&laid[row[position + 1]].0)
                {
                    advance
                } else {
                    natural_space
                };
                w + laid[row[position + 1]].3 as f32 * gap
            } else {
                *w
            };
            row_width += pitch;
            visual.words.push((galley.clone(), pitch, row_index));
            visual.word_indices.push(*word_index);
        }
        heights.push(row_height);
        ungrown += row_ungrown;
        visual.word_row_widths.push(row_width);
    }
    visual.main_width = visual
        .word_row_widths
        .iter()
        .copied()
        .fold(0.0f32, f32::max);
    visual.main_height = heights.iter().sum();
    let mut height = visual.main_height;
    if let Some(text) = below_text {
        let rows = layout_word_rows(
            painter,
            text,
            theme::bold(font_size * drawn * subline),
            below_color,
            width,
            scale,
            char_spacing,
            char_height,
        );
        ungrown += 2.0 + rows.ungrown_height;
        height += 2.0 + rows.height;
        visual.below = Some(rows);
    }
    visual.content_height = height;
    visual.ungrown_height = ungrown;
    visual
}

/// The x a block of `block_width` starts at inside `content` under
/// `alignment`.
fn aligned_x(content: Rect, block_width: f32, alignment: Align) -> f32 {
    match alignment {
        Align::Min => content.left(),
        Align::Center => content.center().x - block_width / 2.0,
        Align::Max => content.right() - block_width,
    }
}

/// Paints one laid-out row at `y` inside `content`. Karaoke word colours
/// come from `word_color(word_index)`.
#[allow(clippy::too_many_arguments)]
fn paint_row(
    painter: &egui::Painter,
    visual: &RowVisual,
    content: Rect,
    y: f32,
    alignment: Align,
    word_color: Option<&dyn Fn(usize) -> Color32>,
    fallback: Color32,
    placement: Placement,
) {
    let mut cursor_y = y;
    if visual.words.is_empty()
        && let Some(main) = &visual.main
    {
        paint_aligned_galley(
            painter, main, content, cursor_y, alignment, fallback, placement,
        );
        cursor_y += main.size().y;
    }
    if !visual.words.is_empty() {
        // Karaoke words carry a per-word colour callback; plain text
        // words paint with their baked colours.
        let override_color: Option<&dyn Fn(usize) -> Color32> = if visual.karaoke_words {
            word_color
        } else {
            None
        };
        cursor_y += paint_word_rows(
            painter,
            &visual.words,
            &visual.word_indices,
            &visual.word_row_widths,
            &visual.ruby,
            &visual.ruby_heights,
            content,
            cursor_y,
            alignment,
            visual.rtl,
            override_color,
            fallback,
            placement,
        );
    }
    if let Some(stacked) = &visual.stacked {
        cursor_y += 2.0;
        cursor_y += paint_word_rows(
            painter,
            &stacked.words,
            &[],
            &stacked.row_widths,
            &stacked.ruby,
            &stacked.ruby_heights,
            content,
            cursor_y,
            alignment,
            false,
            None,
            fallback,
            placement,
        );
    }
    if let Some(below) = &visual.below {
        cursor_y += 2.0;
        paint_word_rows(
            painter,
            &below.words,
            &[],
            &below.row_widths,
            &below.ruby,
            &below.ruby_heights,
            content,
            cursor_y,
            alignment,
            false,
            None,
            fallback,
            placement,
        );
    }
}

/// Paints laid-out word rows at `y`: each sub-row aligned on its own,
/// words at their pitch positions. Returns the total height painted.
#[allow(clippy::too_many_arguments)]
fn paint_word_rows(
    painter: &egui::Painter,
    words: &[(std::sync::Arc<egui::Galley>, f32, usize)],
    word_indices: &[usize],
    row_widths: &[f32],
    ruby: &[(usize, f32, f32, std::sync::Arc<egui::Galley>)],
    ruby_heights: &[f32],
    content: Rect,
    y: f32,
    alignment: Align,
    rtl: bool,
    override_color: Option<&dyn Fn(usize) -> Color32>,
    fallback: Color32,
    placement: Placement,
) -> f32 {
    // A grown line is laid out wrapped at width*scale (see
    // `layout_word_rows`), so a full row paints wider than the column:
    // right-aligned it runs past the column's left edge, centre-aligned
    // past both. Cap the painted block at the column width by one fit
    // factor over every word, pitch, row width and reading, so painted
    // rows always fit the column while layout breaks (and the slot
    // heights taken from the ungrown layout) never move. At or under
    // the column width the factor is 1 and painting is unchanged.
    //
    // Deliberate deviation from the reference compact page, recorded
    // under C7/G1: v4 compact slots pitch at a fixed line-height and
    // its grown (scale 1.1) line overflows the column into the margins
    // (CSS transform, fixed-pitch translateY slots), while v4 expanded
    // wraps in flow and grows its slots — the scrolling list here
    // matches expanded (scale 1.0, wraps at the column, slot grows).
    // The cap above exists because the uncapped grown line clipped
    // into the sidebar here (see the long-lines paint test), and the
    // column margins are the user's own tuning; reproducing v4
    // compact overflow/fixed pitch needs a user decision, not a guess.
    // Layout breaks already match the quiet size either way: wrapping
    // at width*scale breaks a scaled line where the quiet one breaks.
    let widest = row_widths.iter().copied().fold(0.0f32, f32::max);
    let fit = if widest > content.width() && widest > 0.0 && content.width() > 0.0 {
        content.width() / widest
    } else {
        1.0
    };
    let fitted: Option<(
        Vec<(std::sync::Arc<egui::Galley>, f32, usize)>,
        Vec<f32>,
        Vec<(usize, f32, f32, std::sync::Arc<egui::Galley>)>,
    )> = (fit < 1.0).then(|| {
        (
            words
                .iter()
                .map(|(galley, pitch, sub)| (scaled(galley.clone(), fit), pitch * fit, *sub))
                .collect(),
            row_widths.iter().map(|width| width * fit).collect(),
            ruby.iter()
                .map(|(row, offset, seg_width, galley)| {
                    (
                        *row,
                        offset * fit,
                        seg_width * fit,
                        scaled(galley.clone(), fit),
                    )
                })
                .collect(),
        )
    });
    let (words, row_widths, ruby) = match &fitted {
        Some((fitted_words, fitted_widths, fitted_ruby)) => (
            fitted_words.as_slice(),
            fitted_widths.as_slice(),
            fitted_ruby.as_slice(),
        ),
        None => (words, row_widths, ruby),
    };
    // Sub-row heights are the tallest word in each.
    let mut subrow_heights: Vec<f32> = Vec::new();
    for (galley, _, sub) in words {
        if *sub >= subrow_heights.len() {
            subrow_heights.resize(*sub + 1, 0.0);
        }
        subrow_heights[*sub] = subrow_heights[*sub].max(galley.size().y);
    }
    let strip = |row: usize| ruby_heights.get(row).copied().unwrap_or(0.0);
    // One row's readings, centred over their segments on that row's
    // alignment edge: a wrapped row's readings stay with its own text.
    let paint_ruby = |row: usize, top: f32, start_x: f32| {
        for (ruby_row, offset, seg_width, galley) in ruby {
            if *ruby_row != row {
                continue;
            }
            let w = galley.size().x;
            let x = start_x + offset + (seg_width - w) / 2.0;
            paint_galley(
                painter,
                placement,
                pos2(x, top),
                galley.clone(),
                fallback,
                Some(fallback),
            );
        }
    };
    let mut y_off = y;
    let mut current_row = 0usize;
    let mut row_start_x = aligned_x(
        content,
        row_widths.first().copied().unwrap_or(0.0),
        alignment,
    );
    paint_ruby(0, y_off, row_start_x);
    y_off += strip(0);
    let mut row_cursor = 0.0f32;
    for (index, (galley, w, sub)) in words.iter().enumerate() {
        if *sub != current_row {
            y_off += subrow_heights.get(current_row).copied().unwrap_or(0.0);
            current_row = *sub;
            row_start_x = aligned_x(
                content,
                row_widths.get(*sub).copied().unwrap_or(0.0),
                alignment,
            );
            paint_ruby(current_row, y_off, row_start_x);
            y_off += strip(current_row);
            row_cursor = 0.0;
        }
        let x = if rtl {
            row_start_x + (row_widths.get(*sub).copied().unwrap_or(0.0) - row_cursor - w)
        } else {
            row_start_x + row_cursor
        };
        row_cursor += w;
        paint_galley(
            painter,
            placement,
            pos2(x, y_off),
            galley.clone(),
            fallback,
            override_color.map(|color| color(word_indices.get(index).copied().unwrap_or(index))),
        );
    }
    subrow_heights.iter().sum::<f32>() + ruby_heights.iter().sum::<f32>()
}

/// Paints a laid-out galley with every wrapped row aligned on its own:
/// under centre/right alignment a continuation row hugs the same edge
/// as the longest row instead of sitting under its left edge. A
/// single-row galley paints exactly as before.
fn paint_aligned_galley(
    painter: &egui::Painter,
    galley: &std::sync::Arc<egui::Galley>,
    content: Rect,
    y: f32,
    alignment: Align,
    fallback: Color32,
    placement: Placement,
) {
    // Same fit cap as `paint_word_rows`: a galley wider than the
    // column (a grown line) paints scaled down to fit instead of
    // running past the alignment edge.
    let widest = galley
        .rows
        .iter()
        .map(|placed| placed.row.size.x)
        .fold(0.0f32, f32::max);
    let fitted;
    let galley = if widest > content.width() && widest > 0.0 && content.width() > 0.0 {
        fitted = scaled(galley.clone(), content.width() / widest);
        &fitted
    } else {
        galley
    };
    if galley.rows.len() <= 1 {
        let x = aligned_x(content, galley.size().x, alignment);
        paint_galley(
            painter,
            placement,
            pos2(x, y),
            galley.clone(),
            fallback,
            None,
        );
        return;
    }
    for placed in &galley.rows {
        let mut single = (**galley).clone();
        single.rows = vec![placed.clone()];
        let x = aligned_x(content, placed.row.size.x, alignment) - placed.pos.x;
        paint_galley(
            painter,
            placement,
            pos2(x, y),
            std::sync::Arc::new(single),
            fallback,
            None,
        );
    }
}

/// The pause dots' fixed layout width: three font-size boxes with a
/// quarter-font gap each, as the reference's indicator lays out (the
/// lit/unlit scaling is paint-only and never moves a centre).
fn pause_dots_width(font_size: f32) -> f32 {
    font_size * 3.5
}

/// A pause dot's centre within its block, independent of lit state.
fn pause_dot_centre_x(block_x: f32, index: usize, font_size: f32) -> f32 {
    block_x + font_size / 2.0 + index as f32 * (font_size + font_size / 4.0)
}

/// How far one pause dot has lit at `progress`: it lights from its
/// threshold over the next third of the pause — the reference's CSS
/// transition duration (`pauseDuration / 3`, final_v4 Pages.js
/// `getPauseIndicator` + style.css `--indicator-delay`), so in
/// progress units the ramp spans 1/3 after the threshold. A stateless
/// ramp of position, so seeking back moves the dots back along it.
fn pause_dot_lit_fraction(progress: f32, threshold: f32) -> f32 {
    ((progress - threshold) / (1.0 / 3.0)).clamp(0.0, 1.0)
}

/// The x the pause dots' block starts at inside `content`, on the same
/// alignment edge and over the same rect the lyric text uses.
fn pause_dots_x(content: Rect, alignment: Align, font_size: f32) -> f32 {
    aligned_x(content, pause_dots_width(font_size), alignment)
}

/// Draws the pause dots centred on `centre_y` inside `content`, anchored
/// to the row's `alignment` edge like the text, each lit by progress
/// (easing over a third of the pause, as the reference's transition does).
fn paint_pause_dots(
    painter: &egui::Painter,
    content: Rect,
    alignment: Align,
    centre_y: f32,
    font_size: f32,
    progress: f32,
    color: Color32,
) {
    let x = pause_dots_x(content, alignment, font_size);
    let diameter = font_size;
    for (index, threshold) in [0.05f32, 0.33, 0.66].into_iter().enumerate() {
        let lit = pause_dot_lit_fraction(progress, threshold);
        let scale = 0.5 + (0.7 - 0.5) * lit;
        let r = diameter * scale / 2.0;
        let cx = pause_dot_centre_x(x, index, font_size);
        let cy = centre_y;
        let alpha = 0.5 + (1.0 - 0.5) * lit;
        painter.circle_filled(
            pos2(cx, cy),
            r,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), (255.0 * alpha) as u8),
        );
    }
}

/// The pause progress for the row at `index`: how far from its start to
/// the next real line's start the position has come.
fn pause_progress(rows: &[TimedRow], index: usize, position: u32) -> f32 {
    let Some(next_start) = find_next_line_start(rows, index) else {
        return 0.0;
    };
    let start = rows[index].start_ms();
    let span = next_start.saturating_sub(start) as f32;
    if span <= 0.0 {
        return 0.0;
    }
    ((position.saturating_sub(start)) as f32 / span).clamp(0.0, 1.0)
}

// ---- timed rendering: centred stack and scrolling list ----------------------

/// Renders the timed tabs (synced or karaoke) in whichever behaviour the
/// centred-stack setting picks. The untimed tab never comes here.
#[allow(clippy::too_many_arguments)]
fn timed_rows(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    viewport: Rect,
    salt: &'static str,
    uri: &str,
    rows: Vec<TimedRow>,
    position: u32,
    font_size: f32,
    colours: &RowColours,
    karaoke: bool,
    playing: bool,
) {
    if rows.is_empty() {
        return;
    }
    let active = active_line_index(&rows, position).unwrap_or(0);
    let active = active.min(rows.len() - 1);
    // Report the active line (handoff timing + follow dedupe).
    if app.lyrics_line_shown != Some(Some(active)) {
        app.actions.push(Action::LyricsLineShown(Some(active)));
    }
    let settings = &app.settings;
    let alignment = match settings.lyrics_alignment {
        LyricsAlignment::Left => Align::Min,
        LyricsAlignment::Centre => Align::Center,
        LyricsAlignment::Right => Align::Max,
    };
    let content = Rect::from_min_max(
        pos2(
            viewport.left() + content_left_margin(viewport.width()),
            viewport.top(),
        ),
        pos2(
            viewport.right() - content_right_margin(viewport.width()),
            viewport.bottom(),
        ),
    );
    let lead_ms = next_up_lead_ms(f64::from(settings.lyrics_nextup_time));
    let is_next_up =
        |index: usize| next_up_armed(&rows, active, position, lead_ms, karaoke) == Some(index);
    let tempo_period = app.lyrics_tempo_period(uri);
    if settings.lyrics_centred_stack {
        centred_stack(
            app,
            ui,
            palette,
            content,
            salt,
            uri,
            &rows,
            active,
            position,
            font_size,
            colours,
            alignment,
            karaoke,
            &is_next_up,
            tempo_period,
        );
    } else {
        scrolling_list(
            app,
            ui,
            palette,
            content,
            salt,
            uri,
            &rows,
            active,
            position,
            font_size,
            colours,
            alignment,
            karaoke,
            &is_next_up,
            playing,
        );
    }
}

/// The centred stack: only the window around the active line is laid out,
/// rows positioned by accounted tops with the active centred, padding
/// rows invisible, and the 25% next-up glide while armed.
#[allow(clippy::too_many_arguments)]
/// The centred stack's own swap animation state (see
/// `crate::lyrics_view::swap_offset`): from the displayed offset at
/// retarget time to the new target, over the transition duration.
/// One animated value for the lyrics transitions, from `from` to `to`
/// over `seconds` (a linear remap, the same curve egui's own value
/// animation uses). The tempo setting can change while an animation
/// runs (the track-tempo override), and egui would then re-measure the
/// elapsed time against the new duration and jump the value; this
/// restarts from the displayed value instead, so a tempo change alters
/// the rate from that point on and never moves the picture.
#[derive(Clone, Copy)]
struct TimedAnimation {
    from: f32,
    to: f32,
    started_s: f64,
    seconds: f32,
}

fn animated_value(ctx: &egui::Context, id: egui::Id, target: f32, seconds: f32) -> f32 {
    let now_s = ctx.input(|input| input.time);
    let seconds = seconds.max(0.0);
    let mut anim = ctx
        .data_mut(|data| data.get_temp::<TimedAnimation>(id))
        .unwrap_or(TimedAnimation {
            from: target,
            to: target,
            started_s: now_s,
            seconds,
        });
    let value = timed_animation_value(&anim, now_s);
    let moved = (anim.to - target).abs() > 1e-4;
    let retimed =
        (anim.seconds - seconds).abs() > 1e-4 && now_s - anim.started_s < f64::from(anim.seconds);
    if moved || retimed {
        anim = TimedAnimation {
            from: value,
            to: target,
            started_s: now_s,
            seconds,
        };
    }
    ctx.data_mut(|data| data.insert_temp(id, anim));
    if (value - target).abs() > 1e-4 {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
    value
}

fn timed_animation_value(anim: &TimedAnimation, now_s: f64) -> f32 {
    if anim.seconds <= 0.0 {
        return anim.to;
    }
    let elapsed = now_s - anim.started_s;
    #[allow(clippy::cast_possible_truncation)]
    let t = (elapsed / f64::from(anim.seconds)).clamp(0.0, 1.0) as f32;
    anim.from + (anim.to - anim.from) * t
}

#[derive(Clone)]
struct SwapAnim {
    from: f32,
    to: f32,
    started_s: f64,
    duration_ms: f64,
}

/// The previous frame's laid-out stack, kept so a re-anchored window
/// (the active line advancing) can be turned into a glide: the jump of
/// the new active line's window-relative top is folded into the swap
/// animation's starting offset, which keeps every row where it was
/// painted before the swap.
#[derive(Clone)]
struct StackFrame {
    uri: String,
    active: usize,
    tops: Vec<(usize, f32)>,
}

/// The egui temp ids the centred stack created for one track, so a track
/// change can drop the previous track's animation state instead of
/// leaving four entries per line in the temp map for the whole session.
#[derive(Clone)]
struct TrackIds {
    uri: String,
    animations: Vec<egui::Id>,
    swap: egui::Id,
    frame: egui::Id,
}

fn centred_stack(
    app: &mut App,
    ui: &mut egui::Ui,
    _palette: &theme::Palette,
    content: Rect,
    salt: &'static str,
    uri: &str,
    rows: &[TimedRow],
    active: usize,
    position: u32,
    font_size: f32,
    colours: &RowColours,
    alignment: Align,
    karaoke: bool,
    is_next_up: &dyn Fn(usize) -> bool,
    tempo_period: f64,
) {
    let ctx = ui.ctx().clone();
    // Drop the previous track's animation state: growth, colour, next-up,
    // visibility, swap and stack-frame ids would otherwise stay in the
    // temp map for the rest of the session, four entries per line per
    // track.
    let ids_key = ui.make_persistent_id(("lyric-track-ids", salt, karaoke));
    if let Some(previous) = ctx.data_mut(|data| data.get_temp::<TrackIds>(ids_key))
        && previous.uri != uri
    {
        ctx.data_mut(|data| {
            for id in &previous.animations {
                data.remove::<TimedAnimation>(*id);
            }
            data.remove::<SwapAnim>(previous.swap);
            data.remove::<StackFrame>(previous.frame);
        });
    }
    let recorded: std::cell::RefCell<Vec<egui::Id>> = std::cell::RefCell::new(Vec::new());
    let before = crate::settings::clamp_lyrics_lines(app.settings.lyrics_lines_before);
    let after = crate::settings::clamp_lyrics_lines(app.settings.lyrics_lines_after);
    let (start, end) = window_slice(rows, active, before, after);
    let indices = adjusted_animation_indices(rows, active);
    let anim_index = |index: usize| indices.get(index).copied().unwrap_or(0);
    let is_padding = |index: usize| {
        let distance = anim_index(index);
        (distance < 0 && -distance > i32::try_from(before).unwrap_or(0))
            || distance > i32::try_from(after).unwrap_or(0)
    };
    // A row's growth right now, and whether its animation is still running:
    // only a moving line is painted off the pixel grid (see `Placement`).
    let grown_for = |index: usize| -> (f32, bool) {
        let target = if index == active {
            ACTIVE_GROWTH
        } else if is_next_up(index) {
            NEXT_UP_GROWTH
        } else {
            1.0
        };
        let duration = crate::motion::seconds(
            &ctx,
            row_transition_seconds(anim_index(index), tempo_period) as f32,
        );
        let id = ui.make_persistent_id(("lyric-growth", salt, uri, karaoke, index));
        recorded.borrow_mut().push(id);
        let scale = animated_value(&ctx, id, target, duration);
        (scale, (scale - target).abs() > 1e-4)
    };
    // Colour rides the same tempo-scaled transition as the growth, as
    // the reference's single CSS transition does.
    let lit_for = |index: usize, focused_look: bool| -> f32 {
        let duration = crate::motion::seconds(
            &ctx,
            row_transition_seconds(anim_index(index), tempo_period) as f32,
        );
        let id = ui.make_persistent_id(("lyric-lit", salt, uri, karaoke, index));
        recorded.borrow_mut().push(id);
        animated_value(&ctx, id, if focused_look { 1.0 } else { 0.0 }, duration)
    };
    // Compact adopts the scrolling list's pitch: slot height plus the
    // item spacing egui puts between allocated rows in flow layout
    // (the scrolling list's natural pitch), so both behaviours share
    // that spacing, direction included.
    let pitch_extra = line_pitch(
        0.0,
        ui.spacing().item_spacing.y,
        app.settings.lyrics_line_spacing,
    );
    let char_spacing = crate::settings::clamp_lyrics_char_spacing(app.settings.lyrics_char_spacing);
    let char_height = crate::settings::clamp_lyrics_char_height(app.settings.lyrics_char_height);
    let subline_size = crate::settings::clamp_lyrics_subline_size(app.settings.lyrics_subline_size);
    // First pass: heights (padding rows take one nominal line; hidden
    // pauses take none; real rows account their sub-lines).
    struct Prepared {
        visual: RowVisual,
        slot_height: f32,
        focused: bool,
        pause: bool,
        main_color: Color32,
        in_range: bool,
    }
    let painter = ui.painter().clone();
    let pause_row_height = nominal_line_content_height(&painter, font_size);
    let mut prepared: Vec<Prepared> = Vec::new();
    for index in start..end {
        let row = &rows[index];
        let focused = index == active;
        let playing_row =
            row.start_ms() <= position && row.end_ms().is_some_and(|end| position <= end);
        let active_look = focused || playing_row;
        if is_padding(index) {
            // The bonus line: one real line beyond the visible range on
            // each side, laid out (and reserving its real height) so a
            // line entering or leaving the range has somewhere to be
            // while it fades, exactly as the reference keeps an extra
            // padding line in its DOM. It is painted invisible.
            // Its growth still animates (toward the quiet 1.0): a
            // line that was active at 1.1 until the swap frame must
            // shrink while it fades, not teleport to 1.0 in one
            // frame — the reference transitions its transform into
            // the padding look the same way.
            let grown = grown_for(index).0;
            let visual = match row {
                TimedRow::Text(line) => layout_text_row(
                    &painter,
                    line,
                    content.width(),
                    font_size,
                    grown,
                    colours.quiet,
                    colours.quiet,
                    colours.quiet,
                    char_spacing,
                    char_height,
                    subline_size,
                ),
                TimedRow::Kara(line, below) => layout_karaoke_row(
                    &painter,
                    line,
                    below.as_deref(),
                    content.width(),
                    font_size,
                    grown,
                    colours.quiet,
                    char_spacing,
                    char_height,
                    subline_size,
                ),
            };
            prepared.push(Prepared {
                slot_height: (if row.pause() {
                    line_slot_height(pause_row_height, font_size)
                } else {
                    line_slot_height(visual.ungrown_height, font_size)
                }) + pitch_extra,
                visual,
                focused,
                pause: row.pause(),
                main_color: colours.quiet,
                in_range: false,
            });
            continue;
        }
        if row.pause() && !focused {
            prepared.push(Prepared {
                visual: RowVisual::empty(),
                slot_height: 0.0,
                focused,
                pause: true,
                main_color: colours.quiet,
                in_range: true,
            });
            continue;
        }
        let grown = grown_for(index).0;
        let lit = lit_for(index, active_look);
        let nextup_id = ui.make_persistent_id(("lyric-nextup", salt, uri, karaoke, index));
        recorded.borrow_mut().push(nextup_id);
        let nextup_lit = animated_value(
            &ctx,
            nextup_id,
            if is_next_up(index) { 1.0 } else { 0.0 },
            crate::motion::seconds(
                &ctx,
                row_transition_seconds(anim_index(index), tempo_period) as f32,
            ),
        );
        let main_color = if is_next_up(index) {
            blend(colours.quiet, colours.next_up, nextup_lit)
        } else {
            blend(colours.quiet, colours.active, lit)
        };
        let visual = match row {
            TimedRow::Text(line) => layout_text_row(
                &painter,
                line,
                content.width(),
                font_size,
                grown,
                main_color,
                main_color.gamma_multiply(0.85),
                main_color_resolved(main_color, colours),
                char_spacing,
                char_height,
                subline_size,
            ),
            TimedRow::Kara(line, below) => layout_karaoke_row(
                &painter,
                line,
                below.as_deref(),
                content.width(),
                font_size,
                grown,
                colours.quiet.gamma_multiply(0.5),
                char_spacing,
                char_height,
                subline_size,
            ),
        };
        let content_height = if row.pause() {
            pause_row_height
        } else {
            visual.ungrown_height
        };
        prepared.push(Prepared {
            visual,
            slot_height: line_slot_height(content_height, font_size) + pitch_extra,
            focused,
            pause: row.pause(),
            main_color,
            in_range: true,
        });
    }
    let heights: Vec<f32> = prepared.iter().map(|row| row.slot_height).collect();
    let tops = crate::lyrics_view::accounted_row_tops(&heights);
    let active_pos = active - start;
    let gap = heights.get(active_pos).copied().unwrap_or(0.0);
    let armed = end > active + 1 && (active + 1..end).any(|index| is_next_up(index));
    let glide = next_up_glide(gap, armed, app.settings.lyrics_nextup_scroll);
    let target_offset = centred_stack_offset(
        content.height(),
        tops.get(active_pos).copied().unwrap_or(0.0),
        gap,
        glide,
    );
    // Our own swap animation: fixed-duration smoothstep from the
    // displayed offset to the target, restarted from the displayed
    // value whenever the target moves (swap, glide arm/disarm), so
    // the stack glides with no step at any phase. Repaints at frame
    // rate only while it runs.
    //
    // Rows are laid out window-relative, so when the active line
    // advances the whole window re-anchors and every row's top jumps
    // by one pitch: the reference instead keeps each line's own
    // transform and transitions it to its new place. Compensating
    // that jump into the animation's starting offset is the same
    // thing: the rows keep their painted place on the swap frame and
    // then glide by the pitch, so the change animates instead of
    // snapping (and the stack is never re-centred by its total height).
    let offset_duration_ms = row_transition_seconds(anim_index(active), tempo_period) * 1000.0;
    let now_s = ctx.input(|input| input.time);
    let swap_id = ui.make_persistent_id(("lyrics-swap", salt, uri, karaoke));
    let frame_id = ui.make_persistent_id(("lyrics-stack-frame", salt, uri, karaoke));
    let previous_frame = ctx
        .data_mut(|data| data.get_temp::<StackFrame>(frame_id))
        .filter(|frame| frame.uri == uri);
    let mut anim = ctx
        .data_mut(|data| data.get_temp::<SwapAnim>(swap_id))
        .unwrap_or(SwapAnim {
            from: target_offset,
            to: target_offset,
            started_s: now_s,
            duration_ms: offset_duration_ms,
        });
    let displayed = crate::lyrics_view::swap_offset(
        anim.from,
        anim.to,
        (now_s - anim.started_s) * 1000.0,
        anim.duration_ms,
    );
    // The layout jump of the new active line across the re-anchored
    // window, used to keep the picture continuous at the swap frame.
    let reanchor = previous_frame
        .as_ref()
        .filter(|frame| frame.active != active)
        .and_then(|frame| {
            let old_top = frame.tops.iter().find(|(index, _)| *index == active)?;
            let new_top = tops.get(active_pos)?;
            Some(old_top.1 - new_top)
        })
        .unwrap_or(0.0);
    // A tempo change (the track-tempo override) may retime the glide
    // while it runs; restarting from the displayed value changes only
    // the rate from that point, never the picture.
    let retimed = (anim.duration_ms - offset_duration_ms).abs() > 0.01
        && (now_s - anim.started_s) * 1000.0 < anim.duration_ms;
    if (anim.to - target_offset).abs() > 0.01 || reanchor.abs() > 0.01 || retimed {
        anim = SwapAnim {
            from: displayed + reanchor,
            to: target_offset,
            started_s: now_s,
            duration_ms: offset_duration_ms,
        };
    }
    ctx.data_mut(|data| data.insert_temp(swap_id, anim.clone()));
    let offset = crate::lyrics_view::swap_offset(
        anim.from,
        anim.to,
        (now_s - anim.started_s) * 1000.0,
        anim.duration_ms,
    );
    if (now_s - anim.started_s) * 1000.0 < anim.duration_ms {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
    let window_tops: Vec<(usize, f32)> = (start..end)
        .zip(tops.iter().copied())
        .map(|(index, top)| (index, top))
        .collect();
    ctx.data_mut(|data| {
        data.insert_temp(
            frame_id,
            StackFrame {
                uri: uri.to_string(),
                active,
                tops: window_tops,
            },
        );
    });
    // Timers.
    let timer_on = app.settings.lyrics_nextline_timer;
    let next_index = next_line_index(rows, active);
    let next_row_is_pause =
        !rows[active].pause() && rows.get(active + 1).is_some_and(|row| row.pause());
    let pause_before = if timer_on && next_row_is_pause {
        Some(pause_before_timer_text(
            rows[active + 1].start_ms(),
            position,
        ))
    } else {
        None
    };
    let next_timer = if timer_on {
        next_index.map(|index| timer_text(rows[index].start_ms(), position))
    } else {
        None
    };
    let lead_ms = next_up_lead_ms(f64::from(app.settings.lyrics_nextup_time));
    let timer_fallback_armed = lead_ms == 0
        && next_index.is_some_and(|index| rows[index].start_ms().saturating_sub(position) <= 500);
    let mut fading = false;
    for (prepared_index, item) in prepared.iter().enumerate() {
        let index = start + prepared_index;
        if item.slot_height <= 0.0 {
            continue;
        }
        // Every row fades with its range membership (the reference's
        // opacity on its padding line): a line leaving the range keeps
        // a painted presence while it glides out, and the line entering
        // fades in, instead of appearing or vanishing at the swap.
        let visible_id = ui.make_persistent_id(("lyric-visible", salt, uri, karaoke, index));
        recorded.borrow_mut().push(visible_id);
        let visible = animated_value(
            &ctx,
            visible_id,
            if item.in_range { 1.0 } else { 0.0 },
            crate::motion::seconds(
                &ctx,
                row_transition_seconds(anim_index(index), tempo_period) as f32,
            ),
        );
        if visible <= 0.001 {
            continue;
        }
        if visible < 0.999 {
            fading = true;
        }
        let y = content.top() + offset + tops[prepared_index];
        let row_rect = Rect::from_min_max(
            pos2(content.left(), y),
            pos2(
                content.right(),
                y + item.visual.content_height.max(item.slot_height),
            ),
        );
        let row = &rows[index];
        let seekable = seek_target(row_start(row));
        // The bonus rows are only paint: no click, no seek.
        let response = item.in_range.then(|| {
            ui.interact(
                row_rect,
                ui.make_persistent_id(("lyric-row", salt, uri, karaoke, index)),
                Sense::click(),
            )
        });
        if let Some(response) = &response
            && let Some(at) = seekable
        {
            response
                .clone()
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.clicked() {
                app.actions.push(Action::Seek(at));
            }
        }
        let mut row_painter = painter.clone();
        row_painter.set_opacity(visible);
        if item.pause {
            let progress = pause_progress(rows, index, position);
            // Anchored to the line's own alignment geometry, over the
            // dots' true fixed width — not an approximate right offset.
            paint_pause_dots(
                &row_painter,
                content,
                alignment,
                y + pause_row_height / 2.0,
                font_size,
                progress,
                colours.active,
            );
        } else {
            let word_color = |word_index: usize| -> Color32 {
                match row {
                    TimedRow::Kara(line, _) => {
                        let mut accumulated = line.at_ms;
                        let mut colour = colours.quiet;
                        for (word_at, word) in line.words.iter().enumerate() {
                            let blend_factor = karaoke_word_blend(
                                position,
                                accumulated,
                                word.duration_ms,
                                item.focused,
                                line.end_at_ms,
                                line.at_ms,
                            );
                            if word_at == word_index {
                                colour = blend(colours.quiet, colours.active, blend_factor);
                            }
                            accumulated = accumulated.saturating_add(word.duration_ms);
                        }
                        colour
                    }
                    TimedRow::Text(_) => colours.active,
                }
            };
            let fallback = item.main_color;
            paint_row(
                &row_painter,
                &item.visual,
                content,
                y,
                alignment,
                Some(&word_color),
                fallback,
                // Always continuous here, never snapped at rest:
                // toggling between the snapped grid and the ideal
                // position stepped every row by its own sub-pixel
                // remainder at the swap frame (and again when a
                // growth ended), in different directions per row —
                // the visible settle-twitch on every line change.
                // The reference's transformed text never snaps
                // either; a fractional remainder at rest resamples
                // the glyphs by under half a pixel, which reads far
                // better than a whole-stack twitch per swap.
                Placement::Continuous,
            );
        }
        // The timers ride the row's right edge.
        if timer_on && !row.pause() && item.in_range {
            let main_y = y + item.visual.ruby_height + item.visual.main_height / 2.0;
            if index == active {
                let text = if let Some(lead) = &pause_before {
                    let x = content.right() + pause_timer_gap(font_size);
                    paint_timer(&row_painter, lead, x, main_y, font_size, colours.quiet);
                    None
                } else {
                    handoff_text(app, uri, active)
                };
                if let Some(alpha) = text {
                    if alpha > 0.0 {
                        let label = "0.0s";
                        let x = content.right() + timer_gap(font_size);
                        paint_timer_alpha(
                            &row_painter,
                            label,
                            x,
                            main_y,
                            font_size,
                            colours.active,
                            alpha,
                        );
                    }
                }
            } else if Some(index) == next_index {
                if let Some(text) = &next_timer {
                    let x = content.right() + timer_gap(font_size);
                    let color = if is_next_up(index) {
                        colours.next_up
                    } else if timer_fallback_armed {
                        colours.next_up
                    } else {
                        colours.quiet
                    };
                    paint_timer(&row_painter, text, x, main_y, font_size, color);
                }
            }
        }
    }
    if fading {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
    // Record every animation id this frame used, so the next track can
    // drop them all (this must come after painting, which creates the
    // visibility ids).
    let animations: Vec<egui::Id> = recorded.borrow_mut().drain(..).collect();
    ctx.data_mut(|data| {
        data.insert_temp(
            ids_key,
            TrackIds {
                uri: uri.to_string(),
                animations,
                swap: swap_id,
                frame: frame_id,
            },
        );
    });
}

fn row_start(row: &TimedRow) -> Option<u32> {
    match row {
        TimedRow::Text(line) => line.at_ms,
        TimedRow::Kara(line, _) => Some(line.at_ms),
    }
}

/// The below-row colour under a main colour: half-strength toward quiet.
fn main_color_resolved(main: Color32, colours: &RowColours) -> Color32 {
    blend(main, colours.quiet, 0.5).gamma_multiply(0.85)
}

/// The next-line timer's RIGHT edge past the content's right edge:
/// the reference's fixed `right: -58px` (final_v4 style.css), whatever
/// the lyric font size or the timer text's length — the text extends
/// left from the anchored edge. Fixed at every width (the reference's
/// S9 decision: no media-query variants), and the scrolling list,
/// which has no timer by that same design, is untouched.
const TIMER_GAP: f32 = 58.0;

/// The parenthesised pause lead's wider slot: the reference's fixed
/// `right: -68px`, on the same terms.
const PAUSE_TIMER_GAP: f32 = 68.0;

fn timer_gap(_font_size: f32) -> f32 {
    TIMER_GAP
}

fn pause_timer_gap(_font_size: f32) -> f32 {
    PAUSE_TIMER_GAP
}

fn paint_timer(
    painter: &egui::Painter,
    text: &str,
    right_x: f32,
    centre_y: f32,
    font_size: f32,
    color: Color32,
) {
    paint_timer_alpha(painter, text, right_x, centre_y, font_size, color, 0.55);
}

fn paint_timer_alpha(
    painter: &egui::Painter,
    text: &str,
    right_x: f32,
    centre_y: f32,
    font_size: f32,
    color: Color32,
    alpha: f32,
) {
    let galley = painter.layout_no_wrap(
        text.to_string(),
        theme::regular(font_size * 0.72),
        Color32::WHITE,
    );
    // Through the same continuous placement as the rows it rides:
    // painted directly, the timer snapped to the pixel grid while
    // its line glided smoothly beside it. The right edge is anchored
    // (see `timer_gap`), so the text extends left from `right_x`.
    paint_galley(
        painter,
        Placement::Continuous,
        pos2(right_x - galley.size().x, centre_y - galley.size().y / 2.0),
        galley,
        Color32::WHITE,
        Some(color.gamma_multiply(alpha.clamp(0.0, 1.0))),
    );
}

/// The handoff fade: `Some(alpha)` while the new active line's 0.0s is
/// still fading in from its change, under reduced motion never.
fn handoff_text(app: &App, uri: &str, active: usize) -> Option<f32> {
    let (held_uri, held_index, since) = app.lyrics_handoff.as_ref()?;
    if held_uri != uri || *held_index != active {
        return None;
    }
    let elapsed = since.elapsed().as_millis() as f32;
    if elapsed >= 500.0 {
        return None;
    }
    Some(1.0 - elapsed / 500.0)
}

/// The scrolling list: every line in document flow, the active line
/// scrolled to centre when it changes (and is in view, as the reference
/// gates it), past lines keeping the active colour, next-up colour-only.
#[allow(clippy::too_many_arguments)]
fn scrolling_list(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    content: Rect,
    salt: &'static str,
    uri: &str,
    rows: &[TimedRow],
    active: usize,
    position: u32,
    font_size: f32,
    colours: &RowColours,
    alignment: Align,
    karaoke: bool,
    is_next_up: &dyn Fn(usize) -> bool,
    playing: bool,
) {
    let _ = palette;
    let char_spacing = crate::settings::clamp_lyrics_char_spacing(app.settings.lyrics_char_spacing);
    let char_height = crate::settings::clamp_lyrics_char_height(app.settings.lyrics_char_height);
    let subline_size = crate::settings::clamp_lyrics_subline_size(app.settings.lyrics_subline_size);
    let spacing_delta = line_spacing_delta(app.settings.lyrics_line_spacing);
    let animation = crate::motion::scroll(ui.ctx(), 0.45);
    let was_unpositioned = app.lyrics_line_shown.is_none();
    let cache_id = ui.make_persistent_id((
        "lyric-row-visuals",
        salt,
        if karaoke { "karaoke" } else { "text" },
    ));
    let visual_key = VisualKey {
        uri: uri.to_string(),
        width: content.width().to_bits(),
        font: font_size.to_bits(),
        char_spacing: char_spacing.to_bits(),
        char_height: char_height.to_bits(),
        subline_size: subline_size.to_bits(),
        karaoke,
    };
    let padding = (content.height() / 2.0 - 99.0 - font_size).max(24.0);
    let mut scroll_target: Option<Rect> = None;
    // The scroll area fills the content rect exactly, so painted x
    // positions and allocated rects share its coordinate space.
    let mut child = ui.new_child(UiBuilder::new().max_rect(content));
    let scroll = crate::autoscroll::show(
        &mut child,
        (salt, uri),
        egui::ScrollArea::vertical().auto_shrink([false, false]),
        egui::Vec2b::new(false, true),
        |ui| {
            ui.set_width(content.width());
            ui.add_space(padding);
            let painter = ui.painter().clone();
            let pause_row_height = nominal_line_content_height(&painter, font_size);
            for (index, row) in rows.iter().enumerate() {
                let focused = index == active;
                let playing_row =
                    row.start_ms() <= position && row.end_ms().is_some_and(|end| position <= end);
                let past = row.start_ms() < position && !row.pause();
                if row.pause() && !focused {
                    continue;
                }
                let main_color = if focused || playing_row || past {
                    colours.active
                } else if is_next_up(index) {
                    colours.next_up
                } else {
                    colours.quiet
                };
                let visual = match row {
                    TimedRow::Text(line) => cached_visual(
                        ui.ctx(),
                        cache_id,
                        &visual_key,
                        index,
                        main_color,
                        false,
                        || {
                            layout_text_row(
                                &painter,
                                line,
                                content.width(),
                                font_size,
                                1.0,
                                main_color,
                                main_color.gamma_multiply(0.85),
                                main_color_resolved(main_color, colours),
                                char_spacing,
                                char_height,
                                subline_size,
                            )
                        },
                    ),
                    TimedRow::Kara(line, below) => cached_visual(
                        ui.ctx(),
                        cache_id,
                        &visual_key,
                        index,
                        colours.quiet,
                        false,
                        || {
                            layout_karaoke_row(
                                &painter,
                                line,
                                below.as_deref(),
                                content.width(),
                                font_size,
                                1.0,
                                colours.quiet.gamma_multiply(0.5),
                                char_spacing,
                                char_height,
                                subline_size,
                            )
                        },
                    ),
                };
                let slot_height = (if row.pause() {
                    line_slot_height(pause_row_height, font_size)
                } else {
                    line_slot_height(visual.ungrown_height, font_size)
                }) + spacing_delta;
                let (rect, response) =
                    ui.allocate_exact_size(vec2(content.width(), slot_height), Sense::click());
                let hovered = response.hovered();
                if row.pause() {
                    let progress = pause_progress(rows, index, position);
                    paint_pause_dots(
                        &painter,
                        content,
                        alignment,
                        rect.top() + pause_row_height / 2.0,
                        font_size,
                        progress,
                        colours.active,
                    );
                } else {
                    let effective = if hovered { colours.active } else { main_color };
                    let visual = if hovered {
                        match row {
                            TimedRow::Text(line) => cached_visual(
                                ui.ctx(),
                                cache_id,
                                &visual_key,
                                index,
                                effective,
                                true,
                                || {
                                    layout_text_row(
                                        &painter,
                                        line,
                                        content.width(),
                                        font_size,
                                        1.0,
                                        effective,
                                        effective.gamma_multiply(0.85),
                                        main_color_resolved(effective, colours),
                                        char_spacing,
                                        char_height,
                                        subline_size,
                                    )
                                },
                            ),
                            TimedRow::Kara(_, _) => visual,
                        }
                    } else {
                        visual
                    };
                    let word_color = |word_index: usize| -> Color32 {
                        match row {
                            TimedRow::Kara(line, _) => {
                                let mut accumulated = line.at_ms;
                                let mut colour = colours.quiet;
                                for (word_at, word) in line.words.iter().enumerate() {
                                    let blend_factor = karaoke_word_blend(
                                        position,
                                        accumulated,
                                        word.duration_ms,
                                        focused,
                                        line.end_at_ms,
                                        line.at_ms,
                                    );
                                    if word_at == word_index {
                                        colour = blend(colours.quiet, colours.active, blend_factor);
                                    }
                                    accumulated = accumulated.saturating_add(word.duration_ms);
                                }
                                colour
                            }
                            TimedRow::Text(_) => effective,
                        }
                    };
                    paint_row(
                        &painter,
                        &visual,
                        content,
                        rect.top(),
                        alignment,
                        Some(&word_color),
                        effective,
                        // Rows here are always laid out at scale 1.0 (no
                        // growth in the scrolling list), so nothing moves
                        // sub-pixel within a row: crisp grid text.
                        Placement::Snapped,
                    );
                }
                if focused {
                    scroll_target = Some(rect);
                    let in_view = ui.clip_rect().contains(rect.center());
                    // Expanded intro-skip: a leading pause less than
                    // 300ms before the first line is never centred —
                    // the reference skips focusing its initial empty
                    // row then (final_v4 Pages.js), and the first line
                    // takes the centre instead. Stateless here (no
                    // initial-scroll flag beyond `was_unpositioned`):
                    // the row is not scrolled to while that holds.
                    let intro_skip = row.pause()
                        && rows[..index].iter().all(|prior| prior.pause())
                        && find_next_line_start(rows, index)
                            .is_some_and(|next| next.saturating_sub(position) < 300);
                    if !intro_skip && (was_unpositioned || in_view) {
                        let target = Rect::from_center_size(rect.center(), vec2(1.0, 1.0));
                        ui.scroll_to_rect_animation(target, Some(Align::Center), animation);
                    }
                }
                if response.clicked()
                    && let Some(at) = seek_target(row_start(row))
                {
                    app.actions.push(Action::Seek(at));
                }
                if seek_target(row_start(row)).is_some() {
                    response.on_hover_cursor(egui::CursorIcon::PointingHand);
                }
            }
            ui.add_space(padding);
        },
    );
    crate::autoscroll::lyrics(&child, scroll.id);
    let _ = scroll_target;
    let _ = playing;
    let _ = karaoke;
}

/// The untimed tab: plain scrolling flow, every line in the active
/// colour, hover underlines, no seek and no following.
/// A cheap identity for a set of untimed lines, so their cached layouts
/// are not reused for another track's text: hashes lengths and text (no
/// allocation).
fn lines_fingerprint(rows: &[ComposedLine]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    rows.len().hash(&mut hasher);
    let text =
        |value: &RichText, hasher: &mut std::collections::hash_map::DefaultHasher| match value {
            RichText::Plain(string) => {
                true.hash(hasher);
                string.hash(hasher);
            }
            RichText::Ruby(segments) => {
                false.hash(hasher);
                for segment in segments {
                    segment.text.hash(hasher);
                    segment.reading.hash(hasher);
                }
            }
        };
    for row in rows {
        text(&row.main, &mut hasher);
        if let Some(stacked) = &row.stacked {
            text(stacked, &mut hasher);
        }
        if let Some(below) = &row.below {
            text(below, &mut hasher);
        }
        row.at_ms.hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

fn unsynced_rows(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    viewport: Rect,
    rows: &[ComposedLine],
    font_size: f32,
    colours: &RowColours,
) {
    let content = Rect::from_min_max(
        pos2(
            viewport.left() + content_left_margin(viewport.width()),
            viewport.top(),
        ),
        pos2(
            viewport.right() - content_right_margin(viewport.width()),
            viewport.bottom(),
        ),
    );
    let alignment = match app.settings.lyrics_alignment {
        LyricsAlignment::Left => Align::Min,
        LyricsAlignment::Centre => Align::Center,
        LyricsAlignment::Right => Align::Max,
    };
    let padding = (content.height() / 2.0 - 99.0 - font_size).max(24.0);
    let cache_id = ui.make_persistent_id(("lyric-row-visuals", "unsynced"));
    let char_spacing = crate::settings::clamp_lyrics_char_spacing(app.settings.lyrics_char_spacing);
    let char_height = crate::settings::clamp_lyrics_char_height(app.settings.lyrics_char_height);
    let subline_size = crate::settings::clamp_lyrics_subline_size(app.settings.lyrics_subline_size);
    let visual_key = VisualKey {
        uri: lines_fingerprint(rows),
        width: content.width().to_bits(),
        font: font_size.to_bits(),
        char_spacing: char_spacing.to_bits(),
        char_height: char_height.to_bits(),
        subline_size: subline_size.to_bits(),
        karaoke: false,
    };
    let mut child = ui.new_child(UiBuilder::new().max_rect(content));
    let scroll = crate::autoscroll::show(
        &mut child,
        "unsynced-lyrics",
        egui::ScrollArea::vertical().auto_shrink([false, false]),
        egui::Vec2b::new(false, true),
        |ui| {
            ui.set_width(content.width());
            ui.add_space(padding.min(80.0));
            let painter = ui.painter().clone();
            for (index, line) in rows.iter().enumerate() {
                let visual = cached_visual(
                    ui.ctx(),
                    cache_id,
                    &visual_key,
                    index,
                    palette.text,
                    false,
                    || {
                        layout_text_row(
                            &painter,
                            line,
                            content.width(),
                            font_size,
                            1.0,
                            palette.text,
                            palette.text.gamma_multiply(0.85),
                            palette.text.gamma_multiply(0.5),
                            char_spacing,
                            char_height,
                            subline_size,
                        )
                    },
                );
                let gap = font_size * 0.35;
                let slot_height = line_slot_height(visual.content_height, font_size)
                    + line_spacing_delta(app.settings.lyrics_line_spacing);
                let (rect, response) =
                    ui.allocate_exact_size(vec2(content.width(), slot_height), Sense::hover());
                paint_row(
                    &painter,
                    &visual,
                    content,
                    rect.top(),
                    alignment,
                    None,
                    palette.text,
                    Placement::Snapped,
                );
                if response.hovered() {
                    let y = rect.top() + visual.ruby_height + visual.main_height + 2.0;
                    let x0 = aligned_x(content, visual.main_width, alignment);
                    painter.rect_filled(
                        Rect::from_min_max(
                            pos2(x0, y),
                            pos2(x0 + visual.main_width + gap, y + 1.5),
                        ),
                        0.0,
                        lyrics_highlight_color(app, colours.active),
                    );
                }
            }
            ui.add_space(60.0);
        },
    );
    crate::autoscroll::lyrics(&child, scroll.id);
}

// ---- fetch overlay ----------------------------------------------------------

/// Draws the fetch-overlay blocks over the body's top-left: header lines,
/// provider rows, and the finished footer, with
/// the reference's reveal curves running the spawns and removals.
///
/// Paint order against the popups (A1): this paints through the body Ui's
/// own painter (the background layer), while every config-cluster Menu
/// paints in a Foreground popover Area and `panel_popup_dropdown` paints
/// its popup in an explicit Foreground Area. Layer order wins over call
/// order, so the overlay always sits under an open popup even though
/// `body` draws the cluster before calling this.
fn overlay_blocks(app: &mut App, ui: &mut egui::Ui, palette: &theme::Palette, viewport: Rect) {
    let now_ms = app.lyrics_now_ms();
    overlay_blocks_at(app, ui, palette, viewport, now_ms);
}

fn overlay_blocks_at(
    app: &mut App,
    ui: &mut egui::Ui,
    palette: &theme::Palette,
    viewport: Rect,
    now_ms: u64,
) {
    if app.lyrics_overlay.blocks.is_empty() {
        return;
    }
    // Debug paint trace, state-change only: one line the first time a
    // block is painted in a new phase, so the painted header/footer
    // state (the `[cached]`/`Finished!` the user actually sees) can be
    // told apart from the internal phase in the log. The reference
    // logs its render nowhere (`OverlayManager.js` `render`); added
    // for the stuck-overlay path, gated on the same debug toggle as
    // the manager logs and never per frame (`logged_paint_phase`).
    if app.lyrics_overlay.debug {
        for block in &mut app.lyrics_overlay.blocks {
            if block.logged_paint_phase != Some(block.phase) {
                block.logged_paint_phase = Some(block.phase);
                log::debug!(
                    "[lyrics-plus:overlay] paint {}",
                    block.debug_snapshot(now_ms),
                );
            }
        }
    }
    let painter = ui.painter().clone();
    // The reference overlay's text metrics (OverlayManager.js wrapper),
    // one step smaller than the reference's 14px: monospace 12px at
    // line-height 1.5 (18px), independent of the lyric font size/settings.
    // egui sizes fonts in points, so the interface zoom still scales it.
    let font = egui::FontId::monospace(12.0);
    let line_height = 18.0;
    let mut y = viewport.top() + 12.0;
    let x = viewport.left() + 20.0;
    let display_mode = app.lyrics_mode();
    for block in &app.lyrics_overlay.blocks {
        // Gone is only the empty gap-collapse shell kept when another
        // block sits below: everything else has already left, so only its
        // 21px bottom margin animates to 0 over the uncapped 1500 ms
        // deletion curve (manager `_getDeletionReveal`), and the block
        // below moves up with it.
        if block.phase == crate::lyrics_view::OverlayPhase::Gone {
            let collapse = match block.gone_at_ms {
                Some(gone_at) => reveal_progress(
                    now_ms.saturating_sub(gone_at),
                    crate::lyrics_view::OVERLAY_GAP_COLLAPSE_MS,
                    true,
                ),
                None => 1.0,
            };
            y += 21.0 * (1.0 - collapse).max(0.0);
            if y > viewport.bottom() {
                break;
            }
            continue;
        }
        let anim_ms = block.animation_ms();
        let fetching = block.phase == crate::lyrics_view::OverlayPhase::Fetching;
        let deleting_header = block.phase == crate::lyrics_view::OverlayPhase::RemoveHeader;
        let header_col = header_color(block, palette);
        let mut block_height = 0.0f32;
        // Header/footer deletion ghosts: footer, query line and fetching
        // line collapse and slide up over the deletion curve. Live blocks
        // keep the 150 ms steps; cached blocks split the header group at
        // once, query at +0 and fetching at +250 ms, each capped at 300 ms.
        let deletion_progress = |line: u8| -> f32 {
            let Some(start) = block.header_removal_start_ms(line) else {
                return 0.0;
            };
            if now_ms < start {
                0.0
            } else {
                reveal_progress(now_ms - start, anim_ms, true)
            }
        };
        // The query line always renders (OverlayManager.js:136): a missing
        // title or artist substitutes "?", never an omitted line or a blank
        // side of the pipe.
        let query_text = {
            let title = if block.title.is_empty() {
                "?"
            } else {
                block.title.as_str()
            };
            let artist = if block.artist.is_empty() {
                "?"
            } else {
                block.artist.as_str()
            };
            format!("> Query: {title} | {artist}")
        };
        if !deleting_header {
            // Creation: the header group is one entry whose full two-line
            // height is reserved from the first frame (rows never overlap),
            // while its inner text slides down from one group height up
            // over the block's reveal (1500 ms live, 300 ms cached). No
            // opacity animation (OverlayManager.js _applyReveal: header
            // group height stays fixed, inner transform
            // translateY(-(1-progress)*100%)).
            let progress =
                reveal_progress(now_ms.saturating_sub(block.created_ms), anim_ms, false);
            let galley = overlay_header_galley(&painter, block, fetching, &font, header_col);
            let h = galley.size().y.max(line_height);
            let first_pitch = h + 2.0;
            let header_height = first_pitch + line_height + 2.0;
            let offset = (1.0 - progress) * header_height;
            let clip = Rect::from_min_max(
                pos2(x, y),
                pos2(viewport.right(), y + header_height),
            );
            let header_painter = painter.with_clip_rect(clip);
            header_painter.galley(pos2(x, y - offset), galley, header_col);
            header_painter.text(
                pos2(x, y + first_pitch - offset),
                egui::Align2::LEFT_TOP,
                query_text,
                font.clone(),
                header_col,
            );
            block_height += header_height;
        } else {
            let progress = deletion_progress(2);
            if progress < 1.0 {
                let faded = header_col.gamma_multiply(1.0 - progress);
                let galley = overlay_header_galley(&painter, block, fetching, &font, faded);
                let h = galley.size().y.max(line_height);
                painter.galley(
                    pos2(x, y + block_height - progress * line_height),
                    galley,
                    faded,
                );
                block_height += (h + 2.0) * (1.0 - progress);
            }
            let progress = deletion_progress(1);
            if progress < 1.0 {
                painter.text(
                    pos2(x, y + block_height - progress * line_height),
                    egui::Align2::LEFT_TOP,
                    query_text,
                    font.clone(),
                    header_col.gamma_multiply(1.0 - progress),
                );
                block_height += (line_height + 2.0) * (1.0 - progress);
            }
        }
        // Rows.
        for row in &block.rows {
            let spawn = reveal_progress(now_ms.saturating_sub(row.born_ms), anim_ms, false);
            if spawn <= 0.0 {
                continue;
            }
            let removal = match row.removing_since_ms {
                Some(since) => reveal_progress(now_ms.saturating_sub(since), anim_ms, true),
                None => 0.0,
            };
            if removal >= 1.0 {
                continue;
            }
            let shown_height = line_height * spawn * (1.0 - removal);
            if shown_height <= 0.0 {
                continue;
            }
            let row_y = y + block_height - removal * line_height;
            let alpha = spawn * (1.0 - removal);
            let display_name = overlay_provider_name(app, row);
            // Row name shades are the reference's fixed greys on dark
            // (found #ccc, miss #888, searching #aaa); light palettes
            // keep the theme tones.
            let color = match row.status {
                crate::lyrics_view::OverlayRowStatus::Found => {
                    if palette.dark {
                        Color32::from_rgb(0xcc, 0xcc, 0xcc)
                    } else {
                        palette.text
                    }
                }
                crate::lyrics_view::OverlayRowStatus::Miss => {
                    if palette.dark {
                        Color32::from_rgb(0x88, 0x88, 0x88)
                    } else {
                        palette.secondary
                    }
                }
                crate::lyrics_view::OverlayRowStatus::Searching => {
                    if palette.dark {
                        Color32::from_rgb(0xaa, 0xaa, 0xaa)
                    } else {
                        palette.secondary
                    }
                }
            };
            let faded = color.gamma_multiply(alpha);
            // The status mark is drawn as vector strokes in a fixed 12px
            // box (the reference's SVG size), never a font glyph: every
            // row's mark is the same size, hit green and miss red.
            paint_overlay_marker(
                &painter,
                pos2(x, row_y + (line_height - OVERLAY_MARKER_SIZE) / 2.0),
                row.status,
                alpha,
            );
            // Found rows with slots carry the suffix ` / [S, U]`; each slot
            // letter is its own green (#1db954) or, when the slot is extra
            // for the current tab, yellow (#ffcc00) span. Bracket and
            // separators stay in the row's colour.
            let pieces = overlay_row_pieces(row, &display_name, now_ms, app.locale);
            let mut job = egui::text::LayoutJob::default();
            for piece in pieces {
                let piece_color = match piece.slot {
                    Some(slot) => overlay_slot_color(slot, display_mode).gamma_multiply(alpha),
                    None => faded,
                };
                job.append(
                    &piece.text,
                    0.0,
                    egui::TextFormat {
                        font_id: font.clone(),
                        color: piece_color,
                        ..Default::default()
                    },
                );
            }
            let text_pos = pos2(x + OVERLAY_MARKER_SIZE + OVERLAY_MARKER_GAP, row_y);
            let galley = painter.layout_job(job);
            let rect = Rect::from_min_size(text_pos, galley.size());
            painter.galley(text_pos, galley, faded);
            if block.displayed_id.as_deref() == Some(row.id.as_str()) {
                // The picked row's underline covers its provider
                // display name only (the name actually painted, whose
                // width can differ from the raw id's).
                let name_w = painter
                    .layout_no_wrap(display_name.clone(), font.clone(), Color32::WHITE)
                    .size()
                    .x;
                let hc = header_color(block, palette);
                painter.rect_filled(
                    Rect::from_min_max(
                        pos2(rect.left(), rect.bottom() - 1.0),
                        pos2(rect.left() + name_w, rect.bottom()),
                    ),
                    0.0,
                    Color32::from_rgba_unmultiplied(hc.r(), hc.g(), hc.b(), (178.0 * alpha) as u8),
                );
            }
            block_height += shown_height;
        }
        // Footer last, below the rows (the reference's DOM order): a
        // settled block keeps its stack position between its neighbours
        // until its deletion completes.
        if block.phase != crate::lyrics_view::OverlayPhase::Fetching
            && block.kind != crate::lyrics_view::OverlaySessionKind::CacheHit
        {
            let footer = if block.cancelled {
                format!(
                    "> {} [{}/{}]",
                    gettext(app.locale, "Cancelled!"),
                    block.found_count,
                    block.cancelled_total
                )
            } else {
                format!(
                    "> {} [{}/{}]",
                    gettext(app.locale, "Finished!"),
                    block.found_count,
                    block.queue_size
                )
            };
            if deleting_header {
                let progress = deletion_progress(0);
                if progress < 1.0 {
                    painter.text(
                        pos2(x, y + block_height - progress * line_height),
                        egui::Align2::LEFT_TOP,
                        footer,
                        font.clone(),
                        header_col.gamma_multiply(1.0 - progress),
                    );
                    block_height += (line_height + 2.0) * (1.0 - progress);
                }
            } else {
                // Footer creation is a separate non-header entry: its
                // height grows 0 -> 1.5em while the text slides down from
                // one row up over the reveal curve, no opacity animation.
                let born = block.footer_born_ms.unwrap_or(block.created_ms);
                let progress = reveal_progress(now_ms.saturating_sub(born), anim_ms, false);
                if progress > 0.0 {
                    let footer_height = line_height + 2.0;
                    let slot_y = y + block_height;
                    let offset = (1.0 - progress) * line_height;
                    let clip = Rect::from_min_max(
                        pos2(x, slot_y),
                        pos2(viewport.right(), slot_y + footer_height * progress),
                    );
                    painter.with_clip_rect(clip).text(
                        pos2(x, slot_y - offset),
                        egui::Align2::LEFT_TOP,
                        footer,
                        font.clone(),
                        header_col,
                    );
                    block_height += footer_height * progress;
                }
            }
        }
        y += block_height + 21.0;
        if y > viewport.bottom() {
            break;
        }
    }
}

fn header_color(block: &crate::lyrics_view::OverlayBlock, palette: &theme::Palette) -> Color32 {
    if block.cancelled {
        // The reference's crimson for cancelled blocks (#e55).
        Color32::from_rgb(0xee, 0x55, 0x55)
    } else if palette.dark {
        // DONE_COLOR in the reference.
        Color32::from_rgb(0xdd, 0xdd, 0xdd)
    } else {
        palette.text
    }
}

/// The header's first line as a galley: the current reason plain, every
/// earlier reason struck through, as the reference strikes its history.
fn overlay_header_galley(
    painter: &egui::Painter,
    block: &crate::lyrics_view::OverlayBlock,
    fetching: bool,
    font: &egui::FontId,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    let mut append = |text: &str, struck: bool| {
        let mut format = egui::TextFormat {
            font_id: font.clone(),
            color,
            ..Default::default()
        };
        if struck {
            format.strikethrough = egui::Stroke::new(1.0, color);
        }
        job.append(text, 0.0, format);
    };
    let prefix = if block.cancelled {
        "> Fetching providers... cancelled! (".to_string()
    } else {
        match block.kind {
            crate::lyrics_view::OverlaySessionKind::CacheHit => {
                "> Fetching providers... done! [cached] (".to_string()
            }
            _ if fetching => format!(
                "> Fetching providers... [{}/{}] (",
                block.rows.len(),
                block.queue_size
            ),
            _ => "> Fetching providers... done! (".to_string(),
        }
    };
    append(&prefix, false);
    let history = &block.reason_history;
    for (index, reason) in history.iter().enumerate() {
        if index > 0 {
            append(" ", false);
        }
        append(reason.as_str(), index + 1 < history.len());
    }
    append(")", false);
    painter.layout_job(job)
}

/// The status mark every overlay row carries: a 12x12 box (the
/// reference's SVG width/height, final_v4 OverlayManager.js ICONS) with
/// stroked paths in fixed colours. One box and one stroke weight per
/// status, so hit and miss marks always match in size; the found path is
/// the green check, the miss path the red cross.
const OVERLAY_MARKER_SIZE: f32 = 12.0;
const OVERLAY_MARKER_GAP: f32 = 4.0;

fn overlay_marker(
    status: crate::lyrics_view::OverlayRowStatus,
) -> (Color32, f32, &'static [((f32, f32), (f32, f32))]) {
    use crate::lyrics_view::OverlayRowStatus;
    match status {
        OverlayRowStatus::Found => (
            Color32::from_rgb(0x4c, 0xaf, 0x50),
            2.0,
            &[((2.0, 6.0), (5.0, 9.0)), ((5.0, 9.0), (10.0, 3.0))],
        ),
        OverlayRowStatus::Miss => (
            Color32::from_rgb(0xf4, 0x43, 0x36),
            2.0,
            &[((3.0, 3.0), (9.0, 9.0)), ((9.0, 3.0), (3.0, 9.0))],
        ),
        OverlayRowStatus::Searching => (
            Color32::from_rgb(0xff, 0x98, 0x00),
            1.5,
            &[
                ((3.0, 2.0), (9.0, 2.0)),
                ((9.0, 2.0), (6.0, 6.0)),
                ((6.0, 6.0), (9.0, 10.0)),
                ((9.0, 10.0), (3.0, 10.0)),
                ((3.0, 10.0), (6.0, 6.0)),
                ((6.0, 6.0), (3.0, 2.0)),
            ],
        ),
    }
}

/// Draws one row's status mark with its top-left at `origin`.
fn paint_overlay_marker(
    painter: &egui::Painter,
    origin: egui::Pos2,
    status: crate::lyrics_view::OverlayRowStatus,
    alpha: f32,
) {
    let (color, width, segments) = overlay_marker(status);
    let stroke = egui::Stroke::new(width, color.gamma_multiply(alpha));
    for &((x1, y1), (x2, y2)) in segments {
        painter.line_segment(
            [
                pos2(origin.x + x1, origin.y + y1),
                pos2(origin.x + x2, origin.y + y2),
            ],
            stroke,
        );
    }
}

/// One piece of an overlay row's text. `slot` marks a slot letter
/// (S/U/K) so the painter can give it its own colour; everything else
/// paints in the row's normal colour.
struct OverlayRowPiece {
    text: String,
    slot: Option<LyricsMode>,
}

fn overlay_slot_letter(slot: LyricsMode) -> &'static str {
    match slot {
        LyricsMode::Karaoke => "K",
        LyricsMode::Synced => "S",
        LyricsMode::Unsynced => "U",
    }
}

/// Whether `slot` is "extra" for the current display tab
/// (final_v4 index.js:1726): Synced -> U; Karaoke -> S and U; Unsynced
/// -> none. Those letters paint yellow instead of green.
fn overlay_slot_is_extra(slot: LyricsMode, display_mode: Option<LyricsMode>) -> bool {
    match display_mode {
        Some(LyricsMode::Synced) => slot == LyricsMode::Unsynced,
        Some(LyricsMode::Karaoke) => {
            matches!(slot, LyricsMode::Synced | LyricsMode::Unsynced)
        }
        _ => false,
    }
}

/// Slot letter colour: SLOT_YELLOW #ffcc00 for an extra slot, SLOT_GREEN
/// #1db954 normally (OverlayManager.js SLOT_GREEN / SLOT_YELLOW).
fn overlay_slot_color(slot: LyricsMode, display_mode: Option<LyricsMode>) -> Color32 {
    if overlay_slot_is_extra(slot, display_mode) {
        Color32::from_rgb(0xff, 0xcc, 0x00)
    } else {
        Color32::from_rgb(0x1d, 0xb9, 0x54)
    }
}

/// The pieces of one overlay row's text: the display name, the searching
/// suffix, or on a found row with slots the ` / [S, U]` suffix (slot
/// order as held). The status mark is drawn separately by the caller (see
/// `paint_overlay_marker`), so the text starts at the provider name.
fn overlay_row_pieces(
    row: &crate::lyrics_view::OverlayRow,
    display_name: &str,
    now_ms: u64,
    locale: crate::i18n::Locale,
) -> Vec<OverlayRowPiece> {
    use crate::lyrics_view::OverlayRowStatus;
    // The display name the caller resolved (roster/results/row), so a
    // row prints e.g. "Musixmatch", never the raw "musixmatch" id when
    // a name is known.
    let mut text = if display_name.is_empty() {
        row.id.clone()
    } else {
        display_name.to_string()
    };
    let mut pieces = Vec::new();
    match row.status {
        OverlayRowStatus::Found => {
            pieces.push(OverlayRowPiece {
                text: std::mem::take(&mut text),
                slot: None,
            });
            if !row.slots.is_empty() {
                pieces.push(OverlayRowPiece {
                    text: " / [".to_string(),
                    slot: None,
                });
                for (index, slot) in row.slots.iter().enumerate() {
                    if index > 0 {
                        pieces.push(OverlayRowPiece {
                            text: ", ".to_string(),
                            slot: None,
                        });
                    }
                    pieces.push(OverlayRowPiece {
                        text: overlay_slot_letter(*slot).to_string(),
                        slot: Some(*slot),
                    });
                }
                pieces.push(OverlayRowPiece {
                    text: "]".to_string(),
                    slot: None,
                });
            }
        }
        OverlayRowStatus::Searching => {
            // The reference shows only its two verbs here (grab maps to
            // "Grabbing", everything else "Searching"), with the stage
            // counter before the verb when there is more than one stage.
            let verb = if row.stage_name == "grab" {
                gettext(locale, "Grabbing").into_owned()
            } else {
                gettext(locale, "Searching").into_owned()
            };
            let dots = ".".repeat(((now_ms / 500) % 3 + 1) as usize);
            if row.stage_total > 1 {
                text.push_str(&format!(
                    " / [{}/{}] {verb}{dots}",
                    row.stage_n, row.stage_total
                ));
            } else {
                text.push_str(&format!(" / {verb}{dots}"));
            }
            pieces.push(OverlayRowPiece { text, slot: None });
        }
        // Misses show no reason on the row in the reference either;
        // reasons live in the header line only.
        OverlayRowStatus::Miss => {
            pieces.push(OverlayRowPiece { text, slot: None });
        }
    }
    pieces
}

/// One overlay row's plain text (all pieces joined): used by tests and
/// diagnostics.
#[cfg(test)]
fn overlay_row_parts(
    row: &crate::lyrics_view::OverlayRow,
    display_name: &str,
    now_ms: u64,
    locale: crate::i18n::Locale,
) -> String {
    overlay_row_pieces(row, display_name, now_ms, locale)
        .into_iter()
        .map(|piece| piece.text)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        ACTIVE_GROWTH, OVERLAY_MARKER_SIZE, centred_block, content_left_margin, content_margin,
        content_right_margin, karaoke_word_blend, line_pitch, line_slot_height, line_spacing_delta,
        overlay_marker, overlay_row_parts, overlay_slot_color, preferred_backdrop_art, seek_target,
        shaded_image, transport_tags,
    };
    use crate::lyrics::LyricsMode;
    use crate::lyrics_view::{OverlayRow, OverlayRowStatus, accounted_row_tops};

    /// The centred loading/no-lyrics blocks sit in the middle of the view
    /// at any viewport size, not at its top-left.
    #[test]
    fn centred_blocks_centre_in_the_viewport() {
        for viewport in [
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0)),
            egui::Rect::from_min_size(egui::pos2(260.0, 90.0), egui::vec2(980.0, 710.0)),
            egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(320.0, 200.0)),
        ] {
            let block = centred_block(viewport, 98.0);
            assert_eq!(
                block.center(),
                viewport.center(),
                "off-centre in {viewport:?}"
            );
            assert!(block.top() > viewport.top() && block.bottom() < viewport.bottom());
        }
    }

    /// The sad-face and no-lyrics blocks paint centred in the lyrics
    /// area (below the tabs, above the player bar) at any offset, not
    /// top-anchored: measured painted bounds centre on the viewport.
    #[test]
    fn painted_empty_states_centre_in_the_viewport() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let palette = crate::theme::Palette::dark();
        for viewport in [
            egui::Rect::from_min_size(egui::pos2(0.0, 90.0), egui::vec2(900.0, 600.0)),
            egui::Rect::from_min_size(egui::pos2(260.0, 120.0), egui::vec2(700.0, 500.0)),
        ] {
            for paint_face in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280.0, 800.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        if paint_face {
                            super::unavailable_face(ui, &palette, viewport);
                        } else {
                            super::centred_no_lyrics(
                                ui,
                                &palette,
                                crate::i18n::Locale::English,
                                viewport,
                            );
                        }
                    },
                );
                output.textures_delta.clear();
                let mut bounds: Option<egui::Rect> = None;
                fn grow(bounds: &mut Option<egui::Rect>, rect: egui::Rect) {
                    *bounds = Some(match bounds {
                        Some(existing) => existing.union(rect),
                        None => rect,
                    });
                }
                fn collect(shape: &egui::epaint::Shape, bounds: &mut Option<egui::Rect>) {
                    match shape {
                        egui::Shape::Text(text) => {
                            // Line-box bounds (what alignment centres),
                            // not glyph ink (which sits inside them).
                            grow(bounds, text.galley.rect.translate(text.pos.to_vec2()));
                        }
                        egui::Shape::Rect(rect_shape) => grow(bounds, rect_shape.rect),
                        egui::Shape::Vec(inner) => {
                            for shape in inner {
                                collect(shape, bounds);
                            }
                        }
                        _ => {}
                    }
                }
                for clipped in &output.shapes {
                    collect(&clipped.shape, &mut bounds);
                }
                let bounds = bounds.expect("empty state painted something");
                let centre = bounds.center();
                let drift = (centre - viewport.center()).length();
                assert!(
                    drift < 3.0,
                    "{kind} painted centre {centre} vs viewport centre {} in {viewport:?}",
                    viewport.center(),
                    kind = if paint_face {
                        "sad face"
                    } else {
                        "no-lyrics block"
                    }
                );
            }
        }
    }

    /// The fetch-failure block centres by its measured height: the
    /// message paints just above the viewport centre (the retry pill
    /// below it takes the rest of the block), never anchored toward
    /// the top of a tall column.
    #[test]
    fn painted_error_state_centres_by_its_measured_height() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let palette = crate::theme::Palette::dark();
        for viewport in [
            egui::Rect::from_min_size(egui::pos2(0.0, 90.0), egui::vec2(900.0, 600.0)),
            egui::Rect::from_min_size(egui::pos2(260.0, 120.0), egui::vec2(700.0, 500.0)),
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    super::centred_error(
                        ui,
                        &palette,
                        crate::i18n::Locale::English,
                        viewport,
                        "Couldn't fetch the lyrics: Connection interrupted",
                    );
                },
            );
            output.textures_delta.clear();
            fn collect(shape: &egui::epaint::Shape, texts: &mut Vec<egui::Rect>) {
                match shape {
                    egui::Shape::Text(text) => {
                        if text.galley.text().starts_with("Couldn't") {
                            texts.push(text.galley.rect.translate(text.pos.to_vec2()));
                        }
                    }
                    egui::Shape::Vec(inner) => {
                        for shape in inner {
                            collect(shape, texts);
                        }
                    }
                    _ => {}
                }
            }
            let mut messages = Vec::new();
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut messages);
            }
            let message = messages.first().expect("error message painted").to_owned();
            let centre = viewport.center();
            assert!(
                (message.center().x - centre.x).abs() < 3.0,
                "message off-centre horizontally: {message:?} in {viewport:?}"
            );
            // The block (message + gap + pill row) is centred, so the
            // message alone sits only the gap-and-pill half above the
            // centre, not a tall column's worth.
            assert!(
                message.top() >= centre.y - 45.0 && message.bottom() <= centre.y + 5.0,
                "message {message:?} not just above the centre {centre} in {viewport:?}"
            );
        }
    }

    /// Every overlay status mark uses the one 12px box and its reference
    /// stroke colour: found green, miss red (never the row's grey text
    /// colour), searching orange. All path points stay inside the box.
    #[test]
    fn overlay_marks_share_one_box_hit_green_miss_red() {
        let found = overlay_marker(OverlayRowStatus::Found);
        let miss = overlay_marker(OverlayRowStatus::Miss);
        let searching = overlay_marker(OverlayRowStatus::Searching);
        assert_eq!(OVERLAY_MARKER_SIZE, 12.0);
        assert_eq!(found.0, egui::Color32::from_rgb(0x4c, 0xaf, 0x50));
        assert_eq!(miss.0, egui::Color32::from_rgb(0xf4, 0x43, 0x36));
        assert_eq!(searching.0, egui::Color32::from_rgb(0xff, 0x98, 0x00));
        // Red means red: the miss mark's red channel dominates.
        assert!(miss.0.r() > miss.0.g() && miss.0.r() > miss.0.b());
        assert!(found.0.g() > found.0.r() && found.0.g() > found.0.b());
        for (_, _, segments) in [found, miss, searching] {
            for &((x1, y1), (x2, y2)) in segments {
                for (x, y) in [(x1, y1), (x2, y2)] {
                    assert!(
                        (0.0..=OVERLAY_MARKER_SIZE).contains(&x)
                            && (0.0..=OVERLAY_MARKER_SIZE).contains(&y),
                        "mark point ({x}, {y}) outside the shared box"
                    );
                }
            }
        }
    }

    /// Row text carries no font-glyph status mark (the marks are the
    /// vector strokes above): it starts at the provider name for every
    /// status, so no row can render a mismatched emoji for one status and
    /// an ASCII cross for another.
    #[test]
    fn overlay_row_text_has_no_glyph_mark() {
        for status in [
            OverlayRowStatus::Found,
            OverlayRowStatus::Miss,
            OverlayRowStatus::Searching,
        ] {
            let row = OverlayRow {
                id: "lrclib".to_string(),
                name: "LRCLIB".to_string(),
                status,
                stage_n: 1,
                stage_total: 1,
                stage_name: String::new(),
                slots: Vec::new(),
                born_ms: 0,
                removing_since_ms: None,
            };
            let text = overlay_row_parts(&row, &row.name, 0, crate::i18n::Locale::English);
            assert!(
                text.starts_with("LRCLIB"),
                "row text uses the display name, not the id: {text:?}"
            );
            for glyph in ['\u{2713}', '\u{2717}', '\u{231b}'] {
                assert!(!text.contains(glyph), "glyph mark in row text: {text:?}");
            }
            // With no slots held, no row status paints a slot suffix.
            assert!(!text.contains('['), "slot suffix in empty-slot row text: {text:?}");
        }
    }

    /// Found rows carry their slots as ` / [S, U]` (order as held), each
    /// letter coloured green normally or yellow when extra for the current
    /// display tab: Synced -> U; Karaoke -> S and U; Unsynced -> none.
    /// Searching and miss rows never carry a slot suffix.
    #[test]
    fn overlay_found_rows_show_slot_suffix_with_tab_extra_colours() {
        let green = egui::Color32::from_rgb(0x1d, 0xb9, 0x54);
        let yellow = egui::Color32::from_rgb(0xff, 0xcc, 0x00);
        assert_eq!(overlay_slot_color(LyricsMode::Synced, Some(LyricsMode::Synced)), green);
        assert_eq!(overlay_slot_color(LyricsMode::Unsynced, Some(LyricsMode::Synced)), yellow);
        assert_eq!(overlay_slot_color(LyricsMode::Karaoke, Some(LyricsMode::Synced)), green);
        assert_eq!(overlay_slot_color(LyricsMode::Synced, Some(LyricsMode::Karaoke)), yellow);
        assert_eq!(overlay_slot_color(LyricsMode::Unsynced, Some(LyricsMode::Karaoke)), yellow);
        assert_eq!(overlay_slot_color(LyricsMode::Karaoke, Some(LyricsMode::Karaoke)), green);
        for slot in [LyricsMode::Karaoke, LyricsMode::Synced, LyricsMode::Unsynced] {
            assert_eq!(overlay_slot_color(slot, Some(LyricsMode::Unsynced)), green);
            assert_eq!(overlay_slot_color(slot, None), green);
        }
        let row = OverlayRow {
            id: "lrclib".to_string(),
            name: "LRCLIB".to_string(),
            status: OverlayRowStatus::Found,
            stage_n: 1,
            stage_total: 1,
            stage_name: String::new(),
            slots: vec![LyricsMode::Karaoke, LyricsMode::Synced, LyricsMode::Unsynced],
            born_ms: 0,
            removing_since_ms: None,
        };
        assert_eq!(
            overlay_row_parts(&row, &row.name, 0, crate::i18n::Locale::English),
            "LRCLIB / [K, S, U]"
        );
        let mut searching = row.clone();
        searching.status = OverlayRowStatus::Searching;
        let text = overlay_row_parts(&searching, &searching.name, 0, crate::i18n::Locale::English);
        assert!(!text.contains('['), "searching row carried slots: {text:?}");
        let mut miss = row.clone();
        miss.status = OverlayRowStatus::Miss;
        let text = overlay_row_parts(&miss, &miss.name, 0, crate::i18n::Locale::English);
        assert!(!text.contains('['), "miss row carried slots: {text:?}");
    }

    /// Painting a block with a found and a miss row emits the green check
    /// and the red cross as strokes (never grey text glyphs), and no text
    /// shape carries a glyph mark.
    #[test]
    fn overlay_rows_paint_green_and_red_stroke_marks() {
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{LyricsSweepEvent, OverlaySessionKind};
        use crate::paths::AppDirs;
        let root = std::env::temp_dir().join(format!(
            "spotifast-overlay-marks-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::SessionStarted {
                session: 7,
                kind: OverlaySessionKind::Live,
                queue_size: 2,
                reason: crate::lyrics_view::FetchReason::SongChange,
                title: "Song".to_string(),
                artist: "Singer".to_string(),
            },
            0,
        );
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::StoredRow {
                session: 7,
                id: "lrclib".to_string(),
                slots: vec![crate::lyrics::LyricsMode::Synced],
            },
            0,
        );
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::MissRow {
                session: 7,
                id: "netease".to_string(),
            },
            0,
        );
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::Try {
                session: 7,
                id: "slow".to_string(),
            },
            0,
        );
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let palette = crate::theme::Palette::dark();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                super::overlay_blocks_at(&mut app, ui, &palette, viewport, 2000);
            },
        );
        // Dropping an output with unapplied deltas panics; clear them so a
        // failed assertion below reports as itself.
        output.textures_delta.clear();
        let mut stroke_colors = Vec::new();
        let mut texts = Vec::new();
        fn collect(
            shape: &egui::epaint::Shape,
            strokes: &mut Vec<egui::Color32>,
            texts: &mut Vec<String>,
        ) {
            match shape {
                egui::Shape::LineSegment { stroke, .. } => strokes.push(stroke.color),
                egui::Shape::Path(path) => {
                    if let egui::epaint::ColorMode::Solid(color) = path.stroke.color {
                        strokes.push(color);
                    }
                }
                egui::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        collect(shape, strokes, texts);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut stroke_colors, &mut texts);
        }
        assert!(
            stroke_colors.contains(&egui::Color32::from_rgb(0x4c, 0xaf, 0x50)),
            "no green check stroke painted; strokes: {stroke_colors:?}"
        );
        assert!(
            stroke_colors.contains(&egui::Color32::from_rgb(0xf4, 0x43, 0x36)),
            "no red cross stroke painted; strokes: {stroke_colors:?}"
        );
        // Exact painted measurement (proof, not just the constants): the
        // rows sit on an 18px line pitch, and each 12px marker is centred
        // against its own 18px line (3px above the glyph top).
        let mut row_tops: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
        let mut green: Option<(f32, f32)> = None;
        let mut red: Option<(f32, f32)> = None;
        fn measure(
            shape: &egui::epaint::Shape,
            row_tops: &mut std::collections::HashMap<String, f32>,
            green: &mut Option<(f32, f32)>,
            red: &mut Option<(f32, f32)>,
        ) {
            match shape {
                egui::Shape::Text(text) => {
                    for name in ["lrclib", "netease", "slow"] {
                        if text.galley.job.text.contains(name) {
                            row_tops.entry(name.to_string()).or_insert(text.pos.y);
                        }
                    }
                }
                egui::Shape::LineSegment { points, stroke } => {
                    let slot = if stroke.color == egui::Color32::from_rgb(0x4c, 0xaf, 0x50) {
                        green
                    } else if stroke.color == egui::Color32::from_rgb(0xf4, 0x43, 0x36) {
                        red
                    } else {
                        return;
                    };
                    for point in points {
                        let (min, max) = slot.as_ref().copied().unwrap_or((point.y, point.y));
                        *slot = Some((min.min(point.y), max.max(point.y)));
                    }
                }
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        measure(shape, row_tops, green, red);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            measure(&clipped.shape, &mut row_tops, &mut green, &mut red);
        }
        let top = |name: &str| {
            *row_tops
                .get(name)
                .unwrap_or_else(|| panic!("row {name} not painted: {row_tops:?}"))
        };
        for (upper, lower) in [("lrclib", "netease"), ("netease", "slow")] {
            assert_eq!(
                top(lower) - top(upper),
                18.0,
                "painted line pitch at {upper}->{lower}"
            );
        }
        let (green_min, green_max) = green.expect("green marker painted");
        // The marker's ink is drawn inside its 12px box centred on the
        // line: the check's strokes span y 3..9 of the box, so the ink's
        // centre must sit on the line's centre (row top + 18/2).
        let green_centre = (green_min + green_max) / 2.0;
        assert!(
            (green_centre - (top("lrclib") + 9.0)).abs() < 0.5,
            "the marker is not centred on its 18px line: ink {green_min}..{green_max} vs row {}",
            top("lrclib")
        );
        let (red_min, red_max) = red.expect("red marker painted");
        let red_centre = (red_min + red_max) / 2.0;
        assert!(
            (red_centre - (top("netease") + 9.0)).abs() < 0.5,
            "the miss marker is not centred on its 18px line: ink {red_min}..{red_max} vs row {}",
            top("netease")
        );
        // Both marks use the one 12px box: their ink spans the same
        // height, so a hit and a miss read at equal size.
        let green_span = green_max - green_min;
        let red_span = red_max - red_min;
        assert!(
            (green_span - red_span).abs() < 0.01,
            "the hit mark ({green_span}px of ink) and the miss mark ({red_span}px) are not the same size"
        );
        for glyph in ['\u{2713}', '\u{2717}', '\u{231b}'] {
            assert!(
                !texts.iter().any(|text| text.contains(glyph)),
                "glyph mark {glyph:?} painted as text: {texts:?}"
            );
        }
        // Element-by-element text audit: every overlay text section is
        // monospace 12, header in #ddd, found row in #ccc carrying its
        // slot suffix with the slot letter in green (#1db954), miss in
        // #888 with no reason on the row, searching in #aaa with the verb
        // suffix.
        let mut sections: Vec<(String, egui::Color32, f32, egui::FontFamily)> = Vec::new();
        fn collect_sections(
            shape: &egui::epaint::Shape,
            sections: &mut Vec<(String, egui::Color32, f32, egui::FontFamily)>,
        ) {
            match shape {
                egui::Shape::Text(text) => {
                    for section in &text.galley.job.sections {
                        let slice = &text.galley.job.text
                            [section.byte_range.start.0..section.byte_range.end.0];
                        sections.push((
                            slice.to_string(),
                            section.format.color,
                            section.format.font_id.size,
                            section.format.font_id.family.clone(),
                        ));
                    }
                }
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        collect_sections(shape, sections);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect_sections(&clipped.shape, &mut sections);
        }
        let section = |contains: &str, color: egui::Color32| {
            sections
                .iter()
                .find(|(text, c, _, _)| *c == color && text.contains(contains))
                .unwrap_or_else(|| panic!("no section {contains:?} in {color:?}: {sections:?}"))
        };
        let found = section("lrclib", egui::Color32::from_rgb(0xcc, 0xcc, 0xcc));
        assert!(found.0.contains("lrclib"));
        assert!(
            texts
                .iter()
                .any(|text| text.contains("lrclib / [S]")),
            "found row missing its slot suffix: {texts:?}"
        );
        let slot = section("S", egui::Color32::from_rgb(0x1d, 0xb9, 0x54));
        assert_eq!(slot.0, "S", "slot letter colour section: {:?}", slot.0);
        section("netease", egui::Color32::from_rgb(0x88, 0x88, 0x88));
        let searching = section("slow", egui::Color32::from_rgb(0xaa, 0xaa, 0xaa));
        assert!(
            searching.0.contains("Searching.."),
            "searching suffix: {:?}",
            searching.0
        );
        section(
            "Fetching providers",
            egui::Color32::from_rgb(0xdd, 0xdd, 0xdd),
        );
        for (_, _, size, family) in &sections {
            assert_eq!(*size, 12.0, "overlay text size drifted from 12px");
            assert_eq!(*family, egui::FontFamily::Monospace);
        }
    }

    /// The finished footer paints at the bottom of its own block: directly
    /// under the last provider row, one 18px line below it, with the two
    /// header lines above the rows in their own order. This is the painted
    /// geometry the settled capture shows.
    #[test]
    fn finished_footer_paints_below_the_blocks_rows() {
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{LyricsSweepEvent, OverlaySessionKind};
        use crate::paths::AppDirs;
        let root = std::env::temp_dir().join(format!(
            "spotifast-overlay-footer-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::SessionStarted {
                session: 11,
                kind: OverlaySessionKind::Live,
                queue_size: 1,
                reason: crate::lyrics_view::FetchReason::SongChange,
                title: "Song".to_string(),
                artist: "Singer".to_string(),
            },
            0,
        );
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::StoredRow {
                session: 11,
                id: "lrclib".to_string(),
                slots: vec![crate::lyrics::LyricsMode::Synced],
            },
            0,
        );
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::Settled {
                session: 11,
                found_ids: vec!["lrclib".to_string()],
            },
            0,
        );
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let palette = crate::theme::Palette::dark();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                super::overlay_blocks_at(&mut app, ui, &palette, viewport, 2000);
            },
        );
        output.textures_delta.clear();
        let mut tops: std::collections::HashMap<String, f32> = std::collections::HashMap::new();
        fn collect(shape: &egui::epaint::Shape, tops: &mut std::collections::HashMap<String, f32>) {
            match shape {
                egui::Shape::Text(text) => {
                    for key in ["Fetching providers", "Query:", "lrclib", "Finished!"] {
                        if text.galley.job.text.contains(key) {
                            tops.entry(key.to_string()).or_insert(text.pos.y);
                        }
                    }
                }
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        collect(shape, tops);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut tops);
        }
        let top = |key: &str| {
            *tops
                .get(key)
                .unwrap_or_else(|| panic!("{key} not painted: {tops:?}"))
        };
        // Header block: fetching line, then the query line, 20px further
        // (18px line + 2px row gap), then the hit row 20px below that.
        assert_eq!(top("Query:") - top("Fetching providers"), 20.0);
        assert_eq!(top("lrclib") - top("Query:"), 20.0);
        // The footer is the block's last line: one row pitch under the row.
        assert_eq!(
            top("Finished!") - top("lrclib"),
            18.0,
            "the footer is not at the bottom of its block: {tops:?}"
        );
    }

    /// Header/footer lines ghost out on deletion like provider rows:
    /// present (fading) through the staggered removal steps, gone only
    /// after the last ghost finishes — never snapped away at a step.
    #[test]
    fn header_lines_ghost_out_instead_of_snapping_away() {
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{LyricsSweepEvent, OverlayPhase, OverlaySessionKind};
        use crate::paths::AppDirs;
        let root = std::env::temp_dir().join(format!(
            "spotifast-overlay-header-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::SessionStarted {
                session: 9,
                kind: OverlaySessionKind::Live,
                queue_size: 1,
                reason: crate::lyrics_view::FetchReason::SongChange,
                title: "Song".to_string(),
                artist: "Singer".to_string(),
            },
            0,
        );
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::StoredRow {
                session: 9,
                id: "lrclib".to_string(),
                slots: vec![crate::lyrics::LyricsMode::Synced],
            },
            0,
        );
        app.lyrics_overlay.apply(
            &LyricsSweepEvent::Settled {
                session: 9,
                found_ids: vec!["lrclib".to_string()],
            },
            0,
        );
        // Walk the lifecycle: Done hold -> reds (none) -> slot ->
        // hits -> 750ms header hold -> header removal.
        for now in [2000u64, 2100, 2200, 4150] {
            app.lyrics_overlay.tick(now);
        }
        let mut removal_start = None;
        for now in (5900u64..8000).step_by(100) {
            app.lyrics_overlay.tick(now);
            if app.lyrics_overlay.blocks[0].phase == OverlayPhase::RemoveHeader {
                removal_start = Some(app.lyrics_overlay.blocks[0].phase_at_ms);
                break;
            }
        }
        let removal_start = removal_start.expect("block reaches header removal");
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let palette = crate::theme::Palette::dark();
        let texts_at = |app: &mut App, now: u64| -> Vec<String> {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    super::overlay_blocks_at(app, ui, &palette, viewport, now);
                },
            );
            output.textures_delta.clear();
            let mut texts = Vec::new();
            fn collect(shape: &egui::epaint::Shape, texts: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
                    egui::Shape::Vec(inner) => {
                        for shape in inner {
                            collect(shape, texts);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut texts);
            }
            texts
        };
        // Just after the footer step (removal + 150ms + 60ms): footer
        // ghosting but present, query and fetching lines untouched.
        // Measured against the settled footer: it has slid up and lost
        // opacity, and keeps moving up and fading as the step runs.
        let footer_at = |app: &mut App, now: u64| -> Option<(f32, u8)> {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    super::overlay_blocks_at(app, ui, &palette, viewport, now);
                },
            );
            output.textures_delta.clear();
            let mut found: Option<(f32, u8)> = None;
            fn collect(shape: &egui::epaint::Shape, found: &mut Option<(f32, u8)>) {
                match shape {
                    egui::Shape::Text(text) => {
                        if text.galley.job.text.contains("Finished!") {
                            let alpha = text
                                .galley
                                .job
                                .sections
                                .iter()
                                .map(|section| section.format.color.a())
                                .max()
                                .unwrap_or(0);
                            found.get_or_insert((text.pos.y, alpha));
                        }
                    }
                    egui::Shape::Vec(inner) => {
                        for shape in inner {
                            collect(shape, found);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut found);
            }
            found
        };
        let step = crate::lyrics_view::OVERLAY_HEADER_STEP_MS;
        app.lyrics_overlay.tick(removal_start);
        let settled_footer = footer_at(&mut app, removal_start).expect("footer before its step");
        app.lyrics_overlay.tick(removal_start + step + 60);
        let ghosting_footer =
            footer_at(&mut app, removal_start + step + 60).expect("footer mid-ghost at its step");
        assert!(
            ghosting_footer.1 > 180,
            "the footer snapped away at its removal step instead of ghosting: alpha {}",
            ghosting_footer.1
        );
        assert!(
            ghosting_footer.0 < settled_footer.0 + 0.5,
            "the footer jumped down at its removal step: {} -> {}",
            settled_footer.0,
            ghosting_footer.0
        );
        let at_first_step = texts_at(&mut app, removal_start + step + 60);
        for wanted in ["Finished!", "Query:", "Fetching providers"] {
            assert!(
                at_first_step.iter().any(|text| text.contains(wanted)),
                "{wanted} snapped away at its removal step: {at_first_step:?}"
            );
        }
        // Mid-ghost for every line (the deletion curve reaches opaque-
        // gone around a third of its duration): still painted, fading.
        // With the 150 ms steps the footer has run 300 ms of its 1500 ms
        // deletion and the two header lines have just started or are
        // still untouched at this sample.
        let mid_ghost_at = removal_start + step + 300;
        app.lyrics_overlay.tick(mid_ghost_at);
        let mid_ghost = texts_at(&mut app, mid_ghost_at);
        for wanted in ["Finished!", "Query:", "Fetching providers"] {
            assert!(
                mid_ghost.iter().any(|text| text.contains(wanted)),
                "{wanted} missing mid-ghost: {mid_ghost:?}"
            );
        }
        // Mid-deletion the footer has slid up towards the line above
        // and faded towards nothing (the deletion curve's collapse),
        // not stayed pinned and then vanished.
        let fading_footer =
            footer_at(&mut app, mid_ghost_at).expect("footer still ghosting mid-deletion");
        assert!(
            fading_footer.0 < ghosting_footer.0 - 5.0,
            "the footer did not slide up through its deletion: {} -> {}",
            ghosting_footer.0,
            fading_footer.0
        );
        assert!(
            fading_footer.1 < ghosting_footer.1 - 100,
            "the footer did not fade through its deletion: alpha {} -> {}",
            ghosting_footer.1,
            fading_footer.1
        );
        // After the last ghost's curve ends the block drops whole.
        let mut end = removal_start + crate::lyrics_view::OVERLAY_HEADER_FINISH_MS + 1500 + 100;
        loop {
            app.lyrics_overlay.tick(end);
            if app.lyrics_overlay.blocks.is_empty() || end > removal_start + 6000 {
                break;
            }
            end += 100;
        }
        assert!(app.lyrics_overlay.blocks.is_empty(), "block should be gone");
        let after = texts_at(&mut app, end);
        assert!(
            !after.iter().any(|text| text.contains("Finished!")),
            "header text painted after the block dropped: {after:?}"
        );
    }

    /// Transport tags render the provider's whole list with the
    /// reference colours, and Lyricsify carries CORS before its
    /// FlareSolverr (the solver is reached through the CORS proxy).
    #[test]
    fn transport_tags_list_every_tag_with_reference_colours() {
        let green = egui::Color32::from_rgb(0x21, 0xdf, 0x65);
        let yellow = egui::Color32::from_rgb(0xff, 0xcc, 0x00);
        let grey = egui::Color32::from_rgb(0xc7, 0xc7, 0xc7);
        assert_eq!(
            transport_tags("lyricsify", &["FLARESOLVERR".to_string()]),
            vec![("[CORS]", green), ("[FlareSolverr]", yellow)]
        );
        assert_eq!(
            transport_tags("lrclib", &["DIRECT".to_string()]),
            vec![("[Direct]", grey)]
        );
        // Case-insensitive, order kept, unknowns dropped.
        assert_eq!(
            transport_tags("x", &["cors".to_string(), "carrier-pigeon".to_string()]),
            vec![("[CORS]", green)]
        );
        assert!(transport_tags("x", &[]).is_empty());
    }

    /// A settings popup dropdown opens as an overlay (options painted in
    /// the popup layer, layout untouched) and picking returns the value.
    #[test]
    fn a_panel_popup_dropdown_opens_as_overlay_and_picks() {
        use std::cell::RefCell;
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let palette = crate::theme::Palette::dark();
        let options: Vec<(String, String)> = vec![
            ("Alpha".to_string(), "a".to_string()),
            ("Beta".to_string(), "b".to_string()),
        ];
        let picked: RefCell<Option<String>> = RefCell::new(None);
        let mut pass = 0u64;
        let mut frame = |events: Vec<egui::Event>| {
            pass += 1;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    time: Some(pass as f64 * 0.1),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let got = super::panel_popup_dropdown(
                        ui,
                        &palette,
                        "test-popup-dropdown",
                        "Current",
                        &options,
                        "a",
                        150.0,
                    );
                    *picked.borrow_mut() = got;
                },
            );
            output.textures_delta.clear();
            output
        };
        fn text_centre(output: &egui::FullOutput, wanted: &str) -> Option<egui::Pos2> {
            fn find(shape: &egui::epaint::Shape, wanted: &str) -> Option<egui::Pos2> {
                match shape {
                    egui::Shape::Text(text) if text.galley.job.text.contains(wanted) => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    egui::Shape::Vec(inner) => inner.iter().find_map(|shape| find(shape, wanted)),
                    _ => None,
                }
            }
            output
                .shapes
                .iter()
                .find_map(|clipped| find(&clipped.shape, wanted))
        }
        let click = |pos: egui::Pos2| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let layout = frame(vec![]);
        let button = text_centre(&layout, "Current").expect("popup dropdown button painted");
        let _ = frame(click(button));
        let opened = frame(vec![]);
        let beta = text_centre(&opened, "Beta").expect("popup option painted as overlay");
        let _ = frame(click(beta));
        assert_eq!(picked.borrow().as_deref(), Some("b"));
    }

    /// A too-long line under right alignment wraps with every row
    /// hugging the right edge (no continuation row left-flush under
    /// the longest row, nothing past the edge).
    #[test]
    fn a_wrapped_right_aligned_line_hugs_the_right_edge_on_every_row() {
        use crate::lyrics_view::{ComposedLine, RichText};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let content = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(300.0, 300.0));
        let line = ComposedLine {
            main: RichText::plain(
                "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi",
            ),
            stacked: None,
            below: None,
            at_ms: Some(0),
            end_at_ms: None,
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| {
                let visual = super::layout_text_row(
                    ui.painter(),
                    &line,
                    content.width(),
                    32.0,
                    1.0,
                    egui::Color32::WHITE,
                    egui::Color32::WHITE,
                    egui::Color32::WHITE,
                    1.0,
                    1.0,
                    1.0,
                );
                assert!(
                    visual.word_row_widths.len() > 1,
                    "the sample line must wrap at this width"
                );
                super::paint_row(
                    ui.painter(),
                    &visual,
                    content,
                    content.top(),
                    egui::Align::Max,
                    None,
                    egui::Color32::WHITE,
                    super::Placement::Snapped,
                );
            },
        );
        output.textures_delta.clear();
        // Every painted text row's right edge lands on the content's
        // right edge (within glyph tolerance). Words paint as their
        // own shapes, so group glyph-rights by their row's y.
        let mut glyph_rights: Vec<(f32, f32)> = Vec::new();
        fn collect(shape: &egui::epaint::Shape, rights: &mut Vec<(f32, f32)>) {
            match shape {
                egui::Shape::Text(text) => {
                    for placed in &text.galley.rows {
                        if let Some(last) = placed.row.glyphs.last() {
                            rights.push((
                                text.pos.y + placed.pos.y,
                                text.pos.x + placed.pos.x + last.pos.x + last.size().x,
                            ));
                        }
                    }
                }
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        collect(shape, rights);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut glyph_rights);
        }
        glyph_rights.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut row_rights: Vec<(f32, f32)> = Vec::new();
        for (y, right) in &glyph_rights {
            match row_rights.last_mut() {
                Some((last_y, max_right)) if (y - *last_y).abs() < 2.0 => {
                    *max_right = max_right.max(*right);
                }
                _ => row_rights.push((*y, *right)),
            }
        }
        let row_rights: Vec<f32> = row_rights.into_iter().map(|(_, right)| right).collect();
        assert!(row_rights.len() > 1, "wrapped rows painted: {row_rights:?}");
        for right in &row_rights {
            assert!(
                (right - content.right()).abs() < 3.0,
                "row right edge {right} is not on the content right edge {}",
                content.right()
            );
        }
    }

    /// A Musixmatch translation is shown only for the language the result
    /// actually embedded, and the menu offers only that language: an
    /// advertised-but-missing language used to be selectable and do
    /// nothing.
    #[test]
    fn a_musixmatch_translation_honours_its_embedded_language() {
        use crate::lyrics::{FetchedLyrics, SlotLine, Translation};
        let result = FetchedLyrics {
            translation: Some(Translation {
                language: Some("en".to_string()),
                lines: vec![SlotLine {
                    at_ms: Some(0),
                    text: "hello".to_string(),
                    ..SlotLine::default()
                }],
            }),
            ..FetchedLyrics::default()
        };
        let mut settings = crate::settings::Settings::default();
        settings.lyrics_translation_source = "musixmatchTranslation:en".to_string();
        assert!(super::alt_lines(&settings, &result).is_some());
        settings.lyrics_translation_source = "musixmatchTranslation:EN".to_string();
        assert!(super::alt_lines(&settings, &result).is_some());
        settings.lyrics_translation_source = "musixmatchTranslation:fr".to_string();
        assert!(super::alt_lines(&settings, &result).is_none());
        settings.lyrics_translation_source = "neteaseTranslation".to_string();
        assert!(super::alt_lines(&settings, &result).is_some());
    }

    /// A settings text field follows the value underneath it: a token
    /// refresh or reset reseeds the buffer unless the user is typing in
    /// it, so the field no longer keeps showing (and re-committing) the
    /// old value.
    #[test]
    fn a_settings_field_reseeds_when_the_value_under_it_changes() {
        assert_eq!(
            super::menu_text_field_value(None, None, "old", false),
            "old"
        );
        assert_eq!(
            super::menu_text_field_value(Some("typed".into()), Some("old"), "old", false),
            "typed"
        );
        assert_eq!(
            super::menu_text_field_value(Some("typed".into()), Some("old"), "new", false),
            "new"
        );
        assert_eq!(
            super::menu_text_field_value(Some("typed".into()), Some("old"), "new", true),
            "typed"
        );
    }

    /// The lyric colour fields round-trip hex spellings and reject
    /// anything that is not one.
    #[test]
    fn lyric_colours_parse_and_format_as_hex() {
        use egui::Color32;
        assert_eq!(
            super::parse_lyrics_color("#1db954"),
            Some(Color32::from_rgb(0x1d, 0xb9, 0x54))
        );
        assert_eq!(
            super::parse_lyrics_color(" #abc "),
            Some(Color32::from_rgb(0xaa, 0xbb, 0xcc))
        );
        assert_eq!(
            super::parse_lyrics_color("#11223344"),
            Some(Color32::from_rgba_unmultiplied(0x11, 0x22, 0x33, 0x44))
        );
        assert_eq!(super::parse_lyrics_color(""), None);
        assert_eq!(super::parse_lyrics_color("red"), None);
        assert_eq!(super::parse_lyrics_color("#12345"), None);
        assert_eq!(super::parse_lyrics_color("#gggggg"), None);
        assert_eq!(
            super::format_lyrics_color(Color32::from_rgb(0x1d, 0xb9, 0x54)),
            "#1db954"
        );
        // Formatting gives unmultiplied values back, but through the
        // stored premultiplied bytes: 0x11/0x22/0x33 at alpha 0x44 are
        // stored as 0x05/0x09/0x0e, which unmultiply to 0x13/0x22/0x35.
        // (0x11 and 0x13 at this alpha store identically, so no spelling
        // can recover 0x11 from the `Color32` alone; ecolor documents
        // this rounding for translucent colours.)
        assert_eq!(
            super::format_lyrics_color(Color32::from_rgba_unmultiplied(0x11, 0x22, 0x33, 0x44)),
            "#13223544"
        );
        // Opaque alpha is exact and drops to the 6-digit spelling.
        assert_eq!(
            super::format_lyrics_color(Color32::from_rgba_unmultiplied(0x11, 0x22, 0x33, 0xff)),
            "#112233"
        );
        // Alpha 0 stores as transparent black, discarding the RGB.
        assert_eq!(
            super::format_lyrics_color(Color32::from_rgba_unmultiplied(0x11, 0x22, 0x33, 0x00)),
            "#00000000"
        );
    }

    /// Over-wide text is cut between grapheme clusters: never before a
    /// combining mark, inside a ZWJ emoji sequence, or between the two
    /// halves of a flag.
    #[test]
    fn chunking_never_splits_a_grapheme_cluster() {
        let measure = |piece: &str| piece.chars().count() as f32;
        let assert_whole = |chunks: &[String]| {
            for chunk in chunks {
                let first = chunk.chars().next().expect("a chunk");
                assert!(
                    !super::cluster_extends(first),
                    "chunk starts on a mark or modifier: {chunk:?}"
                );
                assert_ne!(first, '\u{200d}', "chunk starts after a joiner: {chunk:?}");
            }
            for pair in chunks.windows(2) {
                assert!(
                    !pair[0].ends_with('\u{200d}'),
                    "cut after a joiner: {:?} | {:?}",
                    pair[0],
                    pair[1]
                );
            }
        };
        // Combining acute: each cluster is two chars and must stay whole.
        let text = "e\u{0301}".repeat(20);
        let chunks = super::chunk_text(&text, 5.0, measure);
        assert!(chunks.len() > 1, "did not split at all");
        for chunk in &chunks {
            assert!(chunk.starts_with('e'), "cut before the acute: {chunk:?}");
            assert!(chunk.ends_with('\u{0301}'), "cut after the base: {chunk:?}");
        }
        assert_whole(&chunks);
        // A ZWJ family emoji stays one cluster.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        let chunks = super::chunk_text(&family.repeat(6), 5.0, measure);
        for chunk in &chunks {
            assert!(chunk.starts_with('\u{1f468}'), "family split: {chunk:?}");
            assert_eq!(chunk, family, "family split: {chunk:?}");
        }
        assert_whole(&chunks);
        // A flag pair is two regional indicators and must not be halved.
        let text = "🇫🇷ab".repeat(6);
        let chunks = super::chunk_text(&text, 3.0, measure);
        for chunk in &chunks {
            assert!(
                !chunk.starts_with('\u{1f1f7}'),
                "flag halved and the second indicator starts a chunk: {chunk:?}"
            );
        }
        assert_whole(&chunks);
    }

    /// A line that starts with Latin can still hold a Hebrew phrase: the
    /// whole line is shaped as one so the phrase's words read right to
    /// left instead of in logical order.
    #[test]
    fn a_mixed_line_reverses_its_rtl_run() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rows = super::layout_word_rows(
                ui.painter(),
                "Hello שלום עולם world",
                crate::theme::bold(32.0),
                egui::Color32::WHITE,
                2000.0,
                1.0,
                1.0,
                1.0,
            );
            // Reordering moves runs without changing glyph order, so
            // reading order is the glyphs' x positions.
            let row = &rows.words[0].0.rows[0];
            let x_of = |needle: &str| {
                let first = needle.chars().next().expect("needle");
                row.row
                    .glyphs
                    .iter()
                    .filter(|glyph| glyph.chr == first)
                    .map(|glyph| glyph.pos.x)
                    .fold(f32::INFINITY, f32::min)
            };
            let hello = x_of("עולם");
            let world = x_of("שלום");
            assert!(
                hello < world,
                "the Hebrew run was not reversed: world word at {world}, hello word at {hello}"
            );
        });
        output.textures_delta.clear();
    }

    /// Karaoke keeps per-word timing while a Hebrew run inside a Latin
    /// line paints in reading order.
    #[test]
    fn karaoke_reverses_only_the_rtl_run() {
        use crate::lyrics::{KaraokeLine, KaraokeWord};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let words = ["Hello", "שלום", "עולם", "world"]
                .iter()
                .map(|text| KaraokeWord {
                    text: (*text).to_string(),
                    duration_ms: 500,
                })
                .collect();
            let line = KaraokeLine {
                at_ms: 0,
                end_at_ms: Some(2000),
                words,
                ..KaraokeLine::default()
            };
            let rows = super::layout_karaoke_row(
                ui.painter(),
                &line,
                None,
                2000.0,
                32.0,
                1.0,
                egui::Color32::GRAY,
                1.0,
                1.0,
                1.0,
            );
            assert_eq!(
                rows.word_indices,
                vec![0, 2, 1, 3],
                "the Hebrew run was not reversed: {:?}",
                rows.word_indices
            );
        });
        output.textures_delta.clear();
    }

    /// Karaoke parts of one plaintext word join with no space between
    /// them, keeping each part's own timing index, while a part that
    /// ends in a space keeps the space after it.
    #[test]
    fn karaoke_syllable_parts_join_and_trailing_spaces_separate() {
        use crate::lyrics::{KaraokeLine, KaraokeWord};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let layout = |texts: &[&str]| {
                let line = KaraokeLine {
                    at_ms: 0,
                    end_at_ms: Some(2000),
                    words: texts
                        .iter()
                        .map(|text| KaraokeWord {
                            text: (*text).to_string(),
                            duration_ms: 500,
                        })
                        .collect(),
                    ..KaraokeLine::default()
                };
                assert_eq!(line.plain_text(), texts.concat());
                super::layout_karaoke_row(
                    ui.painter(),
                    &line,
                    None,
                    2000.0,
                    32.0,
                    1.0,
                    egui::Color32::GRAY,
                    1.0,
                    1.0,
                    1.0,
                )
            };
            let gap_after_first = |texts: &[&str]| {
                let rows = layout(texts);
                assert_eq!(
                    rows.word_indices,
                    vec![0, 1],
                    "each part lost its own timing index: {:?}",
                    rows.word_indices
                );
                rows.words[0].1 - rows.words[0].0.size().x
            };
            let joined = gap_after_first(&["he", "llo"]);
            assert!(
                joined.abs() < 0.01,
                "syllable parts of one word gained a space: gap {joined}"
            );
            let separated = gap_after_first(&["hello ", "world"]);
            assert!(
                separated > 1.0,
                "a trailing space lost the gap after it: gap {separated}"
            );
        });
        output.textures_delta.clear();
    }

    /// Right-to-left text wraps into several rows, and each row follows
    /// the requested alignment instead of hanging off the widest row's
    /// right edge.
    #[test]
    fn wrapped_rtl_rows_use_the_requested_alignment() {
        let hebrew = "שלום עולם זה שיר ארוך מאוד שצריך לעטוף לשורות אחדות";
        let content = egui::Rect::from_min_size(egui::pos2(100.0, 20.0), egui::vec2(500.0, 400.0));
        let paint = |alignment: egui::Align| {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rows = super::layout_word_rows(
                    ui.painter(),
                    hebrew,
                    crate::theme::bold(32.0),
                    egui::Color32::WHITE,
                    200.0,
                    1.0,
                    1.0,
                    1.0,
                );
                assert!(
                    rows.row_widths.len() > 1,
                    "the RTL line did not wrap: {:?}",
                    rows.row_widths
                );
                super::paint_word_rows(
                    ui.painter(),
                    &rows.words,
                    &[],
                    &rows.row_widths,
                    &[],
                    &[],
                    content,
                    content.top(),
                    alignment,
                    true,
                    None,
                    egui::Color32::WHITE,
                    super::Placement::Snapped,
                );
            });
            output.textures_delta.clear();
            let mut spans = Vec::new();
            fn collect(shape: &egui::epaint::Shape, spans: &mut Vec<(f32, f32)>) {
                match shape {
                    egui::Shape::Text(text) => {
                        let left = text.pos.x + text.galley.rect.left();
                        let right = text.pos.x + text.galley.rect.right();
                        spans.push((left, right));
                    }
                    egui::Shape::Vec(inner) => {
                        for shape in inner {
                            collect(shape, spans);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut spans);
            }
            spans
        };
        for (alignment, centre) in [
            (egui::Align::Center, content.center().x),
            (egui::Align::Min, content.left()),
        ] {
            let spans = paint(alignment);
            assert!(spans.len() >= 2, "rows not painted separately: {spans:?}");
            for (left, right) in &spans {
                let painted = if alignment == egui::Align::Center {
                    (left + right) / 2.0
                } else {
                    *left
                };
                assert!(
                    (painted - centre).abs() < 2.0,
                    "row painted at {painted} instead of {centre} for {alignment:?}: {spans:?}"
                );
            }
        }
    }

    /// Character spacing translates glyphs; it never stretches them.
    /// A single glyph's painted ink width is identical at every
    /// multiplier (its position does not move, and its mesh offsets
    /// are not scaled), while a word's span still spreads and closes
    /// with the multiplier — gaps only, letter shapes intact.
    #[test]
    fn char_spacing_moves_glyphs_without_stretching_ink() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = crate::theme::bold(32.0);
            let ink_width = |text: &str, spacing: f32| {
                let rows = super::layout_word_rows(
                    ui.painter(),
                    text,
                    font.clone(),
                    egui::Color32::WHITE,
                    4000.0,
                    1.0,
                    spacing,
                    1.0,
                );
                rows.words[0].0.rows[0].visuals.mesh_bounds.width()
            };
            let glyph_natural = ink_width("i", 1.0);
            for spacing in [0.3f32, 3.0] {
                let ink = ink_width("i", spacing);
                assert!(
                    (ink - glyph_natural).abs() < 0.01,
                    "one glyph's ink at {spacing} is {ink}, expected the natural {glyph_natural}"
                );
            }
            let word = |spacing: f32| ink_width("tracking", spacing);
            let (narrow, natural, wide) = (word(0.3), word(1.0), word(3.0));
            assert!(
                narrow < natural && natural < wide,
                "the word span must follow the multiplier: {narrow} {natural} {wide}"
            );
            assert!(
                wide < 3.0 * natural && narrow > 0.3 * natural,
                "the span must not scale like stretched ink: {narrow} {natural} {wide}"
            );
        });
        output.textures_delta.clear();
    }

    /// The character-spacing multiplier scales every glyph advance:
    /// 0.3/1.0/3.0 give 0.3x/1x/3x the natural advance (space included,
    /// glyph ink unchanged), the clamp bounds it, and a laid-out
    /// line's width scales by the same factor.
    #[test]
    fn char_spacing_scales_every_glyph_advance() {
        assert_eq!(super::char_space_advance(10.0, 0.3), 3.0);
        assert_eq!(super::char_space_advance(10.0, 1.0), 10.0);
        assert_eq!(super::char_space_advance(10.0, 3.0), 30.0);
        assert_eq!(super::char_space_advance(10.0, 99.0), 30.0);
        use crate::lyrics_view::{ComposedLine, RichText};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let line = ComposedLine {
                main: RichText::plain("one two three four"),
                stacked: None,
                below: None,
                at_ms: Some(0),
                end_at_ms: None,
            };
            let width_at = |multiplier: f32| {
                super::layout_text_row(
                    ui.painter(),
                    &line,
                    3000.0,
                    32.0,
                    1.0,
                    egui::Color32::WHITE,
                    egui::Color32::WHITE,
                    egui::Color32::WHITE,
                    multiplier,
                    1.0,
                    1.0,
                )
                .main_width
            };
            let narrow = width_at(0.3);
            let natural = width_at(1.0);
            let wide = width_at(3.0);
            assert!(
                narrow < natural && natural < wide,
                "widths must grow with spacing: {narrow} {natural} {wide}"
            );
            // Every glyph advance scales, so the whole line width
            // scales by the multiplier (within rounding).
            assert!(
                (wide / natural - 3.0).abs() < 0.02,
                "3.0 width ratio {} (wide {wide}, natural {natural})",
                wide / natural
            );
            assert!(
                (narrow / natural - 0.3).abs() < 0.02,
                "0.3 width ratio {} (narrow {narrow}, natural {natural})",
                narrow / natural
            );
        })
        .textures_delta
        .clear();
    }

    /// The sub-line size multiplier scales the stacked and below rows
    /// (and their measured heights) while the main line stays put, and
    /// both ends of its range still wrap inside the column.
    #[test]
    fn subline_size_scales_only_the_secondary_lines_and_wraps_in_the_column() {
        use crate::lyrics_view::{ComposedLine, RichText};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let content = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(240.0, 300.0));
        let line = ComposedLine {
            main: RichText::plain("main lyric line"),
            stacked: Some(RichText::plain("converted reading under the line")),
            below: Some(RichText::plain(
                "a translation that sits below the converted line and wraps",
            )),
            at_ms: Some(0),
            end_at_ms: None,
        };
        let mut heights = Vec::new();
        let mut main_heights = Vec::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            for multiplier in [0.3f32, 1.0, 3.0] {
                let visual = super::layout_text_row(
                    ui.painter(),
                    &line,
                    content.width(),
                    32.0,
                    1.0,
                    egui::Color32::WHITE,
                    egui::Color32::GRAY,
                    egui::Color32::GRAY,
                    1.0,
                    1.0,
                    multiplier,
                );
                heights.push(visual.ungrown_height);
                main_heights.push(visual.main_height);
                for width in visual
                    .word_row_widths
                    .iter()
                    .chain(visual.stacked.as_ref().unwrap().row_widths.iter())
                    .chain(visual.below.as_ref().unwrap().row_widths.iter())
                {
                    assert!(
                        *width <= content.width() + 0.5,
                        "a row at {multiplier}x is {width}px past the column"
                    );
                }
            }
        });
        output.textures_delta.clear();
        assert!(
            heights[0] < heights[1] && heights[1] < heights[2],
            "sub-line heights must grow with the multiplier: {heights:?}"
        );
        assert!(
            main_heights
                .windows(2)
                .all(|pair| (pair[0] - pair[1]).abs() < 0.01),
            "the main line moved with the sub-line size: {main_heights:?}"
        );
    }

    /// The character-height multiplier stretches glyph ink vertically
    /// only: the mesh height follows the multiplier at both ends of its
    /// range (and the clamp bounds it), while glyph advances, line
    /// widths and the line box heights stay natural, so neighbour
    /// lines never move.
    #[test]
    fn char_height_scales_ink_height_without_moving_advances_or_line_box() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = crate::theme::bold(32.0);
            let laid = |height: f32| {
                super::layout_word_rows(
                    ui.painter(),
                    "tracking",
                    font.clone(),
                    egui::Color32::WHITE,
                    4000.0,
                    1.0,
                    1.0,
                    height,
                )
            };
            let natural = laid(1.0);
            let natural_ink = natural.words[0].0.rows[0].visuals.mesh_bounds;
            let natural_advance = natural.words[0].0.rows[0].row.glyphs[0].advance_width;
            for height in [0.3f32, 3.0] {
                let rows = laid(height);
                let ink = rows.words[0].0.rows[0].visuals.mesh_bounds;
                assert!(
                    (ink.height() / natural_ink.height() - height).abs() < 0.02,
                    "ink height at {height} is {}, expected {}x the natural {}",
                    ink.height(),
                    height,
                    natural_ink.height()
                );
                assert!(
                    (ink.width() - natural_ink.width()).abs() < 0.01,
                    "ink width moved at height {height}: {} vs {}",
                    ink.width(),
                    natural_ink.width()
                );
                let advance = rows.words[0].0.rows[0].row.glyphs[0].advance_width;
                assert!(
                    (advance - natural_advance).abs() < 0.01,
                    "glyph advance moved at height {height}: {advance} vs {natural_advance}"
                );
                assert!(
                    (rows.row_widths[0] - natural.row_widths[0]).abs() < 0.01,
                    "line width moved at height {height}"
                );
                assert!(
                    (rows.height - natural.height).abs() < 0.01,
                    "line box height moved at height {height}: {} vs {}",
                    rows.height,
                    natural.height
                );
                assert!(
                    (rows.ungrown_height - natural.ungrown_height).abs() < 0.01,
                    "ungrown height moved at height {height}"
                );
            }
            let clamped = laid(99.0);
            let clamped_ink = clamped.words[0].0.rows[0].visuals.mesh_bounds;
            assert!(
                (clamped_ink.height() / natural_ink.height() - 3.0).abs() < 0.02,
                "an out-of-range height was not clamped to 3.0"
            );
        })
        .textures_delta
        .clear();
    }

    /// Both character controls reach English glyphs only, at the
    /// `char_spaced` seam: in a mixed Latin, CJK and kana run at
    /// spacing and height 2.0, the Latin glyphs double their advances
    /// and stretch their ink, while the CJK and kana glyphs keep
    /// their natural advance and ink height. At 1.0 both, the galley
    /// comes back untouched.
    #[test]
    fn char_controls_scale_latin_glyphs_only() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let font = crate::theme::bold(32.0);
            let laid =
                ui.painter()
                    .layout_no_wrap("Aa漢あ".to_string(), font, egui::Color32::WHITE);
            assert!(std::sync::Arc::ptr_eq(
                &laid,
                &super::char_spaced(laid.clone(), 1.0, 1.0)
            ));
            let spaced = super::char_spaced(laid.clone(), 2.0, 2.0);
            let advance = |galley: &std::sync::Arc<egui::Galley>, chr: char| {
                galley.rows[0]
                    .row
                    .glyphs
                    .iter()
                    .find(|glyph| glyph.chr == chr)
                    .unwrap_or_else(|| panic!("no glyph for {chr:?}"))
                    .advance_width
            };
            let ink_height = |galley: &std::sync::Arc<egui::Galley>, chr: char| {
                let row = &galley.rows[0].row;
                let position = row
                    .glyphs
                    .iter()
                    .position(|glyph| glyph.chr == chr)
                    .unwrap_or_else(|| panic!("no glyph for {chr:?}"));
                let start = row.glyphs[position].first_vertex as usize;
                let end = row
                    .glyphs
                    .get(position + 1)
                    .map_or(row.visuals.mesh.vertices.len(), |next| {
                        next.first_vertex as usize
                    });
                let mut top = f32::INFINITY;
                let mut bottom = f32::NEG_INFINITY;
                for vertex in &row.visuals.mesh.vertices[start..end] {
                    top = top.min(vertex.pos.y);
                    bottom = bottom.max(vertex.pos.y);
                }
                bottom - top
            };
            for chr in ['A', 'a'] {
                let natural_advance = advance(&laid, chr);
                let scaled_advance = advance(&spaced, chr);
                assert!(
                    (scaled_advance - 2.0 * natural_advance).abs() < 0.01,
                    "{chr:?} advance at spacing 2.0 is {scaled_advance}, expected {}",
                    2.0 * natural_advance
                );
                let natural_ink = ink_height(&laid, chr);
                let scaled_ink = ink_height(&spaced, chr);
                assert!(
                    natural_ink > 0.0 && (scaled_ink / natural_ink - 2.0).abs() < 0.02,
                    "{chr:?} ink height at height 2.0 is {scaled_ink}, expected 2x {natural_ink}"
                );
            }
            for chr in ['漢', 'あ'] {
                let natural_advance = advance(&laid, chr);
                let scaled_advance = advance(&spaced, chr);
                assert!(
                    (scaled_advance - natural_advance).abs() < 0.01,
                    "{chr:?} advance moved to {scaled_advance} from {natural_advance}"
                );
                let natural_ink = ink_height(&laid, chr);
                let scaled_ink = ink_height(&spaced, chr);
                assert!(
                    natural_ink > 0.0 && (scaled_ink - natural_ink).abs() < 0.01,
                    "{chr:?} ink height moved to {scaled_ink} from {natural_ink}"
                );
            }
        })
        .textures_delta
        .clear();
    }

    /// Frame-stepping harness for the centred stack swap: drives the
    /// live `centred_stack` entry point across the line0 -> line1 swap
    /// at 50ms steps and records per-line glyph tops, heights and
    /// painted alpha. Runs the default range (no lines before) and the
    /// [2, 3] range (two before, three after), the one that shows lines
    /// above the active line. Scaling must be paint-only (neighbour
    /// pitch identical at every frame); the swap must glide through
    /// intermediate frames moving up only; and the outgoing line must
    /// keep a painted, fading presence as the bonus line instead of
    /// vanishing at the swap.
    #[test]
    fn centred_swap_moves_up_once_with_frozen_neighbour_pitch() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, RichText};
        use crate::paths::AppDirs;

        fn frames_for(before: u32, after: u32) -> Vec<(u32, Vec<(usize, f32, f32, u8)>)> {
            let root = std::env::temp_dir().join(format!(
                "spotifast-swap-harness-{}-{before}-{after}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let waker = crate::backend::Waker::default();
            let mut app = App::new(
                &waker,
                AppDirs {
                    config: root.join("config"),
                    state: root.join("state"),
                    cache: root.join("cache"),
                },
                crate::settings::Settings::default(),
                AppOptions {
                    media_controls: false,
                    restore_sign_in: false,
                    tray: false,
                    autostart: false,
                },
            );
            app.reveal_theme_changes = false;
            app.settings.lyrics_lines_before = before;
            app.settings.lyrics_lines_after = after;
            let rows: Vec<TimedRow> = ["zero alpha", "one beta", "two gamma", "three delta"]
                .iter()
                .enumerate()
                .map(|(index, text)| {
                    TimedRow::Text(ComposedLine {
                        main: RichText::plain(text.to_string()),
                        stacked: None,
                        below: None,
                        at_ms: Some(index as u32 * 3000),
                        end_at_ms: None,
                    })
                })
                .collect();
            let colours = RowColours {
                active: egui::Color32::WHITE,
                quiet: egui::Color32::GRAY,
                next_up: egui::Color32::LIGHT_GRAY,
            };
            let font_size = 32.0f32;
            let content =
                egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(900.0, 600.0));
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let mut frames: Vec<(u32, Vec<(usize, f32, f32, u8)>)> = Vec::new();
            for position in (1500u32..=3600).step_by(50) {
                let active = crate::lyrics_view::active_line_index(&rows, position).unwrap_or(0);
                let lead_ms = crate::lyrics_view::next_up_lead_ms(1.0);
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280.0, 800.0),
                        )),
                        time: Some(f64::from(position) / 1000.0),
                        ..Default::default()
                    },
                    |ui| {
                        let is_next_up = |index: usize| {
                            crate::lyrics_view::next_up_armed(
                                &rows, active, position, lead_ms, false,
                            ) == Some(index)
                        };
                        super::centred_stack(
                            &mut app,
                            ui,
                            &crate::theme::Palette::dark(),
                            content,
                            "harness",
                            "spotify:track:harness",
                            &rows,
                            active,
                            position,
                            font_size,
                            &colours,
                            egui::Align::Center,
                            false,
                            &is_next_up,
                            0.25,
                        );
                    },
                );
                output.textures_delta.clear();
                // Per line: min glyph top, glyph-cell height range and
                // the strongest painted alpha (0-255).
                let names = ["zero", "one", "two", "three"];
                fn collect(
                    shape: &egui::epaint::Shape,
                    names: &[&str],
                    per_line: &mut Vec<(usize, f32, f32, u8)>,
                ) {
                    match shape {
                        egui::Shape::Text(text) => {
                            let Some(index) = names
                                .iter()
                                .position(|name| text.galley.job.text.contains(name))
                            else {
                                return;
                            };
                            let mut alpha =
                                text.override_text_color.unwrap_or(text.fallback_color).a();
                            let mut lo = f32::INFINITY;
                            let mut hi = f32::NEG_INFINITY;
                            for placed in &text.galley.rows {
                                for vertex in &placed.row.visuals.mesh.vertices {
                                    alpha = alpha.max(vertex.color.a());
                                }
                                for glyph in &placed.row.glyphs {
                                    let top = text.pos.y + placed.pos.y + glyph.pos.y;
                                    let bottom = top + glyph.size().y;
                                    lo = lo.min(top);
                                    hi = hi.max(bottom);
                                }
                            }
                            if !lo.is_finite() {
                                return;
                            }
                            match per_line.iter_mut().find(|(i, _, _, _)| *i == index) {
                                Some((_, old_lo, old_hi, old_alpha)) => {
                                    *old_lo = old_lo.min(lo);
                                    *old_hi = old_hi.max(hi);
                                    *old_alpha = (*old_alpha).max(alpha);
                                }
                                None => per_line.push((index, lo, hi, alpha)),
                            }
                        }
                        egui::Shape::Vec(inner) => {
                            for shape in inner {
                                collect(shape, names, per_line);
                            }
                        }
                        _ => {}
                    }
                }
                let mut bounds: Vec<(usize, f32, f32, u8)> = Vec::new();
                for clipped in &output.shapes {
                    collect(&clipped.shape, &names, &mut bounds);
                }
                let summary: Vec<(usize, f32, f32, u8)> = bounds
                    .into_iter()
                    .map(|(index, lo, hi, alpha)| (index, lo, hi - lo, alpha))
                    .collect();
                frames.push((position, summary));
            }
            frames
        }

        let top_at = |frames: &[(u32, Vec<(usize, f32, f32, u8)>)], position: u32, line: usize| {
            frames
                .iter()
                .find(|(pos, _)| *pos == position)
                .and_then(|(_, lines)| lines.iter().find(|(i, _, _, _)| *i == line))
                .map(|(_, top, _, _)| *top)
        };
        let alpha_at =
            |frames: &[(u32, Vec<(usize, f32, f32, u8)>)], position: u32, line: usize| {
                frames
                    .iter()
                    .find(|(pos, _)| *pos == position)
                    .and_then(|(_, lines)| lines.iter().find(|(i, _, _, _)| *i == line))
                    .map(|(_, _, _, alpha)| *alpha)
            };
        let height_at =
            |frames: &[(u32, Vec<(usize, f32, f32, u8)>)], position: u32, line: usize| {
                frames
                    .iter()
                    .find(|(pos, _)| *pos == position)
                    .and_then(|(_, lines)| lines.iter().find(|(i, _, _, _)| *i == line))
                    .map(|(_, _, height, _)| *height)
            };

        for (before, after) in [(0u32, 2u32), (2, 3)] {
            let frames = frames_for(before, after);
            eprintln!("== range before={before} after={after} ==");
            for (position, lines) in &frames {
                eprintln!("pos {position}: {lines:?}");
            }
            // Neighbour pitch (line0->line1 and line1->line2 tops) must
            // be constant at every frame: scaling never moves neighbours.
            // (Glyph tops are pixel-rounded by egui layout, hence the
            // sub-pixel tolerance.)
            let mut pitches: Vec<(&str, Vec<f32>)> = vec![("L0->L1", Vec::new())];
            if after == 3 {
                pitches.push(("L1->L2", Vec::new()));
            }
            for (_, lines) in &frames {
                let top = |line: usize| {
                    lines
                        .iter()
                        .find(|(i, _, _, _)| *i == line)
                        .map(|(_, top, _, _)| *top)
                };
                if let (Some(t0), Some(t1)) = (top(0), top(1)) {
                    pitches[0].1.push(t1 - t0);
                }
                if after == 3
                    && let (Some(t1), Some(t2)) = (top(1), top(2))
                {
                    pitches[1].1.push(t2 - t1);
                }
            }
            for (name, values) in &pitches {
                let lo = values.iter().copied().fold(f32::INFINITY, f32::min);
                let hi = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                assert!(
                    hi - lo < 1.0,
                    "range [{before}, {after}] pitch {name} drifted {}px across the swap (min {lo}, max {hi})",
                    hi - lo
                );
                assert!(
                    (40.0..=50.0).contains(&lo),
                    "range [{before}, {after}] pitch {name} sanity range: min {lo}"
                );
            }
            // The stack only ever moves up (the active line's top never
            // goes back down once the swap starts).
            let mut previous_top: Option<f32> = None;
            for (position, lines) in &frames {
                if let Some((_, top, _, _)) = lines.iter().find(|(i, _, _, _)| *i == 1) {
                    if let Some(previous) = previous_top {
                        assert!(
                            *top <= previous + 0.01,
                            "range [{before}, {after}] stack moved DOWN at {position}ms: {previous} -> {top}"
                        );
                    }
                    previous_top = Some(*top);
                }
            }
            // The swap is a glide, not a snap: the new active line keeps
            // its pre-swap painted place on the swap frame, then travels
            // through intermediate positions over the following frames.
            let before_swap = top_at(&frames, 2950, 1).expect("line 1 before the swap");
            let at_swap = top_at(&frames, 3000, 1).expect("line 1 at the swap");
            assert!(
                (at_swap - before_swap).abs() < 1.0,
                "range [{before}, {after}] the swap jumped instead of starting in place: {before_swap} -> {at_swap}"
            );
            let mut glide_positions: Vec<f32> = (3000u32..=3350)
                .step_by(50)
                .filter_map(|position| top_at(&frames, position, 1))
                .collect();
            glide_positions.dedup_by(|a, b| (*a - *b).abs() < 0.05);
            assert!(
                glide_positions.len() >= 3,
                "range [{before}, {after}] no glide: line 1 has only {} distinct positions through the swap ({glide_positions:?})",
                glide_positions.len()
            );
            assert!(
                glide_positions
                    .windows(2)
                    .all(|pair| pair[1] <= pair[0] + 0.01),
                "range [{before}, {after}] glide not monotonic: {glide_positions:?}"
            );
            let settled = top_at(&frames, 3550, 1).expect("line 1 settled");
            assert!(
                before_swap - settled > 20.0,
                "range [{before}, {after}] the stack barely moved through the swap: {before_swap} -> {settled}"
            );
            // With no lines before, the line that was active leaves the
            // visible range: it stays painted as the bonus line and fades
            // out over the same swap instead of vanishing. (With lines
            // before it remains in range and stays fully painted.)
            let outgoing_before = alpha_at(&frames, 2950, 0).expect("line 0 before the swap");
            let outgoing_at_swap = alpha_at(&frames, 3000, 0).expect("line 0 at the swap");
            assert!(
                outgoing_before > 200 && outgoing_at_swap > 180,
                "range [{before}, {after}] outgoing line vanished at the swap: {outgoing_before} -> {outgoing_at_swap}"
            );
            if before == 0 {
                let outgoing_after = alpha_at(&frames, 3550, 0);
                assert!(
                    outgoing_after.unwrap_or(0) < 40,
                    "range [{before}, {after}] outgoing line did not fade out: {outgoing_after:?}"
                );
                // The line entering the range at the bottom fades in.
                let entering = alpha_at(&frames, 3050, 3).expect("line 3 just entered");
                assert!(
                    entering < 80,
                    "range [{before}, {after}] entering line popped in at alpha {entering}"
                );
            }
            // The next line really does pre-scale (paint-only): its glyph
            // height at 2900ms exceeds its height at 1500ms.
            assert!(
                height_at(&frames, 2900, 1).unwrap_or(0.0)
                    > height_at(&frames, 1500, 1).unwrap_or(0.0),
                "range [{before}, {after}] next line did not pre-scale before the swap"
            );
        }
    }

    /// A growing line re-places its words every frame by fractions of a
    /// pixel. epaint rounds a text shape's origin to the physical pixel grid
    /// when it tessellates, so painting each word at its plain position turned
    /// that growth into whole-pixel steps: the words stalled, then jumped up
    /// to two pixels in one frame, and their spacing repeated itself for
    /// frames at a time. The paint now keeps the rounded-off fraction on the
    /// finished shape, so every frame of the growth moves every word, and
    /// the settled line keeps painting at its ideal place by translation
    /// alone (toggling back to the grid at rest stepped every row by its
    /// remainder at the swap — see `centred_stack`).
    ///
    /// Frame-stepping harness at the user's interface zoom (1.1, so a physical
    /// pixel is 0.909 points), 60 frames a second across the swap.
    #[test]
    fn a_growing_line_moves_its_words_in_sub_pixel_steps() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, RichText};
        use crate::paths::AppDirs;
        /// One frame's growing row: each word's painted left edge and its
        /// after-tessellation transform, and the row's painted ink height.
        struct Snapshot {
            words: Vec<(String, f32, egui::emath::TSTransform)>,
            ink: f32,
        }
        let root =
            std::env::temp_dir().join(format!("spotifast-grow-harness-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        let rows: Vec<TimedRow> = [
            "zero alpha",
            "wider line of words that grows",
            "two gamma",
            "three delta",
        ]
        .iter()
        .enumerate()
        .map(|(index, text)| {
            TimedRow::Text(ComposedLine {
                main: RichText::plain(text.to_string()),
                stacked: None,
                below: None,
                at_ms: Some(index as u32 * 3000),
                end_at_ms: None,
            })
        })
        .collect();
        let colours = RowColours {
            active: egui::Color32::WHITE,
            quiet: egui::Color32::GRAY,
            next_up: egui::Color32::LIGHT_GRAY,
        };
        let content = egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(900.0, 600.0));
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.set_pixels_per_point(1.1);
        // The zoom takes effect inside the frame, so keep the value asked for.
        let ppp = 1.1f32;
        let mut frames: Vec<Snapshot> = Vec::new();
        let steps = 60u32;
        let (start_ms, end_ms) = (2900u32, 3600u32);
        for frame in 0..=((end_ms - start_ms) * steps / 1000) {
            let position = start_ms + frame * 1000 / steps;
            let active = crate::lyrics_view::active_line_index(&rows, position).unwrap_or(0);
            let lead_ms = crate::lyrics_view::next_up_lead_ms(1.0);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    time: Some(f64::from(position) / 1000.0),
                    ..Default::default()
                },
                |ui| {
                    let is_next_up = |index: usize| {
                        crate::lyrics_view::next_up_armed(&rows, active, position, lead_ms, false)
                            == Some(index)
                    };
                    super::centred_stack(
                        &mut app,
                        ui,
                        &crate::theme::Palette::dark(),
                        content,
                        "grow",
                        "spotify:track:grow",
                        &rows,
                        active,
                        position,
                        32.0,
                        &colours,
                        egui::Align::Center,
                        false,
                        &is_next_up,
                        0.25,
                    );
                },
            );
            output.textures_delta.clear();
            let mut snapshot = Snapshot {
                words: Vec::new(),
                ink: 0.0,
            };
            fn collect(
                shape: &egui::epaint::Shape,
                transform: egui::emath::TSTransform,
                snapshot: &mut Snapshot,
                ink: &mut Option<(f32, f32)>,
            ) {
                match shape {
                    egui::Shape::Text(text) => {
                        let name = text.galley.job.text.as_str();
                        if name == "wider" || name == "grows" {
                            snapshot
                                .words
                                .push((name.to_string(), text.pos.x, transform));
                        }
                        if name == "wider" || name == "line" || name == "grows" {
                            for placed in &text.galley.rows {
                                for vertex in &placed.row.visuals.mesh.vertices {
                                    let y = placed.pos.y + vertex.pos.y;
                                    let (lo, hi) = ink.get_or_insert((y, y));
                                    *lo = lo.min(y);
                                    *hi = hi.max(y);
                                }
                            }
                        }
                    }
                    egui::Shape::Vec(inner) => {
                        for shape in inner {
                            collect(shape, transform, snapshot, ink);
                        }
                    }
                    _ => {}
                }
            }
            let mut ink = None;
            for clipped in &output.shapes {
                collect(
                    &clipped.shape,
                    clipped.transform_after_tessellation,
                    &mut snapshot,
                    &mut ink,
                );
            }
            if let Some((lo, hi)) = ink {
                snapshot.ink = hi - lo;
            }
            frames.push(snapshot);
        }
        // A word's position as epaint shows it: the shape's origin snapped to
        // the pixel grid, then the after-tessellation transform.
        let painted_x = |frame: &Snapshot, word: &str| -> Option<f32> {
            frame
                .words
                .iter()
                .find(|(name, _, _)| name == word)
                .map(|(_, x, transform)| {
                    let snapped = egui::Pos2::new(
                        egui::emath::GuiRounding::round_to_pixels(*x, ppp),
                        egui::emath::GuiRounding::round_to_pixels(0.0, ppp),
                    );
                    (*transform * snapped).x
                })
        };
        let mut spacing: Vec<f32> = Vec::new();
        let mut heights: Vec<f32> = Vec::new();
        for frame in &frames {
            let (Some(wider), Some(grows)) = (painted_x(frame, "wider"), painted_x(frame, "grows"))
            else {
                continue;
            };
            spacing.push(grows - wider);
            heights.push(frame.ink);
        }
        assert!(spacing.len() > 30, "the harness must see the row grow");
        // The growth runs while the painted ink height changes: on every such
        // frame the words must move too.
        let mut stalls = 0usize;
        let mut steps: Vec<f32> = Vec::new();
        for index in 1..spacing.len() {
            let height_moved = (heights[index] - heights[index - 1]).abs() > 1e-4;
            let spacing_moved = (spacing[index] - spacing[index - 1]).abs() > 1e-4;
            if spacing_moved {
                steps.push((spacing[index] - spacing[index - 1]).abs());
            }
            if height_moved && !spacing_moved {
                stalls += 1;
            }
        }
        assert_eq!(
            stalls, 0,
            "the growing line held its words still for {stalls} frame(s): the pixel grid ate the sub-pixel step"
        );
        let mut distinct = spacing.clone();
        distinct.sort_by(|a, b| a.partial_cmp(b).unwrap());
        distinct.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
        assert!(
            distinct.len() >= 20,
            "the growing line's spacing took only {} distinct values: it steps, it does not slide",
            distinct.len()
        );
        let max_step = steps.iter().copied().fold(0.0f32, f32::max);
        assert!(
            max_step <= 1.6,
            "one frame moved the words {max_step:.3}px (a snapped grid jump is up to 1.8px here)"
        );
        // Growing a line only ever widens the gap between its words: a
        // backward step is the grid rounding one word behind its neighbour.
        let mut backward = 0.0f32;
        for index in 1..spacing.len() {
            backward = backward.max(spacing[index - 1] - spacing[index]);
        }
        assert!(
            backward < 1e-3,
            "the growing line's word spacing moved backwards by {backward:.3}px"
        );
        // For the record: what the same frames would look like if each word
        // were left on the pixel grid (the old paint): rounded-off steps that
        // repeat for frames at a time.
        let grid_spacing: Vec<f32> = frames
            .iter()
            .filter_map(|frame| {
                let (a, b) = (
                    frame.words.iter().find(|(w, _, _)| w == "wider")?,
                    frame.words.iter().find(|(w, _, _)| w == "grows")?,
                );
                let ideal = |(_, x, transform): &(String, f32, egui::emath::TSTransform)| {
                    egui::emath::GuiRounding::round_to_pixels(
                        (*transform * egui::pos2(*x, 0.0)).x,
                        ppp,
                    )
                };
                Some(ideal(b) - ideal(a))
            })
            .collect();
        let mut grid_stalls = 0usize;
        let mut grid_distinct = grid_spacing.clone();
        for index in 1..grid_spacing.len() {
            if (heights[index] - heights[index - 1]).abs() > 1e-4
                && (grid_spacing[index] - grid_spacing[index - 1]).abs() < 1e-4
            {
                grid_stalls += 1;
            }
        }
        grid_distinct.sort_by(|a, b| a.partial_cmp(b).unwrap());
        grid_distinct.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
        let mut grid_backward = 0.0f32;
        for index in 1..grid_spacing.len() {
            grid_backward = grid_backward.max(grid_spacing[index - 1] - grid_spacing[index]);
        }
        let grid_max_step = (1..grid_spacing.len())
            .map(|index| (grid_spacing[index] - grid_spacing[index - 1]).abs())
            .fold(0.0f32, f32::max);
        eprintln!(
            "growing line: painted {} distinct, {stalls} stalls, max step {max_step:.3}; \
             on the pixel grid alone {} distinct, {grid_stalls} stalls, max step {grid_max_step:.3}, \
             backwards {grid_backward:.3}",
            distinct.len(),
            grid_distinct.len()
        );
        // The ramp of painted ink height is finely graded, not a few integer
        // pixel sizes.
        let mut distinct_heights = heights.clone();
        distinct_heights.sort_by(|a, b| a.partial_cmp(b).unwrap());
        distinct_heights.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
        assert!(
            distinct_heights.len() >= 18,
            "the line's painted height took only {} distinct values",
            distinct_heights.len()
        );
        let max_height_step = heights
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_height_step <= 0.12,
            "one frame grew the line {max_height_step:.3}px: the ramp is stepped"
        );
        eprintln!(
            "growing line ink: {} distinct heights, max frame step {max_height_step:.3}px",
            distinct_heights.len()
        );
        // At rest the line paints at its ideal position: the snapped
        // origin shifted back by translation only (never a scale, and
        // never more than half a pixel from the grid it snapped to).
        let settled = frames.last().expect("the harness ran");
        for (_, x, transform) in &settled.words {
            assert_eq!(
                transform.scaling, 1.0,
                "a settled word must paint by translation only"
            );
            let painted = (*transform * egui::pos2(*x, 0.0)).x;
            let grid = egui::emath::GuiRounding::round_to_pixels(*x, ppp);
            assert!(
                (painted - grid).abs() <= 0.5 / ppp + 1e-3,
                "a settled word paints within half a pixel of the grid: {painted} vs {grid}"
            );
        }
    }

    /// Sliding-window frame harness through the live `timed_rows` entry
    /// (the one `render_body` paints), over a ten-line song under the
    /// app's own row construction (leading pause row, then
    /// `process_pause_lines`), so the [2, 3] window really slides
    /// mid-song: the line4 -> line5 swap at 15s drops a line out of
    /// the visible range and re-anchors every window-relative top —
    /// the path the four-line harness above cannot reach, because
    /// its window never slides. Painted ink tops come from the
    /// tessellation mesh plus the shape's after-tessellation
    /// transform (what is actually drawn), at 50ms steps and the
    /// user's 1.1 zoom: no persistent line may step down between
    /// consecutive frames (growth moves an ink top by hundredths of
    /// a pixel per frame, hence the tolerance), the swap frame must
    /// be continuous, the new active line must glide up through
    /// intermediate positions, and the outgoing line must fade as
    /// the bonus line instead of vanishing.
    #[test]
    fn centred_stack_slides_its_window_without_a_downward_frame() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, MakePause as _, RichText};
        use crate::paths::AppDirs;

        let names: Vec<String> = (0..10).map(|index| format!("word{index}word")).collect();
        /// (line, painted ink top, strongest painted alpha) per frame.
        type Frame = Vec<(usize, f32, u8)>;

        fn frames_for(
            names: &[String],
            before: u32,
            after: u32,
            swap_line: usize,
        ) -> Vec<(u32, Frame)> {
            let root = std::env::temp_dir().join(format!(
                "spotifast-slide-harness-{}-{before}-{after}-{swap_line}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let waker = crate::backend::Waker::default();
            let mut app = App::new(
                &waker,
                AppDirs {
                    config: root.join("config"),
                    state: root.join("state"),
                    cache: root.join("cache"),
                },
                crate::settings::Settings::default(),
                AppOptions {
                    media_controls: false,
                    restore_sign_in: false,
                    tray: false,
                    autostart: false,
                },
            );
            app.reveal_theme_changes = false;
            app.settings.lyrics_lines_before = before;
            app.settings.lyrics_lines_after = after;
            app.settings.lyrics_centred_stack = true;
            // The app's synced row construction (render_body): a
            // leading pause row over the composed lines, then
            // process_pause_lines.
            let composed: Vec<ComposedLine> = names
                .iter()
                .enumerate()
                .map(|(index, text)| ComposedLine {
                    main: RichText::plain(text.clone()),
                    stacked: None,
                    below: None,
                    at_ms: Some(index as u32 * 3000),
                    end_at_ms: None,
                })
                .collect();
            let mut with_leading = vec![ComposedLine::pause_at(0, 0)];
            with_leading.extend(composed);
            let composed_rows = crate::lyrics_view::process_pause_lines(&with_leading);
            let colours = RowColours {
                active: egui::Color32::WHITE,
                quiet: egui::Color32::GRAY,
                next_up: egui::Color32::LIGHT_GRAY,
            };
            let viewport =
                egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 800.0));
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            ctx.set_pixels_per_point(1.1);
            let swap_ms = swap_line as u32 * 3000;
            let mut frames: Vec<(u32, Frame)> = Vec::new();
            for position in (swap_ms - 1500..=swap_ms + 1600).step_by(50) {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(viewport),
                        time: Some(f64::from(position) / 1000.0),
                        ..Default::default()
                    },
                    |ui| {
                        // Built fresh per frame, as render_body builds it.
                        let rows: Vec<TimedRow> =
                            composed_rows.iter().cloned().map(TimedRow::Text).collect();
                        super::timed_rows(
                            &mut app,
                            ui,
                            &crate::theme::Palette::dark(),
                            viewport,
                            "slide-harness",
                            "spotify:track:slide",
                            rows,
                            position,
                            32.0,
                            &colours,
                            false,
                            true,
                        );
                    },
                );
                output.textures_delta.clear();
                fn collect(
                    shape: &egui::Shape,
                    transform: egui::emath::TSTransform,
                    names: &[String],
                    per_line: &mut Frame,
                ) {
                    let egui::Shape::Text(text) = shape else {
                        if let egui::Shape::Vec(inner) = shape {
                            for shape in inner {
                                collect(shape, transform, names, per_line);
                            }
                        }
                        return;
                    };
                    let Some(index) = names.iter().position(|name| text.galley.job.text == *name)
                    else {
                        return;
                    };
                    let mut lo = f32::INFINITY;
                    let mut alpha = text.override_text_color.unwrap_or(text.fallback_color).a();
                    for placed in &text.galley.rows {
                        for vertex in &placed.row.visuals.mesh.vertices {
                            // Painter opacity arrives as the shape's
                            // opacity factor at tessellation time.
                            let effective = (f32::from(vertex.color.a()) * text.opacity_factor)
                                .round()
                                .clamp(0.0, 255.0)
                                as u8;
                            alpha = alpha.max(effective);
                            let painted = transform
                                * (text.pos + placed.pos.to_vec2() + vertex.pos.to_vec2());
                            lo = lo.min(painted.y);
                        }
                    }
                    if !lo.is_finite() {
                        return;
                    }
                    match per_line.iter_mut().find(|(i, _, _)| *i == index) {
                        Some((_, old_lo, old_alpha)) => {
                            *old_lo = old_lo.min(lo);
                            *old_alpha = (*old_alpha).max(alpha);
                        }
                        None => per_line.push((index, lo, alpha)),
                    }
                }
                let mut bounds: Frame = Vec::new();
                for clipped in &output.shapes {
                    collect(
                        &clipped.shape,
                        clipped.transform_after_tessellation,
                        names,
                        &mut bounds,
                    );
                }
                bounds.sort_by_key(|(index, _, _)| *index);
                frames.push((position, bounds));
            }
            app.backend.shutdown();
            frames
        }

        let top_at = |frames: &[(u32, Frame)], position: u32, line: usize| {
            frames
                .iter()
                .find(|(pos, _)| *pos == position)
                .and_then(|(_, lines)| lines.iter().find(|(i, _, _)| *i == line))
                .map(|(_, top, _)| *top)
        };
        let alpha_at = |frames: &[(u32, Frame)], position: u32, line: usize| {
            frames
                .iter()
                .find(|(pos, _)| *pos == position)
                .and_then(|(_, lines)| lines.iter().find(|(i, _, _)| *i == line))
                .map(|(_, _, alpha)| *alpha)
        };

        // (before, after, swap line, leaving line, entering line)
        for (before, after, swap_line, leaving, entering) in
            [(0u32, 2u32, 0usize, 0usize, 3usize), (2, 3, 4, 2, 8)]
        {
            let frames = frames_for(&names, before, after, swap_line + 1);
            let swap_ms = (swap_line + 1) as u32 * 3000;
            eprintln!("== slide range [{before}, {after}] swap at {swap_ms}ms ==");
            for (position, lines) in &frames {
                eprintln!("pos {position}: {lines:?}");
            }
            // No persistent line steps down (or jumps at all) between
            // consecutive frames, across the whole approach, the
            // next-up window and the swap.
            let mut d7_max_down = 0.0f32;
            for pair in frames.windows(2) {
                let (prev_pos, prev) = &pair[0];
                let (pos, lines) = &pair[1];
                for (index, top, _) in lines {
                    let Some((_, prev_top, _)) = prev.iter().find(|(i, _, _)| i == index) else {
                        continue;
                    };
                    let step_down = top - prev_top;
                    // D7 window: the last 350ms before the swap,
                    // while the next-line timer reads 0.3s down to
                    // 0.0s — the window the user reported a jump in.
                    if *pos >= swap_ms - 350 && *pos <= swap_ms {
                        d7_max_down = d7_max_down.max(step_down);
                    }
                    assert!(
                        step_down <= 0.15,
                        "range [{before}, {after}] line {index} moved DOWN {step_down:.2}px \
                         between {prev_pos}ms and {pos}ms ({prev_top:.2} -> {top:.2}); \
                         frames: {:?}",
                        frames
                            .iter()
                            .map(|(p, l)| (
                                p,
                                l.iter()
                                    .find(|(i, _, _)| i == index)
                                    .map(|(_, t, _)| (*t).round() as i32)
                            ))
                            .collect::<Vec<_>>()
                    );
                }
            }
            assert!(
                d7_max_down <= 0.15,
                "D7 range [{before}, {after}]: a line stepped down {d7_max_down:.2}px \
                 in the last 0.35s before the swap (timer reading 0.3s to 0.0s)"
            );
            // The swap frame itself is continuous for every line
            // painted on both sides of it.
            let before_swap = frames
                .iter()
                .find(|(pos, _)| *pos == swap_ms - 50)
                .map(|(_, lines)| lines.clone())
                .expect("frame before the swap");
            let at_swap = frames
                .iter()
                .find(|(pos, _)| *pos == swap_ms)
                .map(|(_, lines)| lines.clone())
                .expect("frame at the swap");
            for (index, top, _) in &at_swap {
                let Some((_, prev_top, _)) = before_swap.iter().find(|(i, _, _)| i == index) else {
                    continue;
                };
                assert!(
                    (top - prev_top).abs() < 1.0,
                    "range [{before}, {after}] line {index} jumped at the swap: {prev_top:.2} -> {top:.2}"
                );
            }
            // The new active line glides up through intermediate
            // positions and settles well above its pre-swap place.
            let new_active = swap_line + 1;
            let pre =
                top_at(&frames, swap_ms - 50, new_active).expect("new active line before the swap");
            let settled =
                top_at(&frames, swap_ms + 1500, new_active).expect("new active line settled");
            assert!(
                pre - settled > 20.0,
                "range [{before}, {after}] the stack barely moved through the swap: {pre:.2} -> {settled:.2}"
            );
            let mut glide: Vec<f32> = (swap_ms..=swap_ms + 600)
                .step_by(50)
                .filter_map(|position| top_at(&frames, position, new_active))
                .collect();
            glide.dedup_by(|a, b| (*a - *b).abs() < 0.05);
            assert!(
                glide.len() >= 4,
                "range [{before}, {after}] no glide: line {new_active} took only {} positions through the swap ({glide:?})",
                glide.len()
            );
            // Neighbour pitch below the new active line never drifts:
            // scaling a line cannot move its neighbour.
            let mut pitch_lo = f32::INFINITY;
            let mut pitch_hi = f32::NEG_INFINITY;
            for (_, lines) in &frames {
                let top = |line: usize| {
                    lines
                        .iter()
                        .find(|(i, _, _)| *i == line)
                        .map(|(_, top, _)| *top)
                };
                if let (Some(a), Some(b)) = (top(new_active), top(new_active + 1)) {
                    pitch_lo = pitch_lo.min(b - a);
                    pitch_hi = pitch_hi.max(b - a);
                }
            }
            assert!(
                pitch_hi - pitch_lo < 1.0,
                "range [{before}, {after}] pitch below the new active line drifted {:.2}px ({pitch_lo:.2}..{pitch_hi:.2})",
                pitch_hi - pitch_lo
            );
            // The outgoing line fades as the bonus line instead of
            // vanishing at the swap; the entering line fades in.
            let out_before =
                alpha_at(&frames, swap_ms - 50, leaving).expect("outgoing line before the swap");
            let out_at = alpha_at(&frames, swap_ms, leaving)
                .expect("outgoing line still painted at the swap (bonus line)");
            assert!(
                out_before > 200 && out_at > 180,
                "range [{before}, {after}] outgoing line {leaving} vanished at the swap: {out_before} -> {out_at}"
            );
            let out_after = alpha_at(&frames, swap_ms + 1500, leaving).unwrap_or(0);
            assert!(
                out_after < 40,
                "range [{before}, {after}] outgoing line {leaving} did not fade out: alpha {out_after}"
            );
            let entering_alpha = alpha_at(&frames, swap_ms + 100, entering)
                .expect("entering line painted just after the swap");
            assert!(
                entering_alpha < 120,
                "range [{before}, {after}] entering line {entering} popped in at alpha {entering_alpha}"
            );
        }
    }

    /// Regression: a ComboBox dropdown inside a fastframe popover menu
    /// must not close the popover. The popover's outside-click check
    /// only sees its own overlay registry, so the egui popup layer
    /// read as outside; the menu now stays open while its dropdown
    /// popup is up (open, pick and afterwards).
    #[test]
    fn a_dropdown_inside_a_popover_menu_does_not_close_it() {
        use std::cell::RefCell;
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let palette = crate::theme::Palette::dark();
        let options: Vec<(String, String)> = vec![
            ("Alpha".to_string(), "a".to_string()),
            ("Beta".to_string(), "b".to_string()),
        ];
        let picked: RefCell<Option<String>> = RefCell::new(None);
        let mut pass = 0u64;
        let mut frame = |events: Vec<egui::Event>| {
            pass += 1;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    time: Some(pass as f64 * 0.1),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let trigger = ui.button("Open menu");
                    let got = fastframe_ui::Menu::new()
                        .id(egui::Id::unique("test-popover-menu"))
                        .close_on_click_outside(!super::dropdown_popup_was_open(ui.ctx()))
                        .placement(fastframe_ui::PopoverPlacement::TopEnd)
                        .show(&trigger, |menu| {
                            let menu_ui = menu.ui();
                            menu_ui.set_width(240.0);
                            super::panel_popup_dropdown(
                                menu_ui,
                                &palette,
                                "test-popover-dropdown",
                                "Current",
                                &options,
                                "a",
                                150.0,
                            )
                        });
                    *picked.borrow_mut() = got.flatten();
                },
            );
            output.textures_delta.clear();
            output
        };
        fn text_centre(output: &egui::FullOutput, wanted: &str) -> Option<egui::Pos2> {
            fn find(shape: &egui::epaint::Shape, wanted: &str) -> Option<egui::Pos2> {
                match shape {
                    egui::Shape::Text(text) if text.galley.job.text.contains(wanted) => {
                        Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                    }
                    egui::Shape::Vec(inner) => inner.iter().find_map(|shape| find(shape, wanted)),
                    _ => None,
                }
            }
            output
                .shapes
                .iter()
                .find_map(|clipped| find(&clipped.shape, wanted))
        }
        let click = |pos: egui::Pos2| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        // Open the popover menu.
        let layout = frame(vec![]);
        let trigger = text_centre(&layout, "Open menu").expect("menu trigger painted");
        let _ = frame(click(trigger));
        let opened = frame(vec![]);
        let button = text_centre(&opened, "Current").expect("popover open with dropdown button");
        // Open the dropdown popup: the popover must stay open.
        let _ = frame(click(button));
        let popup = frame(vec![]);
        assert!(
            text_centre(&popup, "Current").is_some(),
            "popover closed when its dropdown opened"
        );
        let beta = text_centre(&popup, "Beta").expect("dropdown option painted");
        // Pick the option: selection applies and the popover stays open.
        let _ = frame(click(beta));
        assert_eq!(picked.borrow().as_deref(), Some("b"));
        let after = frame(vec![]);
        assert!(
            text_centre(&after, "Current").is_some(),
            "popover closed after picking a dropdown option"
        );
    }

    /// Changing track drops the previous track's per-line animation
    /// entries from egui's temp map instead of leaving four per line there
    /// for the rest of the session.
    #[test]
    fn a_track_change_drops_the_previous_tracks_animation_state() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, RichText};
        use crate::paths::AppDirs;
        let root = std::env::temp_dir().join(format!("spotifast-track-ids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        let rows: Vec<TimedRow> = (0..8)
            .map(|index| {
                TimedRow::Text(ComposedLine {
                    main: RichText::plain(format!("line {index}")),
                    stacked: None,
                    below: None,
                    at_ms: Some(index as u32 * 3000),
                    end_at_ms: None,
                })
            })
            .collect();
        let colours = RowColours {
            active: egui::Color32::WHITE,
            quiet: egui::Color32::GRAY,
            next_up: egui::Color32::LIGHT_GRAY,
        };
        let content = egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(900.0, 600.0));
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut frame = 0u32;
        let mut paint = |uri: &str, active: usize| {
            frame += 1;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    time: Some(f64::from(frame) * 0.05),
                    ..Default::default()
                },
                |ui| {
                    super::centred_stack(
                        &mut app,
                        ui,
                        &crate::theme::Palette::dark(),
                        content,
                        "track-ids-test",
                        uri,
                        &rows,
                        active,
                        active as u32 * 3000,
                        32.0,
                        &colours,
                        egui::Align::Center,
                        false,
                        &|_| false,
                        0.25,
                    );
                },
            );
            output.textures_delta.clear();
        };
        for _ in 0..3 {
            paint("spotify:track:first", 0);
        }
        let after_first = ctx.data(|data| data.count::<super::TimedAnimation>());
        for _ in 0..3 {
            paint("spotify:track:second", 4);
        }
        let after_second = ctx.data(|data| data.count::<super::TimedAnimation>());
        assert!(after_first <= 16, "first track grew to {after_first}");
        assert!(
            after_second <= 16,
            "the previous track's animation state accumulated: {after_second} entries"
        );
        app.backend.shutdown();
    }

    /// The stack's animation state is per mode: switching between Synced
    /// and Karaoke mid-song must not feed the other mode's row tops into
    /// the re-anchor compensation (a single wrong jump).
    #[test]
    fn the_stack_animation_state_is_per_mode() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, RichText};
        use crate::paths::AppDirs;
        let root = std::env::temp_dir().join(format!("spotifast-mode-ids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        let rows: Vec<TimedRow> = (0..8)
            .map(|index| {
                TimedRow::Text(ComposedLine {
                    main: RichText::plain(format!("line {index}")),
                    stacked: None,
                    below: None,
                    at_ms: Some(index as u32 * 3000),
                    end_at_ms: None,
                })
            })
            .collect();
        let colours = RowColours {
            active: egui::Color32::WHITE,
            quiet: egui::Color32::GRAY,
            next_up: egui::Color32::LIGHT_GRAY,
        };
        let content = egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(900.0, 600.0));
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut paint = |karaoke: bool, active: usize, time: f64| -> f32 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    super::centred_stack(
                        &mut app,
                        ui,
                        &crate::theme::Palette::dark(),
                        content,
                        "mode-test",
                        "spotify:track:mode-test",
                        &rows,
                        active,
                        active as u32 * 3000,
                        32.0,
                        &colours,
                        egui::Align::Center,
                        karaoke,
                        &|_| false,
                        0.25,
                    );
                },
            );
            output.textures_delta.clear();
            let needle = format!("{active}");
            let mut top = None;
            fn collect(shape: &egui::epaint::Shape, needle: &str, top: &mut Option<f32>) {
                match shape {
                    egui::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                        for placed in &text.galley.rows {
                            for glyph in &placed.row.glyphs {
                                let y = text.pos.y + placed.pos.y + glyph.pos.y;
                                *top = Some(top.map_or(y, |held: f32| held.min(y)));
                            }
                        }
                    }
                    egui::Shape::Vec(inner) => {
                        for shape in inner {
                            collect(shape, needle, top);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                collect(&clipped.shape, &needle, &mut top);
            }
            top.expect("active line painted")
        };
        // Settle the synced stack at its first line.
        for frame in 0..4 {
            paint(false, 0, f64::from(frame) * 0.05);
        }
        // The karaoke stack, same track, far away: with mode-keyed ids it
        // starts already centred instead of gliding in from the synced
        // stack's frame.
        let first = paint(true, 5, 0.2);
        let mut settled = first;
        for frame in 0..4 {
            settled = paint(true, 5, 0.25 + f64::from(frame) * 0.05);
        }
        assert!(
            (first - settled).abs() < 1.0,
            "the karaoke stack started from the synced frame: {first} -> {settled}"
        );
        app.backend.shutdown();
    }

    /// The scrolling list shapes each row once and reuses it while nothing
    /// that affects the layout changes.
    #[test]
    fn the_scrolling_list_reuses_its_laid_out_rows() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, RichText};
        use crate::paths::AppDirs;
        let root =
            std::env::temp_dir().join(format!("spotifast-scroll-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        let rows: Vec<TimedRow> = (0..8)
            .map(|index| {
                TimedRow::Text(ComposedLine {
                    main: RichText::plain(format!("line {index}")),
                    stacked: None,
                    below: None,
                    at_ms: Some(index as u32 * 3000),
                    end_at_ms: None,
                })
            })
            .collect();
        let colours = RowColours {
            active: egui::Color32::WHITE,
            quiet: egui::Color32::GRAY,
            next_up: egui::Color32::LIGHT_GRAY,
        };
        let content = egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(900.0, 600.0));
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut counts = Vec::new();
        for frame in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    time: Some(f64::from(frame) * 0.05),
                    ..Default::default()
                },
                |ui| {
                    super::scrolling_list(
                        &mut app,
                        ui,
                        &crate::theme::Palette::dark(),
                        content,
                        "scroll-cache",
                        "spotify:track:scroll-cache",
                        &rows,
                        2,
                        3000,
                        32.0,
                        &colours,
                        egui::Align::Center,
                        false,
                        &|_| false,
                        true,
                    );
                },
            );
            output.textures_delta.clear();
            counts.push(super::ROW_LAYOUTS.with(|count| count.replace(0)));
        }
        eprintln!("row layouts per frame: {counts:?}");
        assert!(counts[0] > 0, "nothing was laid out at all: {counts:?}");
        assert_eq!(counts[1], 0, "the second frame re-shaped rows: {counts:?}");
        assert_eq!(counts[2], 0, "the third frame re-shaped rows: {counts:?}");
        app.backend.shutdown();
    }

    /// A ruby conversion attached as the stacked row paints its readings:
    /// the old path laid the stacked row out as plain text and dropped
    /// them, so Furigana showed only the base line twice.
    #[test]
    fn a_stacked_ruby_conversion_paints_its_readings() {
        use crate::lyrics_view::{ComposedLine, RichText, RubySeg};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 400.0),
                )),
                ..Default::default()
            },
            |ui| {
                let line = ComposedLine {
                    main: RichText::plain("日本語の歌"),
                    stacked: Some(RichText::Ruby(vec![
                        RubySeg {
                            text: "日本語".to_string(),
                            reading: Some("にほんご".to_string()),
                        },
                        RubySeg {
                            text: "の歌".to_string(),
                            reading: None,
                        },
                    ])),
                    below: None,
                    at_ms: Some(0),
                    end_at_ms: None,
                };
                let content =
                    egui::Rect::from_min_size(egui::pos2(100.0, 150.0), egui::vec2(700.0, 120.0));
                let visual = super::layout_text_row(
                    ui.painter(),
                    &line,
                    content.width(),
                    32.0,
                    1.0,
                    egui::Color32::WHITE,
                    egui::Color32::GRAY,
                    egui::Color32::GRAY,
                    1.0,
                    1.0,
                    1.0,
                );
                super::paint_row(
                    ui.painter(),
                    &visual,
                    content,
                    content.top(),
                    egui::Align::Center,
                    None,
                    egui::Color32::WHITE,
                    super::Placement::Snapped,
                );
            },
        );
        output.textures_delta.clear();
        fn collect(shape: &egui::epaint::Shape, texts: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => texts.push(text.galley.job.text.clone()),
                egui::Shape::Vec(inner) => {
                    for shape in inner {
                        collect(shape, texts);
                    }
                }
                _ => {}
            }
        }
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut texts);
        }
        assert!(
            texts.iter().any(|text| text.contains("にほんご")),
            "the stacked reading was not painted: {texts:?}"
        );
    }

    /// Ruby readings belong to the wrapped row that holds their segment:
    /// the second row's reading starts at that row's own edge, not offset
    /// by the width of the first row.
    #[test]
    fn wrapped_ruby_readings_stay_with_their_own_row() {
        use crate::lyrics_view::RubySeg;
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let segments = vec![
                RubySeg {
                    text: "日本語の長い行です".to_string(),
                    reading: Some("にほんご".to_string()),
                },
                RubySeg {
                    text: "もう一つの長い行です".to_string(),
                    reading: Some("もうひとつ".to_string()),
                },
            ];
            let rows = super::layout_ruby_rows(
                ui.painter(),
                &segments,
                &crate::theme::bold(32.0),
                &crate::theme::regular(14.4),
                egui::Color32::WHITE,
                120.0,
                1.0,
                1.0,
                1.0,
            );
            assert!(
                rows.row_widths.len() >= 2,
                "did not wrap: {:?}",
                rows.row_widths
            );
            let rows_with_readings: Vec<usize> = rows.ruby.iter().map(|(row, ..)| *row).collect();
            assert!(
                rows_with_readings.len() >= 2,
                "not every segment kept a reading: {rows_with_readings:?} over {:?}",
                rows.row_widths
            );
            assert!(
                rows_with_readings.iter().any(|row| *row > 0),
                "the second segment's reading did not move to a later row"
            );
            for (row, offset, seg_width, _) in &rows.ruby {
                let row_width = rows.row_widths[*row];
                assert!(
                    *offset >= 0.0 && offset + seg_width <= row_width + 0.5,
                    "reading on row {row} at {offset}..{} outside the row's {row_width}px",
                    offset + seg_width
                );
            }
            assert!(rows.ruby_heights.iter().any(|height| *height > 0.0));
        });
        output.textures_delta.clear();
    }

    /// A sentence with no spaces in it (a Japanese lyric, a long URL)
    /// cannot rely on word wrapping: it is cut at character boundaries so
    /// every drawn row stays inside the lyric column, at the default and
    /// at an extreme character spacing.
    #[test]
    fn an_unbroken_sentence_wraps_inside_the_column() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let column = 300.0f32;
            let font = crate::theme::bold(32.0);
            let latin =
                "Loremipsumdolorsitametconsecteturadipiscingelitseddoeiusmodtempor".repeat(2);
            for spacing in [1.0f32, 3.0] {
                let rows = super::layout_word_rows(
                    ui.painter(),
                    &latin,
                    font.clone(),
                    egui::Color32::WHITE,
                    column,
                    1.0,
                    spacing,
                    1.0,
                );
                assert!(
                    rows.row_widths.len() > 1,
                    "the unbroken sentence did not wrap at spacing {spacing}"
                );
                for width in &rows.row_widths {
                    assert!(
                        *width <= column + 0.5,
                        "row {width}px past the {column}px column at spacing {spacing}"
                    );
                }
            }
            let japanese = "君の名前を呼んでいる声が聞こえる".repeat(4);
            let rows = super::layout_word_rows(
                ui.painter(),
                &japanese,
                font,
                egui::Color32::WHITE,
                column,
                1.0,
                1.0,
                1.0,
            );
            assert!(
                rows.row_widths.len() > 1,
                "the Japanese sentence did not wrap"
            );
            for width in &rows.row_widths {
                assert!(*width <= column + 0.5, "row {width}px past the column");
            }
        });
        output.textures_delta.clear();
    }

    /// Painted bounds stay inside the column for a long English line and
    /// a spaceless Japanese sentence at every alignment, at narrow and
    /// wide columns, quiet and grown: a grown line lays out wrapped at
    /// width*scale, so without the paint fit cap its full rows paint
    /// past the column's left edge under right alignment (the reported
    /// clipping into the sidebar).
    #[test]
    fn long_lines_paint_inside_the_column_at_every_alignment_and_growth() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let english = "Streetlights blinking down the river road through every little town where the river bends and the willow trees are standing in the water";
        let japanese = "\u{541b}\u{306e}\u{540d}\u{524d}\u{3092}\u{547c}\u{3093}\u{3067}\u{3044}\u{308b}\u{58f0}\u{304c}\u{805e}\u{3053}\u{3048}\u{308b}\u{305f}\u{3073}\u{306b}\u{80f8}\u{306e}\u{5965}\u{3067}\u{4f55}\u{304b}\u{304c}\u{9707}\u{3048}\u{3066}\u{6b62}\u{307e}\u{3089}\u{306a}\u{304f}\u{306a}\u{308b}\u{3088}\u{3046}\u{306a}\u{6c17}\u{304c}\u{3057}\u{3066}\u{306a}\u{3089}\u{306a}\u{3044}";
        for width in [260.0f32, 700.0] {
            for text in [english, japanese] {
                for scale in [1.0f32, ACTIVE_GROWTH] {
                    for alignment in [egui::Align::Min, egui::Align::Center, egui::Align::Max] {
                        let content = egui::Rect::from_min_size(
                            egui::pos2(100.0, 20.0),
                            egui::vec2(width, 400.0),
                        );
                        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                            let rows = super::layout_word_rows(
                                ui.painter(),
                                text,
                                crate::theme::bold(32.0),
                                egui::Color32::WHITE,
                                width,
                                scale,
                                1.0,
                                1.0,
                            );
                            assert!(
                                rows.row_widths.len() > 1,
                                "line did not wrap at width {width}: {:?}",
                                rows.row_widths
                            );
                            super::paint_word_rows(
                                ui.painter(),
                                &rows.words,
                                &[],
                                &rows.row_widths,
                                &rows.ruby,
                                &rows.ruby_heights,
                                content,
                                content.top(),
                                alignment,
                                false,
                                None,
                                egui::Color32::WHITE,
                                super::Placement::Snapped,
                            );
                        });
                        output.textures_delta.clear();
                        fn collect(shape: &egui::epaint::Shape, spans: &mut Vec<egui::Rect>) {
                            match shape {
                                egui::Shape::Text(text) => {
                                    spans.push(text.galley.rect.translate(text.pos.to_vec2()));
                                }
                                egui::Shape::Vec(inner) => {
                                    for shape in inner {
                                        collect(shape, spans);
                                    }
                                }
                                _ => {}
                            }
                        }
                        let mut spans = Vec::new();
                        for clipped in &output.shapes {
                            collect(&clipped.shape, &mut spans);
                        }
                        assert!(
                            !spans.is_empty(),
                            "nothing painted at width {width}, scale {scale}, {alignment:?}"
                        );
                        for span in &spans {
                            assert!(
                                span.left() >= content.left() - 2.0
                                    && span.right() <= content.right() + 2.0,
                                "painted row {span:?} outside column {content:?} \
                                 at width {width}, scale {scale}, {alignment:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A karaoke word wider than the column is cut into pieces that wrap,
    /// and every piece keeps its provider word index; dropping empty words
    /// from the layout no longer shifts the wipe's colour by one.
    #[test]
    fn karaoke_words_split_without_losing_their_timing_index() {
        use crate::lyrics::{KaraokeLine, KaraokeWord};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let line = KaraokeLine {
                at_ms: 0,
                end_at_ms: Some(4000),
                words: vec![
                    KaraokeWord {
                        text: "first ".to_string(),
                        duration_ms: 1000,
                    },
                    KaraokeWord {
                        text: "".to_string(),
                        duration_ms: 1000,
                    },
                    KaraokeWord {
                        text: "Supercalifragilisticexpialidociousandsomemoreletters".to_string(),
                        duration_ms: 1000,
                    },
                ],
                ..KaraokeLine::default()
            };
            let rows = super::layout_karaoke_row(
                ui.painter(),
                &line,
                None,
                200.0,
                32.0,
                1.0,
                egui::Color32::GRAY,
                1.0,
                1.0,
                1.0,
            );
            assert!(rows.word_row_widths.len() > 2, "the long word did not wrap");
            for width in &rows.word_row_widths {
                assert!(*width <= 200.5, "row {width}px past the column");
            }
            assert!(
                rows.word_indices.iter().all(|index| *index != 1),
                "an empty word was laid out: {:?}",
                rows.word_indices
            );
            assert!(
                rows.word_indices.contains(&2),
                "the long word lost its provider index: {:?}",
                rows.word_indices
            );
            assert_eq!(rows.word_indices[0], 0);
        });
        output.textures_delta.clear();
    }

    /// A tempo change while a transition runs (the track-tempo override)
    /// must not jump the animated value: the value is continuous, only
    /// its rate changes. With the override off again, a fresh transition
    /// runs exactly like one on a view that never had an override.
    #[test]
    fn a_tempo_change_mid_transition_never_jumps_the_animation() {
        fn step(ctx: &egui::Context, id: egui::Id, time: f64, target: f32, seconds: f32) -> f32 {
            let mut value = 0.0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ui| value = super::animated_value(ui.ctx(), id, target, seconds),
            );
            output.textures_delta.clear();
            value
        }
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let id = egui::Id::unique("tempo-continuity");
        step(&ctx, id, 0.0, 0.0, 0.40); // seed the quiet value
        // Frame 4 is 0.25s in: the period drops from 0.40s to 0.10s for
        // three frames, then returns.
        let mut values: Vec<f32> = Vec::new();
        for frame in 0..16 {
            let seconds = if (4..7).contains(&frame) { 0.10 } else { 0.40 };
            values.push(step(&ctx, id, 0.05 + f64::from(frame) * 0.05, 1.0, seconds));
        }
        eprintln!("frames through the tempo change: {values:?}");
        for (index, pair) in values.windows(2).enumerate() {
            assert!(
                pair[1] >= pair[0] - 1e-4,
                "value went backwards at frame {index}: {pair:?}"
            );
        }
        // egui's own value animation would re-measure 0.30s against the
        // new 0.10s and snap to 1.0 here; ours keeps the displayed value
        // and only changes speed.
        assert!(
            values[4] < 0.85,
            "the tempo change jumped the value to {}: {values:?}",
            values[4]
        );

        // The next transition, at the normal period, must run exactly as
        // it would on a view that never saw an override.
        let control = egui::Context::default();
        crate::theme::install(&control);
        let control_id = egui::Id::unique("tempo-continuity");
        step(&control, control_id, 0.0, 0.0, 0.40);
        for frame in 0..16 {
            step(
                &control,
                control_id,
                0.05 + f64::from(frame) * 0.05,
                1.0,
                0.40,
            );
        }
        let mut after = Vec::new();
        let mut fresh = Vec::new();
        for frame in 0..9 {
            let time = 1.0 + f64::from(frame) * 0.05;
            after.push(step(&ctx, id, time, 0.0, 0.40));
            fresh.push(step(&control, control_id, time, 0.0, 0.40));
        }
        for (frame, (left, right)) in after.iter().zip(fresh.iter()).enumerate() {
            assert!(
                (left - right).abs() < 1e-4,
                "after the override was turned off, frame {frame} ran at {left} instead of {right}: {after:?} vs {fresh:?}"
            );
        }
    }

    /// A line growing into the sung line keeps its layout at every growth
    /// step: same breaks, same line count, height scaling linearly — the
    /// transition can never rewrap or snap a line count mid-flight.
    #[test]
    fn a_growing_line_never_rewraps() {
        use crate::lyrics_view::{ComposedLine, RichText};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let line = ComposedLine {
                main: RichText::plain(
                    "Streetlights blinking down the river road \
                     every window holding someone's evening",
                ),
                stacked: None,
                below: None,
                at_ms: Some(0),
                end_at_ms: None,
            };
            let mut previous: Option<(usize, f32)> = None;
            let mut ungrown_first: Option<f32> = None;
            for grown in [1.0f32, 1.03, 1.05, 1.07, ACTIVE_GROWTH] {
                let visual = super::layout_text_row(
                    ui.painter(),
                    &line,
                    300.0,
                    32.0,
                    grown,
                    egui::Color32::WHITE,
                    egui::Color32::WHITE,
                    egui::Color32::WHITE,
                    1.0,
                    1.0,
                    1.0,
                );
                let rows = visual.word_row_widths.len();
                assert!(rows >= 2, "the sample line wraps at this width");
                // Ungrown height (the slot source) is identical at
                // every growth step: scaling cannot move neighbours.
                match ungrown_first {
                    None => ungrown_first = Some(visual.ungrown_height),
                    Some(first) => assert!(
                        (visual.ungrown_height - first).abs() < 0.01,
                        "ungrown height moved at grown {grown}: {} vs {first}",
                        visual.ungrown_height
                    ),
                }
                if let Some((prev_rows, prev_unit)) = previous {
                    assert_eq!(rows, prev_rows, "line count changed at grown {grown}");
                    let unit = visual.main_height / grown;
                    assert!(
                        (unit - prev_unit).abs() < 1.0,
                        "height not linear in growth at {grown}: {unit} vs {prev_unit}"
                    );
                }
                previous = Some((rows, visual.main_height / grown));
            }
        })
        .textures_delta
        .clear();
    }

    /// The blurred backdrop covers its whole rect: its two triangles must
    /// meet along a diagonal, which needs the corners in perimeter order.
    /// In column order (left top, right top, left bottom, right bottom)
    /// the same indices leave the triangle from the rect's centre to its
    /// right corners uncovered, showing the panel fill there instead.
    #[test]
    fn the_backdrop_image_covers_its_whole_rect() {
        let rect = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1000.0));
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.2), egui::pos2(1.0, 0.8));
        let shape = shaded_image(
            egui::TextureId::default(),
            rect,
            uv,
            [egui::Color32::WHITE, egui::Color32::BLACK],
        );
        let egui::Shape::Mesh(mesh) = shape else {
            panic!("the backdrop is one mesh");
        };
        fn inside(point: egui::Pos2, a: egui::Pos2, b: egui::Pos2, c: egui::Pos2) -> bool {
            let sign = |p: egui::Pos2, q: egui::Pos2, r: egui::Pos2| {
                (p.x - r.x) * (q.y - r.y) - (q.x - r.x) * (p.y - r.y)
            };
            let d = [sign(point, a, b), sign(point, b, c), sign(point, c, a)];
            !(d.iter().any(|d| *d < -1e-3) && d.iter().any(|d| *d > 1e-3))
        }
        let covered = |point: egui::Pos2| {
            mesh.indices.chunks_exact(3).any(|triangle| {
                let [a, b, c] = [triangle[0], triangle[1], triangle[2]]
                    .map(|index| mesh.vertices[index as usize].pos);
                inside(point, a, b, c)
            })
        };
        for step in 1..20 {
            for other in 1..20 {
                let point = egui::pos2(
                    rect.width() * step as f32 / 20.0,
                    rect.height() * other as f32 / 20.0,
                );
                assert!(covered(point), "uncovered at {point}");
            }
        }
        // The right edge's middle, which column order left uncovered.
        assert!(covered(egui::pos2(1800.0, 500.0)));
    }

    /// A lyric line laid out at `size` points.
    fn line(ui: &egui::Ui, size: f32) -> std::sync::Arc<egui::Galley> {
        line_of(ui, "Words of a song", size)
    }

    /// `text` as a lyric line laid out at `size` points.
    fn line_of(ui: &egui::Ui, text: &str, size: f32) -> std::sync::Arc<egui::Galley> {
        crate::bidi::layout(
            ui.painter(),
            text,
            crate::theme::bold(size),
            egui::Color32::WHITE,
            f32::INFINITY,
            usize::MAX,
            None,
        )
    }

    /// What the font atlas holds after a pass that draws `pass`.
    fn atlas_after(ctx: &egui::Context, pass: impl Fn(&egui::Ui)) -> egui::ColorImage {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| pass(ui));
        output.textures_delta.clear();
        ctx.fonts(|fonts| fonts.image())
    }

    /// A scaled line takes the room of its size and is made of the letters
    /// already in the font atlas, where a line laid out at a size of its own
    /// adds its letters to it.
    #[test]
    fn a_scaled_line_adds_no_letters_to_the_font_atlas() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let before = atlas_after(&ctx, |ui| {
            let _galley = line(ui, 30.0);
        });
        let after = atlas_after(&ctx, |ui| {
            let size = line(ui, 30.0).size();
            for step in 1..=20 {
                let scale = 1.0 + 0.15 * step as f32 / 20.0;
                let grown = super::scaled(line(ui, 30.0), scale).size();
                assert!((grown.x - size.x * scale).abs() < 0.01, "step {step}");
                assert!((grown.y - size.y * scale).abs() < 0.01, "step {step}");
            }
        });
        assert!(before == after, "a scaled line added letters");
        let resized = atlas_after(&ctx, |ui| {
            let _galley = line(ui, 32.0);
        });
        assert!(after != resized, "a size of its own adds its letters");
    }

    /// Whether every letter `galley` draws has its middle inside the span
    /// its glyph says it takes.
    fn letters_in_place(galley: &egui::Galley) -> bool {
        galley.rows.iter().all(|placed| {
            let row = &placed.row;
            row.glyphs.iter().all(|glyph| {
                if glyph.uv_rect.is_nothing() {
                    return true;
                }
                let first = glyph.first_vertex as usize;
                let quad = &row.visuals.mesh.vertices[first..first + 4];
                let middle = quad.iter().map(|vertex| vertex.pos.x).sum::<f32>() / 4.0;
                (glyph.pos.x..=glyph.max_x()).contains(&middle)
            })
        })
    }

    /// A scaled line's glyphs say where its letters now are. An emoji's
    /// picture is painted from its glyph, so on a growing line it would
    /// otherwise stay where the emoji was laid out, off its place by more
    /// the further along the line is.
    #[test]
    fn a_scaled_line_keeps_each_glyph_under_its_letter() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        ctx.run_ui(egui::RawInput::default(), |_| {})
            .textures_delta
            .clear();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let text = "Words of a song that goes on \u{1F600} and on";
            let laid_out = line_of(ui, text, 30.0);
            assert!(letters_in_place(&laid_out), "as laid out");
            for scale in [0.935, 1.05, 1.075] {
                let scaled = super::scaled(laid_out.clone(), scale);
                assert!(letters_in_place(&scaled), "scaled by {scale}");
            }
        });
        output.textures_delta.clear();
    }

    /// Every lyrics list (centred stack and scrolling alike) slots rows
    /// by the one rule: rows grow with their sub-lines, accounted tops
    /// never overlap, and a nominal line is font + 4.
    #[test]
    fn centred_rows_account_for_sub_lines_without_overlapping() {
        let font = 32.0;
        let heights: Vec<f32> = [36.0, 80.0, 36.0, 120.0]
            .iter()
            .map(|content| line_slot_height(*content, font))
            .collect();
        let tops = accounted_row_tops(&heights);
        for (index, top) in tops.iter().enumerate().skip(1) {
            assert!(
                *top >= tops[index - 1] + heights[index - 1] - 1e-4,
                "row {index} overlaps the row above"
            );
        }
        // A nominal line is at least font + 4, and a taller row is its
        // content + 4: the same slot in the centred stack and the
        // scrolling list.
        assert_eq!(line_slot_height(10.0, font), font + 4.0);
        assert_eq!(line_slot_height(80.0, font), 84.0);
        // Line spacing moves the shared pitch by its delta from the
        // 27pt default in both behaviours (compact pitch is built from
        // the same line_pitch the scrolling list's flow amounts to):
        // identical at min/default/max, and unchanged at the default.
        assert_eq!(line_spacing_delta(27.0), 0.0);
        assert_eq!(line_spacing_delta(8.0), -19.0);
        assert_eq!(line_spacing_delta(64.0), 37.0);
        for spacing in [8.0f32, 27.0, 64.0] {
            assert_eq!(
                line_pitch(41.0, 6.0, spacing),
                47.0 + line_spacing_delta(spacing)
            );
        }
        // (Growth-frozen slots are proven against real layouts in
        // `a_growing_line_never_rewraps` and the swap harness: slot
        // heights come from ungrown_height, identical at every grown
        // step by construction.)
    }

    /// Side margins follow the reference breakpoints and never eat the
    /// whole width.
    #[test]
    fn content_margins_follow_the_reference_breakpoints() {
        assert_eq!(content_margin(900.0), 100.0);
        assert_eq!(content_margin(1100.0), 150.0);
        assert_eq!(content_margin(1400.0), 200.0);
        assert!(content_margin(120.0) < 60.0);
        // The box extends further left (80% of the breakpoint margin)
        // and its right edge, timer included, sits further right
        // (30% of the margin plus the user's 20px, floor 74px
        // including those 20px): wider than the old full-left /
        // 62%-right split at every width.
        for (width, left, right) in [
            (900.0, 80.0, 74.0),
            (1100.0, 120.0, 74.0),
            (1400.0, 160.0, 80.0),
        ] {
            let got_left = content_left_margin(width);
            assert!(
                (got_left - left).abs() < 0.01,
                "left margin at {width}: {got_left}"
            );
            assert!(got_left < content_margin(width));
            let got = content_right_margin(width);
            assert!((got - right).abs() < 0.01, "right margin at {width}: {got}");
            assert!(got < got_left, "margins invert at {width}");
        }
        // Even at a tiny viewport the extra 20px never inverts the
        // margins: the right margin stays capped by the left.
        assert!(content_right_margin(120.0) <= content_left_margin(120.0));
    }

    /// Pause dots anchor to the lyric line's own alignment geometry over
    /// their true fixed width, with centres that never move as dots light.
    #[test]
    fn pause_dots_anchor_to_the_line_geometry() {
        use super::{aligned_x, pause_dot_centre_x, pause_dots_width};
        let content = egui::Rect::from_min_max(egui::pos2(100.0, 0.0), egui::pos2(900.0, 600.0));
        let font = 32.0;
        // Right-aligned: the block's right edge is the content's right edge.
        let right_x = aligned_x(content, pause_dots_width(font), egui::Align::Max);
        assert_eq!(right_x + pause_dots_width(font), content.right());
        // Centred: the block is centred on the content centre.
        let centre_x = aligned_x(content, pause_dots_width(font), egui::Align::Center);
        assert_eq!(centre_x + pause_dots_width(font) / 2.0, content.center().x);
        // Centres are fixed by index alone (lit state only paints bigger).
        let centres: Vec<f32> = (0..3).map(|i| pause_dot_centre_x(0.0, i, font)).collect();
        assert_eq!(centres, [16.0, 56.0, 96.0]);
        assert_eq!(centres[2] + font / 2.0, pause_dots_width(font));
    }

    /// The painted pause dots follow lyrics_alignment exactly as the text
    /// rows do: right-aligned, the last dot's box touches the content's right
    /// edge; left-aligned, the first touches its left; centred, the block is
    /// centred on the content.
    #[test]
    fn painted_pause_dots_follow_each_lyrics_alignment() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, MakePause as _, RichText};
        use crate::paths::AppDirs;
        let root =
            std::env::temp_dir().join(format!("spotifast-pause-dots-paint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        app.settings.lyrics_centred_stack = true;
        let rows: Vec<TimedRow> = vec![
            TimedRow::Text(ComposedLine {
                main: RichText::plain("before"),
                stacked: None,
                below: None,
                at_ms: Some(0),
                end_at_ms: Some(10_000),
            }),
            TimedRow::Text(ComposedLine::pause_at(10_000, 20_000)),
            TimedRow::Text(ComposedLine {
                main: RichText::plain("after"),
                stacked: None,
                below: None,
                at_ms: Some(20_000),
                end_at_ms: None,
            }),
        ];
        let colours = RowColours {
            active: egui::Color32::WHITE,
            quiet: egui::Color32::GRAY,
            next_up: egui::Color32::LIGHT_GRAY,
        };
        let font = 32.0;
        let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let content = egui::Rect::from_min_max(
            egui::pos2(
                viewport.left() + content_left_margin(viewport.width()),
                viewport.top(),
            ),
            egui::pos2(
                viewport.right() - content_right_margin(viewport.width()),
                viewport.bottom(),
            ),
        );
        let dots = |label: &str, app: &mut App, alignment: egui::Align| -> Vec<(f32, f32)> {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    time: Some(1.0),
                    ..Default::default()
                },
                |ui| {
                    super::centred_stack(
                        app,
                        ui,
                        &crate::theme::Palette::dark(),
                        content,
                        "dots-harness",
                        "spotify:track:dots",
                        &rows,
                        1,
                        15_000,
                        font,
                        &colours,
                        alignment,
                        false,
                        &|_| false,
                        0.25,
                    );
                },
            );
            output.textures_delta.clear();
            let mut circles = Vec::new();
            fn collect(shape: &egui::epaint::Shape, circles: &mut Vec<(f32, f32)>) {
                match shape {
                    egui::epaint::Shape::Circle(circle) => {
                        circles.push((circle.center.x, circle.radius));
                    }
                    egui::epaint::Shape::Vec(inner) => {
                        for shape in inner {
                            collect(shape, circles);
                        }
                    }
                    _ => {}
                }
            }
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut circles);
            }
            circles.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_eq!(circles.len(), 3, "{label}: expected three pause dots");
            circles
        };
        let right = dots("right", &mut app, egui::Align::Max);
        let left = dots("left", &mut app, egui::Align::Min);
        let centre = dots("centre", &mut app, egui::Align::Center);
        let right_edge = right[2].0 + font / 2.0;
        let left_edge = left[0].0 - font / 2.0;
        let centre_mid = (centre[0].0 + centre[2].0) / 2.0;
        assert!(
            (right_edge - content.right()).abs() < 0.5,
            "right-aligned dots end at {right_edge}, text ends at {}",
            content.right()
        );
        assert!(
            (left_edge - content.left()).abs() < 0.5,
            "left-aligned dots start at {left_edge}, text starts at {}",
            content.left()
        );
        assert!(
            (centre_mid - content.center().x).abs() < 0.5,
            "centred dots sit at {centre_mid}, text centres at {}",
            content.center().x
        );
        app.backend.shutdown();
    }

    /// The pause dots sit at the vertical centre a normal lyric line
    /// occupies in its row: evenly between the text lines above and
    /// below, with the row pitch a text line would have, not shifted by
    /// the line-height padding or the line-spacing pitch. Checked in
    /// both the centred stack and the scrolling list.
    #[test]
    fn painted_pause_dots_sit_at_a_normal_lyrics_line_centre() {
        use super::{RowColours, TimedRow};
        use crate::app::{App, AppOptions};
        use crate::lyrics_view::{ComposedLine, MakePause as _, RichText};
        use crate::paths::AppDirs;
        let root = std::env::temp_dir().join(format!(
            "spotifast-pause-dots-height-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let waker = crate::backend::Waker::default();
        let mut app = App::new(
            &waker,
            AppDirs {
                config: root.join("config"),
                state: root.join("state"),
                cache: root.join("cache"),
            },
            crate::settings::Settings::default(),
            AppOptions {
                media_controls: false,
                restore_sign_in: false,
                tray: false,
                autostart: false,
            },
        );
        app.reveal_theme_changes = false;
        app.settings.lyrics_nextline_timer = false;
        app.settings.lyrics_line_spacing = 36.0;
        app.settings.lyrics_centred_stack = true;
        app.settings.lyrics_lines_before = 2;
        app.settings.lyrics_lines_after = 2;
        let rows: Vec<TimedRow> = vec![
            TimedRow::Text(ComposedLine {
                main: RichText::plain("before"),
                stacked: None,
                below: None,
                at_ms: Some(0),
                end_at_ms: Some(10_000),
            }),
            TimedRow::Text(ComposedLine::pause_at(10_000, 20_000)),
            TimedRow::Text(ComposedLine {
                main: RichText::plain("after"),
                stacked: None,
                below: None,
                at_ms: Some(20_000),
                end_at_ms: None,
            }),
        ];
        let colours = RowColours {
            active: egui::Color32::WHITE,
            quiet: egui::Color32::GRAY,
            next_up: egui::Color32::LIGHT_GRAY,
        };
        let font = 20.0;
        let viewport = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(900.0, 600.0));
        let content = egui::Rect::from_min_max(
            egui::pos2(
                viewport.left() + content_left_margin(viewport.width()),
                viewport.top(),
            ),
            egui::pos2(
                viewport.right() - content_right_margin(viewport.width()),
                viewport.bottom(),
            ),
        );
        fn collect(
            shape: &egui::epaint::Shape,
            circles: &mut Vec<egui::Pos2>,
            texts: &mut Vec<egui::Rect>,
        ) {
            match shape {
                egui::epaint::Shape::Circle(circle) => circles.push(circle.center),
                egui::epaint::Shape::Text(text) => {
                    texts.push(text.galley.rect.translate(text.pos.to_vec2()));
                }
                egui::epaint::Shape::Vec(inner) => {
                    for shape in inner {
                        collect(shape, circles, texts);
                    }
                }
                _ => {}
            }
        }
        let check = |label: &str, scrolling: bool, app: &mut App| {
            let ctx = egui::Context::default();
            crate::theme::install(&ctx);
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(viewport),
                    time: Some(1.0),
                    ..Default::default()
                },
                |ui| {
                    let palette = crate::theme::Palette::dark();
                    if scrolling {
                        super::scrolling_list(
                            app,
                            ui,
                            &palette,
                            content,
                            "dots-height-harness",
                            "spotify:track:dots-height",
                            &rows,
                            1,
                            15_000,
                            font,
                            &colours,
                            egui::Align::Max,
                            false,
                            &|_| false,
                            true,
                        );
                    } else {
                        super::centred_stack(
                            app,
                            ui,
                            &palette,
                            content,
                            "dots-height-harness",
                            "spotify:track:dots-height",
                            &rows,
                            1,
                            15_000,
                            font,
                            &colours,
                            egui::Align::Max,
                            false,
                            &|_| false,
                            0.25,
                        );
                    }
                },
            );
            output.textures_delta.clear();
            let mut circles = Vec::new();
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut circles, &mut texts);
            }
            assert_eq!(circles.len(), 3, "{label}: expected three pause dots");
            texts.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
            assert_eq!(texts.len(), 2, "{label}: expected two text rows");
            let upper = texts[0].center().y;
            let lower = texts[1].center().y;
            let dots = circles[0].y;
            assert!(
                (circles[0].y - circles[1].y).abs() < 0.01
                    && (circles[1].y - circles[2].y).abs() < 0.01,
                "{label}: dots not on one horizontal line: {circles:?}"
            );
            let midpoint = (upper + lower) / 2.0;
            // egui 0.38 rounds painted shapes to the pixel grid, so allow
            // one point of rounding slop on each side of the centre.
            assert!(
                (dots - midpoint).abs() <= 0.5,
                "{label}: dots at y={dots}, text midpoint y={midpoint} \
                 (upper={upper}, lower={lower})"
            );
            assert!(
                ((dots - upper) - (lower - dots)).abs() <= 1.0,
                "{label}: uneven vertical gaps: upper={upper}, dots={dots}, lower={lower}"
            );
        };
        check("centred stack", false, &mut app);
        app.lyrics_line_shown = None;
        check("scrolling list", true, &mut app);
        app.backend.shutdown();
    }

    /// A pause dot eases from its threshold over the next third of
    /// the pause (the reference's `pauseDuration / 3` transition),
    /// not instantly: dark before, halfway a sixth in, lit by a third.
    #[test]
    fn pause_dots_ease_over_a_third_of_the_pause() {
        use super::pause_dot_lit_fraction;
        assert_eq!(pause_dot_lit_fraction(0.04, 0.05), 0.0);
        assert!((pause_dot_lit_fraction(0.05 + 1.0 / 6.0, 0.05) - 0.5).abs() < 1e-6);
        assert!((pause_dot_lit_fraction(0.05 + 1.0 / 3.0, 0.05) - 1.0).abs() < 1e-6);
        assert_eq!(pause_dot_lit_fraction(1.0, 0.66), 1.0);
        // The last dot starts easing at its own threshold.
        assert_eq!(pause_dot_lit_fraction(0.66, 0.66), 0.0);
    }

    /// The timers anchor by their RIGHT edge at the reference's fixed
    /// offsets past the content's right edge (`right: -58px`, and
    /// `-68px` for the pause lead), at every lyric font size.
    #[test]
    fn timer_gaps_are_the_reference_fixed_offsets() {
        assert_eq!(super::timer_gap(32.0), 58.0);
        assert_eq!(super::timer_gap(24.0), 58.0);
        assert_eq!(super::pause_timer_gap(32.0), 68.0);
        assert_eq!(super::pause_timer_gap(24.0), 68.0);
    }

    /// Karaoke words wipe by their own progress; past lines go quiet
    /// unless still focused past their end.
    #[test]
    fn karaoke_words_blend_by_their_own_progress() {
        // Before the word: quiet. Mid-word: over duration + 50ms, so
        // halfway through a 1000ms word reads 500/1050. After: lit,
        // snapping complete at the word's end.
        assert_eq!(karaoke_word_blend(500, 1000, 1000, true, None, 0), 0.0);
        let mid = karaoke_word_blend(1500, 1000, 1000, true, None, 0);
        assert!((mid - 500.0 / 1050.0).abs() < 1e-6, "mid-word {mid}");
        assert_eq!(karaoke_word_blend(2000, 1000, 1000, true, None, 0), 1.0);
        // Past its end and not focused: quiet even mid-word-progress.
        assert_eq!(
            karaoke_word_blend(4500, 1000, 1000, false, Some(4000), 0),
            0.0
        );
        // Past its end but still focused: stays lit.
        assert_eq!(
            karaoke_word_blend(4500, 1000, 1000, true, Some(4000), 0),
            1.0
        );
    }

    /// Only a timed line with somewhere to go seeks.
    #[test]
    fn only_positive_starts_seek() {
        assert_eq!(seek_target(Some(5000)), Some(5000));
        assert_eq!(seek_target(Some(0)), None);
        assert_eq!(seek_target(None), None);
    }

    /// The backdrop is one layer as dark as the three it was: the art at 180
    /// of 255, under black at 120, under a gradient to black that reached 95
    /// at the bottom. Without art the same black lies over the bare window.
    #[test]
    fn the_backdrop_is_one_layer_as_dark_as_the_three_it_was() {
        let veiled = 1.0 - 120.0 / 255.0;
        let shaded = veiled * (1.0 - 95.0 / 255.0);
        let (tint, veil) = super::backdrop_layers(Some(true));
        let art = |light: f32| (180.0 * light).round() as u8;
        assert_eq!(tint, Some([art(veiled), art(shaded)]));
        assert_eq!(tint, Some([95, 60]));
        assert_eq!(veil, None, "art that fills its picture needs no black");
        assert_eq!(super::backdrop_layers(None), (None, Some([120, 170])));
    }

    /// A cover with see-through parts shows the window through them, and
    /// only black over the whole view darkens that. So it is the art at 180
    /// under the two blacks as one, which leaves the art as dark as before.
    #[test]
    fn a_see_through_cover_keeps_the_black_over_it() {
        let (tint, veil) = super::backdrop_layers(Some(false));
        assert_eq!(tint, Some([180, 180]));
        assert_eq!(veil, Some([120, 170]));
        let under = |veil: u8| (180.0 * (1.0 - f32::from(veil) / 255.0)).round() as u8;
        let (whole, _) = super::backdrop_layers(Some(true));
        assert_eq!(whole, Some([under(120), under(170)]));
    }

    #[test]
    fn fullscreen_backdrop_prefers_small_art_with_large_art_as_fallback() {
        let small = "small".to_string();
        let large = "large".to_string();
        assert_eq!(
            preferred_backdrop_art(Some(small.clone()), Some(large.clone())),
            Some(small)
        );
        assert_eq!(
            preferred_backdrop_art(None, Some(large.clone())),
            Some(large)
        );
        assert_eq!(preferred_backdrop_art(None, None), None);
    }

    #[test]
    fn fullscreen_content_width_never_inverts_a_narrow_viewport() {
        for viewport_width in [0.0, 24.0, 47.0, 48.0, 64.0, 760.0, 2_000.0] {
            let width = super::fullscreen_content_width(viewport_width);
            assert!(width >= 0.0);
            assert!(width <= (viewport_width - 48.0).max(0.0));
        }
        assert_eq!(super::fullscreen_content_width(47.0), 0.0);
        assert_eq!(super::fullscreen_content_width(2_000.0), 960.0);
    }

    /// A white picture ends up as dark as the dimmed art, and full white
    /// words on it above WCAG's 7:1.
    #[test]
    fn white_is_dimmed_until_the_words_read_on_it() {
        let dim = super::backdrop_dim(1.0);
        let linear = |value: f32| ((value + 0.055) / 1.055).powf(2.4);
        let contrast = 1.05 / (linear(dim) + 0.05);
        assert!(contrast >= 7.0, "{contrast}");
    }

    #[test]
    fn a_dark_picture_is_dimmed_less_but_never_left_alone() {
        assert!(super::backdrop_dim(0.1) > super::backdrop_dim(1.0));
        assert!(super::backdrop_dim(0.0) <= 0.32);
    }

    /// The live path: `App::frame_ui` paints the lyrics page itself (page
    /// layout, margins, the demo's leading pause row, the settings), not
    /// `centred_stack` called directly. This records where every lyric
    /// word's glyphs actually land on the physical grid, at 60 frames a
    /// second, across a line swap, so a neighbour moving or a downward
    /// step shows up as measured pixels rather than as an internal value.
    #[cfg(feature = "demo")]
    #[test]
    fn live_lyrics_words_keep_their_place_through_a_swap() {
        use crate::app::{App, AppOptions};
        use crate::paths::AppDirs;

        /// A word's painted position on the physical grid: x, y, and
        /// its glyph-cell height (which grows with the line).
        #[derive(Clone, Copy, Debug)]
        struct Spot {
            x: f32,
            y: f32,
            h: f32,
        }

        fn painted_tops(before: u32, after: u32) -> Vec<(u32, Vec<(&'static str, Spot)>)> {
            let root = std::env::temp_dir().join(format!(
                "spotifast-live-swap-{}-{before}-{after}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            let waker = crate::backend::Waker::default();
            let mut app = App::new(
                &waker,
                AppDirs {
                    config: root.join("config"),
                    state: root.join("state"),
                    cache: root.join("cache"),
                },
                crate::settings::Settings::default(),
                AppOptions {
                    media_controls: false,
                    restore_sign_in: false,
                    tray: false,
                    autostart: false,
                },
            );
            app.reveal_theme_changes = false;
            let ctx = egui::Context::default();
            app.attach(&ctx);
            crate::demo::populate(&mut app);
            crate::demo::apply_flags(&mut app, None, Some("lyrics"));
            app.show_queue_panel = false;
            app.settings.lyrics_lines_before = before;
            app.settings.lyrics_lines_after = after;
            // The demo's own lines, timed 40s, 46.5s, 53s, 59.5s, 66s, 72.5s,
            // 79s: the swap used here is line 3 -> line 4 at 66s, so the
            // [2, 3] range really has two lines above the active one.
            let names = ["Counting", "left", "city", "map", "night"];
            let mut frames = Vec::new();
            // 1.5s of the active line's neighbour growing, then the swap,
            // then 1.5s.
            for step in 0..=(3_000u32 / 16) {
                let position = 64_500 + step * 16;
                if let Some(remote) = &mut app.remote {
                    remote.state.progress_ms = Some(position);
                    remote.state.is_playing = false;
                    remote.received_at = std::time::Instant::now();
                }
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1_280.0, 800.0),
                        )),
                        time: Some(f64::from(position) / 1000.0),
                        ..Default::default()
                    },
                    |ui| app.frame_ui(ui),
                );
                output.textures_delta.clear();
                fn collect(
                    shape: &egui::epaint::Shape,
                    transform: egui::emath::TSTransform,
                    names: &[&'static str],
                    found: &mut Vec<(&'static str, Spot)>,
                ) {
                    match shape {
                        egui::Shape::Text(text) => {
                            let Some(name) = names
                                .iter()
                                .copied()
                                .find(|name| text.galley.job.text.trim() == *name)
                            else {
                                return;
                            };
                            let mut lo = f32::INFINITY;
                            let mut hi = f32::NEG_INFINITY;
                            for placed in &text.galley.rows {
                                for glyph in &placed.row.glyphs {
                                    let y = text.pos.y + placed.pos.y + glyph.pos.y;
                                    lo = lo.min(y);
                                    hi = hi.max(y + glyph.size().y);
                                }
                            }
                            if lo.is_finite() {
                                let painted = transform * egui::pos2(text.pos.x, lo);
                                let painted_bottom = transform * egui::pos2(text.pos.x, hi);
                                let height = painted_bottom.y - painted.y;
                                match found.iter_mut().find(|(other, _)| *other == name) {
                                    Some((_, current)) => {
                                        *current = Spot {
                                            x: painted.x.min(current.x),
                                            y: painted.y.min(current.y),
                                            h: height.max(current.h),
                                        };
                                    }
                                    None => found.push((
                                        name,
                                        Spot {
                                            x: painted.x,
                                            y: painted.y,
                                            h: height,
                                        },
                                    )),
                                }
                            }
                        }
                        egui::Shape::Vec(inner) => {
                            for shape in inner {
                                collect(shape, transform, names, found);
                            }
                        }
                        _ => {}
                    }
                }
                let mut found = Vec::new();
                for clipped in &output.shapes {
                    collect(
                        &clipped.shape,
                        clipped.transform_after_tessellation,
                        &names,
                        &mut found,
                    );
                }
                frames.push((position, found));
            }
            frames
        }

        for (before, after) in [(0u32, 2u32), (2, 3)] {
            let frames = painted_tops(before, after);
            eprintln!("== live range before={before} after={after} ==");
            for (position, spots) in &frames {
                eprintln!("{position}: {spots:?}");
            }
            let at = |position: u32, name: &str| -> Option<Spot> {
                frames
                    .iter()
                    .min_by_key(|(pos, _)| (i64::from(*pos) - i64::from(position)).abs())
                    .filter(|(pos, _)| pos.abs_diff(position) <= 8)
                    .and_then(|(_, spots)| spots.iter().find(|(n, _)| *n == name))
                    .map(|(_, spot)| *spot)
            };
            // D2: while the next line grows (it pre-scales for the last
            // second before the swap), the distance between the rows around
            // it must not change by even a hundredth of a pixel. Measured
            // between two rows that are not growing, and between a growing
            // row and a quiet one (a global glide shifts both equally).
            {
                let (a, b) = ("Counting", "map");
                let mut previous: Option<f32> = None;
                for step in 0..=(1_400u32 / 16) {
                    let position = 65_000 + step * 16;
                    let (Some(first), Some(second)) = (at(position, a), at(position, b)) else {
                        continue;
                    };
                    let pitch = second.y - first.y;
                    if let Some(previous) = previous {
                        assert!(
                            (pitch - previous).abs() < 0.01,
                            "D2 range [{before}, {after}]: the {a}->{b} pitch moved {previous} -> {pitch} at {position}ms while a line grew"
                        );
                    }
                    previous = Some(pitch);
                }
            }
            // D6: the growing line's own words slide by fractions of a pixel,
            // never stalling while its ink height changes.
            // (word gap, the growing word's glyph height) per frame.
            let mut spacing: Vec<(f32, f32)> = Vec::new();
            for step in 0..=(1_100u32 / 16) {
                let position = 65_000 + step * 16;
                if let (Some(a), Some(b)) = (at(position, "left"), at(position, "city")) {
                    spacing.push((b.x - a.x, b.h));
                }
            }
            let gaps: Vec<f32> = spacing.iter().map(|(gap, _)| *gap).collect();
            let mut distinct = gaps.clone();
            distinct.sort_by(|a, b| a.partial_cmp(b).unwrap());
            distinct.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
            // A stall is a frame whose gap holds still while the
            // growing word's height is still changing. The settled
            // plateau after the growth completes (the line waits at
            // 1.05 for the swap, height constant) is not a stall.
            let stalls = spacing
                .windows(2)
                .filter(|pair| {
                    (pair[1].0 - pair[0].0).abs() < 1e-4 && (pair[1].1 - pair[0].1).abs() >= 1e-4
                })
                .count();
            let max_step = gaps
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).abs())
                .fold(0.0f32, f32::max);
            eprintln!(
                "D6 range [{before}, {after}]: {} frames, {} distinct word gaps, {stalls} stall frames, max frame step {max_step:.4}",
                spacing.len(),
                distinct.len()
            );
            assert!(
                spacing.len() > 40,
                "D6 range [{before}, {after}]: the harness must see the line grow ({} frames)",
                spacing.len()
            );
            assert!(
                distinct.len() >= 15 && stalls <= 3 && max_step < 1.0,
                "D6 range [{before}, {after}]: the growth steps ({stalls} stalled frames, {} distinct gaps, max step {max_step:.3})",
                distinct.len()
            );
            // D7: in the last half second before the swap, when the next-line
            // timer reads 0.5s down to 0.0s, nothing may jump: the glide is
            // already running and decelerating, so every frame moves the row
            // by well under a pixel.
            let mut steps: Vec<f32> = Vec::new();
            let mut previous: Option<f32> = None;
            for step in 0..=(400u32 / 16) {
                let position = 65_500 + step * 16;
                if let Some(spot) = at(position, "city") {
                    if let Some(previous) = previous {
                        steps.push((spot.y - previous).abs());
                    }
                    previous = Some(spot.y);
                }
            }
            let max_jump = steps.iter().copied().fold(0.0f32, f32::max);
            eprintln!(
                "D7 range [{before}, {after}]: largest frame step in the last 0.5s {max_jump:.3}px"
            );
            assert!(
                max_jump < 2.0,
                "D7 range [{before}, {after}]: the lyrics jumped {max_jump:.3}px in one frame just before the swap"
            );
            // D3/D4: the swap goes up only, through enough distinct frames to
            // be a glide rather than a snap, and starts where the row already
            // was painted.
            let before_swap = at(65_900, "city").map(|spot| spot.y);
            let at_swap = at(66_000, "city").map(|spot| spot.y);
            for name in ["city", "map"] {
                let mut seen: Vec<f32> = Vec::new();
                for step in 0..=(1_500u32 / 16) {
                    let position = 65_900 + step * 16;
                    if let Some(spot) = at(position, name) {
                        seen.push(spot.y);
                    }
                }
                assert!(
                    seen.windows(2).all(|pair| pair[1] <= pair[0] + 0.01),
                    "D4 range [{before}, {after}]: {name} stepped down through the swap: {seen:?}"
                );
                let mut distinct = seen.clone();
                distinct.dedup_by(|a, b| (*a - *b).abs() < 0.05);
                assert!(
                    distinct.len() >= 5,
                    "D3 range [{before}, {after}]: {name} is not a glide, {} positions: {distinct:?}",
                    distinct.len()
                );
            }
            if let (Some(before_swap), Some(at_swap)) = (before_swap, at_swap) {
                assert!(
                    (at_swap - before_swap).abs() < 1.5,
                    "D3 range [{before}, {after}]: the swap jumped {before_swap} -> {at_swap} instead of starting in place"
                );
            }
        }
    }
}
