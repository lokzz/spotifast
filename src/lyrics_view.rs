// TAG::AI generated code
//! The lyrics view's pure maths and line composition, ported behaviour for
//! behaviour from the reference implementation (`final_v4`): which line is
//! active, how pause rows consolidate, the next-up cascade and its timers,
//! the centred stack's window and offset, tempo, mode derivation, language
//! detection, and how original, translated and converted lines stack into
//! the rows the view draws. Nothing here touches egui or the app; the view
//! (`src/ui/lyrics.rs`) lays out what these helpers decide.

use std::collections::HashSet;
use std::sync::OnceLock;

use crate::lyrics::{FetchedLyrics, KaraokeLine, LyricsMode, SlotLine, is_pause_text};

/// A gap this long or longer earns a pause row: the indicator's threshold.
pub const LONG_PAUSE_THRESHOLD_MS: u32 = 8000;

/// A timed line as the cadence helpers need it: when it starts, when it
/// ends if known, and whether it is a pause (no words, band playing on).
pub trait TimedLine {
    fn start_ms(&self) -> u32;
    fn end_ms(&self) -> Option<u32>;
    fn pause(&self) -> bool;
}

/// A line that can be built as a pause row between two moments.
pub trait MakePause: Sized {
    fn pause_at(start_ms: u32, end_ms: u32) -> Self;
}

impl TimedLine for SlotLine {
    fn start_ms(&self) -> u32 {
        self.at_ms.unwrap_or(0)
    }
    fn end_ms(&self) -> Option<u32> {
        self.end_at_ms
    }
    fn pause(&self) -> bool {
        is_pause_text(&self.text)
    }
}

impl MakePause for SlotLine {
    fn pause_at(start_ms: u32, end_ms: u32) -> Self {
        SlotLine {
            at_ms: Some(start_ms),
            end_at_ms: Some(end_ms),
            text: "\u{266a}".to_string(),
            ..SlotLine::default()
        }
    }
}

impl TimedLine for KaraokeLine {
    fn start_ms(&self) -> u32 {
        self.at_ms
    }
    fn end_ms(&self) -> Option<u32> {
        self.end_at_ms
    }
    fn pause(&self) -> bool {
        is_pause_text(&self.plain_text())
    }
}

impl MakePause for KaraokeLine {
    fn pause_at(start_ms: u32, end_ms: u32) -> Self {
        KaraokeLine {
            at_ms: start_ms,
            end_at_ms: Some(end_ms),
            words: vec![crate::lyrics::KaraokeWord {
                text: "\u{266a}".to_string(),
                duration_ms: 0,
            }],
            ..KaraokeLine::default()
        }
    }
}

/// The index of the line being sung at `position_ms`: the last line that
/// has started. When a pause row and the text row after it share a start,
/// the text row wins, so the handoff lands on the words. `None` before the
/// first line (callers that always need an index pad a leading pause row,
/// as the reference does).
pub fn active_line_index<T: TimedLine>(lines: &[T], position_ms: u32) -> Option<usize> {
    if lines.is_empty() || position_ms < lines[0].start_ms() {
        return None;
    }
    let mut found = lines.partition_point(|line| line.start_ms() <= position_ms) - 1;
    while found + 1 < lines.len()
        && lines[found].start_ms() == lines[found + 1].start_ms()
        && lines[found].pause()
        && !lines[found + 1].pause()
    {
        found += 1;
    }
    Some(found)
}

/// The start of the first non-pause line after `from`, if there is one.
pub fn find_next_line_start<T: TimedLine>(lines: &[T], from: usize) -> Option<u32> {
    lines[from.saturating_add(1)..]
        .iter()
        .find(|line| !line.pause())
        .map(|line| line.start_ms())
}

/// The first non-pause line after `active`: the incoming line the timers
/// count down to.
pub fn next_line_index<T: TimedLine>(lines: &[T], active: usize) -> Option<usize> {
    (active + 1..lines.len()).find(|index| !lines[*index].pause())
}

/// Consolidates pause rows the way the reference does: consecutive pauses
/// become one row, a pause row survives only when the gap to the next real
/// line is at least [`LONG_PAUSE_THRESHOLD_MS`], and a long gap after a
/// line with a known end gains a pause row of its own. A pause at the very
/// end, with no next line to reach, is dropped.
pub fn process_pause_lines<T: TimedLine + MakePause + Clone>(lines: &[T]) -> Vec<T> {
    let mut result: Vec<T> = Vec::with_capacity(lines.len());
    for (index, line) in lines.iter().enumerate() {
        let next = lines.get(index + 1);
        if line.pause() {
            if result.last().is_some_and(|last| last.pause()) {
                continue;
            }
            if let Some(next_start) = find_next_line_start(lines, index)
                && next_start.saturating_sub(line.start_ms()) >= LONG_PAUSE_THRESHOLD_MS
            {
                result.push(line.clone());
            }
        } else {
            result.push(line.clone());
            if let (Some(end), Some(next)) = (line.end_ms(), next)
                && end > line.start_ms()
                && next.start_ms() > line.start_ms()
                && !next.pause()
                && next.start_ms().saturating_sub(end) >= LONG_PAUSE_THRESHOLD_MS
            {
                result.push(T::pause_at(end, next.start_ms()));
            }
        }
    }
    result
}

/// How long before the next line's start the next-up cascade arms, in
/// milliseconds. A stored setting arrives already clamped; this mirrors
/// the reference's fallback when the value is absent or negative.
pub fn next_up_lead_ms(seconds: f64) -> u32 {
    if !seconds.is_finite() || seconds < 0.0 {
        return 1000;
    }
    (seconds * 1000.0) as u32
}

/// The next-up line's index while its cascade is armed: inside the lead
/// window before its start. Karaoke never arms it (the word wipe carries
/// that line instead), and a zero lead disables it entirely.
pub fn next_up_armed<T: TimedLine>(
    lines: &[T],
    active: usize,
    position_ms: u32,
    lead_ms: u32,
    karaoke: bool,
) -> Option<usize> {
    if karaoke || lead_ms == 0 {
        return None;
    }
    let index = next_line_index(lines, active)?;
    let until = i64::from(lines[index].start_ms()) - i64::from(position_ms);
    (until <= i64::from(lead_ms)).then_some(index)
}

/// The timer text for a moment `target_ms` away: seconds to one decimal,
/// rounded up so any positive remainder reads at least 0.1s, clamped at
/// zero so a late frame cannot render a negative countdown.
pub fn timer_text(target_ms: u32, position_ms: u32) -> String {
    let remaining = target_ms.saturating_sub(position_ms);
    let rounded = remaining.div_ceil(100) * 100;
    format!("{}.{}s", rounded / 1000, (rounded % 1000) / 100)
}

/// The `(2.4s)` lead shown on the outgoing line while a pause row is next.
pub fn pause_before_timer_text(pause_start_ms: u32, position_ms: u32) -> String {
    format!("({})", timer_text(pause_start_ms, position_ms))
}

/// The centred stack's visible slice around `active`: the reference's
/// window maths, where pause rows ride along inside the bounds but do not
/// count toward `before`/`after`. The slice includes one padding row past
/// each end of real rows; the view hides those.
pub fn window_slice<T: TimedLine>(
    lines: &[T],
    active: usize,
    before: u32,
    after: u32,
) -> (usize, usize) {
    let target_before = before as usize + 1;
    let mut start = active.min(lines.len().saturating_sub(1));
    let mut seen_before = 0;
    while start > 0 && seen_before < target_before {
        start -= 1;
        if !lines[start].pause() {
            seen_before += 1;
        }
    }
    let target_after = after as usize + 1;
    let mut end = active.min(lines.len().saturating_sub(1));
    let mut seen_after = 0;
    while end + 1 < lines.len() && seen_after < target_after {
        end += 1;
        if !lines[end].pause() {
            seen_after += 1;
        }
    }
    (start, end + 1)
}

/// Each row's animation index relative to the active row (0), counting
/// only real lines away from it: pause rows share the index of the real
/// line they follow. The view uses the sign and distance for padding and
/// the tempo transition; the reference computes it exactly this way.
pub fn adjusted_animation_indices<T: TimedLine>(lines: &[T], active: usize) -> Vec<i32> {
    let mut indices = vec![0; lines.len()];
    let mut current = 0;
    for index in active..lines.len() {
        indices[index] = current;
        if !lines[index].pause() || index == active {
            current += 1;
        }
    }
    let mut current = -1;
    for index in (0..active).rev() {
        indices[index] = current;
        if !lines[index].pause() {
            current -= 1;
        }
    }
    indices
}

/// Row tops for rows of the given heights stacked from 0: sub-rows grow
/// their row, so every row below starts after the full height above it
/// and nothing overlaps.
pub fn accounted_row_tops(heights: &[f32]) -> Vec<f32> {
    let mut tops = Vec::with_capacity(heights.len());
    let mut top = 0.0;
    for height in heights {
        tops.push(top);
        top += *height;
    }
    tops
}

/// How far the next-up glide shifts the centred stack: a quarter of the
/// gap to the next row while the cascade is armed and glide is on.
pub fn next_up_glide(gap: f32, armed: bool, glide_on: bool) -> f32 {
    if armed && glide_on { gap * 0.25 } else { 0.0 }
}

/// The centred stack's offset: the active row's centre lands in the middle
/// of the viewport, less the next-up glide toward the incoming line.
pub fn centred_stack_offset(
    viewport_height: f32,
    active_top: f32,
    active_height: f32,
    glide: f32,
) -> f32 {
    viewport_height / 2.0 - (active_top + active_height / 2.0) - glide
}

/// The animation tempo period for a track tempo: 0.40s at 60 BPM easing to
/// 0.00s at 150, clamped to that range and rounded to two decimals. A
/// missing or broken tempo reads as the reference's 105 BPM.
pub fn tempo_period_seconds(bpm: f64) -> f64 {
    let tempo = if bpm.is_finite() && bpm > 0.0 {
        bpm.clamp(60.0, 150.0)
    } else {
        105.0
    };
    let period = 0.4 - ((tempo - 60.0) / 90.0) * 0.4;
    (period * 100.0).round() / 100.0
}

/// One centred-stack row's transition duration: its animation index (never
/// below the active row's step) times the tempo period, plus the 0.1s the
/// reference always adds.
pub fn row_transition_seconds(animation_index: i32, tempo_period: f64) -> f64 {
    (f64::from(animation_index.max(0) + 1)) * tempo_period + 0.1
}

/// Which mode is shown: an explicit choice for this track wins, then the
/// persisted lock, then the first slot any result fills (karaoke, synced,
/// unsynced). An explicit or locked mode applies even when its slot is
/// empty; the view then shows its unavailable face rather than falling
/// back to another slot.
pub fn derive_mode(
    explicit: Option<LyricsMode>,
    lock: Option<LyricsMode>,
    filled: impl Fn(LyricsMode) -> bool,
) -> Option<LyricsMode> {
    if let Some(mode) = explicit.or(lock) {
        return Some(mode);
    }
    LyricsMode::ALL.into_iter().find(|mode| filled(*mode))
}

/// The result to display for `mode`: the currently displayed one when it
/// fills the slot, else the first stored result that does, else the
/// displayed one (so the view can say the slot is unavailable in context),
/// else the first stored result at all.
pub fn pick_result<'a>(
    results: &'a [FetchedLyrics],
    displayed_id: Option<&str>,
    mode: LyricsMode,
) -> Option<&'a FetchedLyrics> {
    let displayed = results
        .iter()
        .find(|result| result.source_id.as_deref() == displayed_id);
    if let Some(shown) = displayed
        && shown.fills(mode)
    {
        return Some(shown);
    }
    results
        .iter()
        .find(|result| result.fills(mode))
        .or(displayed)
        .or_else(|| results.first())
}

// ---- language detection ----------------------------------------------------

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3001}'..='\u{3003}' | '\u{3005}' | '\u{3007}' | '\u{301d}'..='\u{301f}'
        | '\u{3021}'..='\u{3035}' | '\u{3038}'..='\u{303a}' | '\u{3040}'..='\u{30ff}'
        | '\u{ff66}'..='\u{ff9f}')
}

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{3131}'..='\u{3163}' | '\u{ac00}'..='\u{d7a3}')
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{2a6df}' | '\u{2a700}'..='\u{2b73f}' | '\u{2b740}'..='\u{2b81f}'
        | '\u{2b820}'..='\u{2ceaf}' | '\u{2ceb0}'..='\u{2ebef}' | '\u{30000}'..='\u{3134f}')
}

fn simplified_only() -> &'static HashSet<char> {
    static SET: OnceLock<HashSet<char>> = OnceLock::new();
    SET.get_or_init(|| crate::lyrics_detect_data::SIMPLIFIED_ONLY.chars().collect())
}

fn traditional_only() -> &'static HashSet<char> {
    static SET: OnceLock<HashSet<char>> = OnceLock::new();
    SET.get_or_init(|| {
        crate::lyrics_detect_data::TRADITIONAL_ONLY
            .chars()
            .collect()
    })
}

/// The main language of `texts` (the lines' original words), the reference's
/// detection ported: CJK-bearing lines must be at least half of all lines,
/// any Hangul settles Korean, then the kana/hanzi share decides Japanese
/// and the simplified/traditional share decides which Chinese, each
/// against its threshold. `None` for text with no clear CJK main language.
pub fn detect_language(
    texts: &[&str],
    ja_threshold: u32,
    hans_threshold: u32,
) -> Option<&'static str> {
    let lines: Vec<&str> = texts
        .iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    let cjk_lines = lines
        .iter()
        .filter(|line| {
            line.chars()
                .any(|c| is_kana(c) || is_han(c) || is_hangul(c))
        })
        .count();
    if (cjk_lines as f64 / lines.len() as f64) < 0.5 {
        return None;
    }
    let (mut kana, mut han, mut hangul, mut simp, mut trad, mut cjk) =
        (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    for line in &lines {
        for c in line.chars() {
            let (k, h, g) = (is_kana(c), is_han(c), is_hangul(c));
            if k || h || g {
                cjk += 1;
                kana += usize::from(k);
                han += usize::from(h);
                hangul += usize::from(g);
            }
            if simplified_only().contains(&c) {
                simp += 1;
            }
            if traditional_only().contains(&c) {
                trad += 1;
            }
        }
    }
    if cjk == 0 {
        return None;
    }
    if hangul > 0 {
        return Some("ko");
    }
    let share = |count: usize| count as f64 / cjk as f64;
    let ja_score = ((share(kana) - share(han) + 1.0) / 2.0) * 100.0;
    if ja_score >= f64::from(ja_threshold.min(100)) {
        return Some("ja");
    }
    let hans_score = ((share(simp) - share(trad) + 1.0) / 2.0) * 100.0;
    if hans_score >= f64::from(hans_threshold.min(100)) {
        Some("zh-hans")
    } else {
        Some("zh-hant")
    }
}

/// The display-mode family a language code converts under, keyed the way
/// the reference keys its settings: by the language's English name.
pub fn friendly_language(code: &str) -> Option<&'static str> {
    match code.split('-').next() {
        Some("ja") => Some("japanese"),
        Some("ko") => Some("korean"),
        Some("zh") => Some("chinese"),
        _ => None,
    }
}

// ---- line composition ------------------------------------------------------

/// A line's text as the view draws it: a plain string, or ruby segments
/// (base text with its reading) from a furigana conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RichText {
    Plain(String),
    Ruby(Vec<RubySeg>),
}

/// One ruby segment: base text and, where it has one, its reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RubySeg {
    pub text: String,
    pub reading: Option<String>,
}

impl RichText {
    /// The line as plain words, readings left out of the base text.
    pub fn plain_text(&self) -> String {
        match self {
            RichText::Plain(text) => text.clone(),
            RichText::Ruby(segments) => segments.iter().map(|seg| seg.text.as_str()).collect(),
        }
    }

    /// The line as a plain string.
    pub fn plain(text: impl Into<String>) -> Self {
        RichText::Plain(text.into())
    }
}

/// One converted line: the converted text and the original it came from.
/// Conversion is derived at render time and never stored as lyric text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertedLine {
    pub text: RichText,
    pub original_text: String,
}

/// A line as the view draws it: a main row and up to two sub-rows. The
/// stacked row is converted text attached under an original main; the
/// below row is the other text (translation or converted) at half strength.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposedLine {
    pub main: RichText,
    pub stacked: Option<RichText>,
    pub below: Option<RichText>,
    pub at_ms: Option<u32>,
    pub end_at_ms: Option<u32>,
}

impl TimedLine for ComposedLine {
    fn start_ms(&self) -> u32 {
        self.at_ms.unwrap_or(0)
    }
    fn end_ms(&self) -> Option<u32> {
        self.end_at_ms
    }
    fn pause(&self) -> bool {
        is_pause_text(&self.main.plain_text())
    }
}

impl MakePause for ComposedLine {
    fn pause_at(start_ms: u32, end_ms: u32) -> Self {
        ComposedLine {
            main: RichText::plain("\u{266a}"),
            stacked: None,
            below: None,
            at_ms: Some(start_ms),
            end_at_ms: Some(end_ms),
        }
    }
}

fn strip_ws(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Composes one slot's display lines from its originals, an optional
/// provider translation (ALT lines, aligned by index) and an optional
/// conversion (also aligned by index, run over the originals). The branch
/// order and row rules are the reference's: pinyin attaches under the
/// original when there is no translation; with both, the original stays
/// main, the conversion stacks under it and the translation goes below;
/// conversion alone replaces the main text (the original goes below in
/// below mode); a translation alone replaces or goes below by the same
/// display mode. `below` is the translation display setting.
pub fn compose_lines(
    original: &[SlotLine],
    alt: Option<&[SlotLine]>,
    converted: Option<&[ConvertedLine]>,
    target_is_pinyin: bool,
    display_below: bool,
) -> Vec<ComposedLine> {
    let alt = alt.filter(|lines| !lines.is_empty());
    let converted = converted.filter(|lines| !lines.is_empty());
    let plain = |line: &SlotLine| ComposedLine {
        main: RichText::plain(line.text.clone()),
        stacked: None,
        below: None,
        at_ms: line.at_ms,
        end_at_ms: line.end_at_ms,
    };
    // Pinyin with no translation: the originals stay, pinyin attaches.
    if target_is_pinyin
        && alt.is_none()
        && let Some(converted) = converted
    {
        return original
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let mut composed = plain(line);
                if let Some(converted) = converted.get(index) {
                    composed.stacked = Some(converted.text.clone());
                }
                composed
            })
            .collect();
    }
    // Conversion and translation together: original main, converted
    // attached under it, translation below. A conversion that reads the
    // same as the ALT line's main text does not attach.
    if alt.is_some()
        && converted.is_some()
        && let (Some(alt), Some(converted)) = (alt, converted)
    {
        return alt
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let main_source = line.original_text.as_ref().unwrap_or(&line.text);
                let below_mode = display_below
                    && line.original_text.is_some()
                    && strip_ws(line.original_text.as_deref().unwrap_or_default())
                        != strip_ws(&line.text);
                let attached = converted.get(index).and_then(|converted| {
                    let same = matches!(&converted.text, RichText::Plain(text) if text.trim() == main_source.trim());
                    (!same).then(|| converted.text.clone())
                });
                // The attached conversion forces the ALT row below, as does
                // below mode on a differing original.
                let show_below = attached.is_some() || below_mode;
                ComposedLine {
                    main: RichText::plain(if show_below {
                        main_source.clone()
                    } else {
                        line.text.clone()
                    }),
                    stacked: attached,
                    below: show_below.then(|| RichText::plain(line.text.clone())),
                    at_ms: line.at_ms.or_else(|| original.get(index).and_then(|o| o.at_ms)),
                    end_at_ms: line.end_at_ms,
                }
            })
            .collect();
    }
    // Conversion alone: it replaces the main text; in below mode the
    // original stays main and the conversion goes below.
    if let Some(converted) = converted {
        return original
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let Some(converted) = converted.get(index) else {
                    return plain(line);
                };
                let below_mode = display_below
                    && strip_ws(&converted.original_text) != strip_ws(&converted.text.plain_text());
                ComposedLine {
                    main: if display_below {
                        RichText::plain(line.text.clone())
                    } else {
                        converted.text.clone()
                    },
                    stacked: None,
                    below: below_mode.then(|| converted.text.clone()),
                    at_ms: line.at_ms,
                    end_at_ms: line.end_at_ms,
                }
            })
            .collect();
    }
    // Translation alone, or the originals as they are.
    match alt {
        Some(alt) => alt
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let original_text = line.original_text.as_deref();
                let below_mode = display_below
                    && original_text.is_some()
                    && strip_ws(original_text.unwrap_or_default()) != strip_ws(&line.text);
                ComposedLine {
                    main: RichText::plain(if below_mode {
                        original_text.unwrap_or(&line.text).to_string()
                    } else {
                        line.text.clone()
                    }),
                    stacked: None,
                    below: below_mode.then(|| RichText::plain(line.text.clone())),
                    at_ms: line
                        .at_ms
                        .or_else(|| original.get(index).and_then(|o| o.at_ms)),
                    end_at_ms: line.end_at_ms,
                }
            })
            .collect(),
        None => original.iter().map(plain).collect(),
    }
}

/// The sub-line material for a karaoke line from the synced slot's composed
/// lines: the below row when there is one, else the main text (a replacing
/// conversion), matched by start time first and by index after that. The
/// view shows it under the word wipe, never brightness-animated.
pub fn karaoke_below_text(
    material: &[ComposedLine],
    at_ms: u32,
    index: usize,
    karaoke_plain: &str,
) -> Option<String> {
    let line = material
        .iter()
        .find(|line| line.at_ms == Some(at_ms))
        .or_else(|| material.get(index))?;
    let text = line
        .below
        .as_ref()
        .map(|below| below.plain_text())
        .unwrap_or_else(|| line.main.plain_text());
    let text = text.trim().to_string();
    (!text.is_empty() && strip_ws(&text) != strip_ws(karaoke_plain)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(at_ms: u32, text: &str) -> SlotLine {
        SlotLine {
            at_ms: Some(at_ms),
            text: text.to_string(),
            ..SlotLine::default()
        }
    }

    fn slot_end(at_ms: u32, end_at_ms: u32, text: &str) -> SlotLine {
        SlotLine {
            at_ms: Some(at_ms),
            end_at_ms: Some(end_at_ms),
            text: text.to_string(),
            ..SlotLine::default()
        }
    }

    #[test]
    fn the_active_line_is_the_last_started() {
        let lines = vec![
            slot(0, "\u{266a}"),
            slot(5000, "words"),
            slot(5000, "\u{266a}"),
            slot(9000, "next"),
        ];
        assert_eq!(active_line_index(&lines, 4999), Some(0));
        // Text then pause at the same start: the last started (the pause
        // row) is active; the walk-forward only yields pause-to-text.
        assert_eq!(active_line_index(&lines, 5000), Some(2));
        assert_eq!(active_line_index(&lines, 9000), Some(3));
    }

    #[test]
    fn a_pause_before_text_at_the_same_start_yields_to_the_text() {
        let lines = vec![
            slot(5000, "\u{266a}"),
            slot(5000, "words"),
            slot(9000, "next"),
        ];
        assert_eq!(active_line_index(&lines, 5000), Some(1));
        assert_eq!(active_line_index(&lines, 4999), None);
        assert_eq!(active_line_index(&lines, 99_000), Some(2));
        assert_eq!(active_line_index::<SlotLine>(&[], 0), None);
    }

    #[test]
    fn pause_rows_consolidate_and_only_long_gaps_survive() {
        let lines = vec![
            slot(0, "\u{266a}"),
            slot(3000, ""),
            slot(6000, "\u{266a}"),
            slot(20_000, "verse"),
            slot(25_000, "\u{266a}"),
            slot(28_000, "short gap after"),
            slot(40_000, "end"),
            slot(45_000, "\u{266a}"),
        ];
        let kept = process_pause_lines(&lines);
        let texts: Vec<&str> = kept.iter().map(|line| line.text.as_str()).collect();
        // One consolidated pause for the 20s intro (three pause rows), the
        // 3s pause dropped, the trailing pause (no next line) dropped.
        assert_eq!(texts, ["\u{266a}", "verse", "short gap after", "end"]);
        assert_eq!(kept[0].at_ms, Some(0));
    }

    #[test]
    fn a_long_gap_after_a_known_end_gains_a_pause_row() {
        let lines = vec![slot_end(0, 5000, "verse"), slot(20_000, "next verse")];
        let kept = process_pause_lines(&lines);
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[1].at_ms, Some(5000));
        assert_eq!(kept[1].end_at_ms, Some(20_000));
        assert!(kept[1].pause());
        // A short gap gains nothing.
        let short = vec![slot_end(0, 5000, "verse"), slot(9000, "next")];
        assert_eq!(process_pause_lines(&short).len(), 2);
    }

    #[test]
    fn the_timer_counts_up_in_tenths_and_never_below_zero() {
        assert_eq!(timer_text(1000, 1000), "0.0s");
        assert_eq!(timer_text(1000, 999), "0.1s");
        assert_eq!(timer_text(1000, 900), "0.1s");
        assert_eq!(timer_text(1000, 899), "0.2s");
        assert_eq!(timer_text(12_500, 10_000), "2.5s");
        assert_eq!(timer_text(500, 5000), "0.0s");
        assert_eq!(pause_before_timer_text(3400, 1000), "(2.4s)");
    }

    #[test]
    fn next_up_arms_only_inside_its_lead_and_never_for_karaoke() {
        let lines = vec![slot(0, "a"), slot(10_000, "b"), slot(20_000, "c")];
        assert_eq!(next_up_armed(&lines, 0, 9000, 1000, false), Some(1));
        assert_eq!(next_up_armed(&lines, 0, 8999, 1000, false), None);
        assert_eq!(next_up_armed(&lines, 0, 9500, 1000, true), None);
        assert_eq!(next_up_armed(&lines, 0, 9500, 0, false), None);
        assert_eq!(next_line_index(&lines, 0), Some(1));
        let with_pause = vec![slot(0, "a"), slot(8000, "\u{266a}"), slot(20_000, "b")];
        assert_eq!(next_line_index(&with_pause, 0), Some(2));
    }

    #[test]
    fn the_window_counts_only_real_lines_toward_before_and_after() {
        let lines = vec![
            slot(0, "a"),
            slot(1000, "\u{266a}"),
            slot(2000, "b"),
            slot(3000, "c"),
            slot(4000, "\u{266a}"),
            slot(5000, "d"),
            slot(6000, "e"),
        ];
        // Active "c" (index 3), before 0 / after 2 like the defaults: the
        // window holds the pause before it (padding), c, the pause after,
        // d and e, plus one padding row past e when there is one.
        let (start, end) = window_slice(&lines, 3, 0, 2);
        assert_eq!((start, end), (2, 7));
        // Before 1 reaches one more real line back over the pause.
        let (start, _) = window_slice(&lines, 3, 1, 2);
        assert_eq!(start, 0);
    }

    #[test]
    fn animation_indices_count_real_lines_away_from_the_active() {
        let lines = vec![
            slot(0, "a"),
            slot(1000, "\u{266a}"),
            slot(2000, "b"),
            slot(3000, "c"),
        ];
        assert_eq!(adjusted_animation_indices(&lines, 2), vec![-1, -1, 0, 1]);
        assert_eq!(adjusted_animation_indices(&lines, 0), vec![0, 1, 1, 2]);
    }

    #[test]
    fn accounted_tops_grow_with_sub_rows_and_centres_the_active() {
        let heights = [40.0, 70.0, 40.0];
        assert_eq!(accounted_row_tops(&heights), vec![0.0, 40.0, 110.0]);
        // Active row (the tall one) centred in an 800px view, no glide.
        assert_eq!(centred_stack_offset(800.0, 40.0, 70.0, 0.0), 325.0);
        assert_eq!(next_up_glide(70.0, true, true), 17.5);
        assert_eq!(next_up_glide(70.0, false, true), 0.0);
        assert_eq!(next_up_glide(70.0, true, false), 0.0);
    }

    #[test]
    fn tempo_maps_the_reference_curve_and_its_fallback() {
        assert_eq!(tempo_period_seconds(60.0), 0.4);
        assert_eq!(tempo_period_seconds(105.0), 0.2);
        assert_eq!(tempo_period_seconds(150.0), 0.0);
        assert_eq!(tempo_period_seconds(0.0), 0.2);
        assert_eq!(tempo_period_seconds(f64::NAN), 0.2);
        assert_eq!(tempo_period_seconds(300.0), 0.0);
        assert!((row_transition_seconds(0, 0.2) - 0.3).abs() < 1e-9);
        assert!((row_transition_seconds(-2, 0.2) - 0.3).abs() < 1e-9);
        assert!((row_transition_seconds(2, 0.2) - 0.7).abs() < 1e-9);
    }

    #[test]
    fn mode_derivation_is_explicit_then_lock_then_first_filled() {
        use LyricsMode::*;
        let filled = |mode: LyricsMode| mode == Synced;
        assert_eq!(
            derive_mode(Some(Unsynced), Some(Karaoke), filled),
            Some(Unsynced)
        );
        assert_eq!(derive_mode(None, Some(Karaoke), filled), Some(Karaoke));
        assert_eq!(derive_mode(None, None, filled), Some(Synced));
        assert_eq!(derive_mode(None, None, |_| false), None);
    }

    #[test]
    fn detection_covers_the_reference_cases() {
        assert_eq!(
            detect_language(&["\u{d55c}\u{ad6d}\u{c758} \u{bc24}"], 40, 40),
            Some("ko")
        );
        let ja = [
            "\u{685c}\u{306e}\u{82b1}\u{304c}\u{7855}\u{304f}",
            "\u{6c34}\u{9762}\u{3092}\u{67d3}\u{3081}\u{308b}",
        ];
        assert_eq!(detect_language(&ja, 40, 40), Some("ja"));
        let hans = [
            "\u{6211}\u{7231}\u{4f60}\u{8fd9}\u{9996}\u{6b4c}",
            "\u{7231}\u{8fd9}\u{9996}\u{6b4c}\u{7684}\u{4f60}",
        ];
        assert_eq!(detect_language(&hans, 40, 40), Some("zh-hans"));
        let hant = [
            "\u{6211}\u{611b}\u{4f60}\u{9019}\u{9996}\u{6b4c}",
            "\u{611b}\u{9019}\u{9996}\u{6b4c}\u{7684}\u{4f60}",
        ];
        assert_eq!(detect_language(&hant, 40, 40), Some("zh-hant"));
        // One CJK line among four is not the song's main language.
        let mostly_english = [
            "a verse in english",
            "another english line",
            "and another",
            "\u{305f}\u{3076}\u{3093}",
        ];
        assert_eq!(detect_language(&mostly_english, 40, 40), None);
        assert_eq!(detect_language(&["plain english only"], 40, 40), None);
        assert_eq!(friendly_language("zh-hans"), Some("chinese"));
        assert_eq!(friendly_language("en"), None);
    }

    fn composed_main(line: &ComposedLine) -> String {
        line.main.plain_text()
    }

    #[test]
    fn pinyin_attaches_under_the_original_without_a_translation() {
        let original = vec![slot(0, "\u{6211}\u{7231}\u{4f60}")];
        let converted = vec![ConvertedLine {
            text: RichText::plain("w\u{01d2} \u{00e0}i n\u{01d0}"),
            original_text: "\u{6211}\u{7231}\u{4f60}".to_string(),
        }];
        let lines = compose_lines(&original, None, Some(&converted), true, false);
        assert_eq!(composed_main(&lines[0]), "\u{6211}\u{7231}\u{4f60}");
        assert_eq!(
            lines[0].stacked.as_ref().map(|t| t.plain_text()),
            Some("w\u{01d2} \u{00e0}i n\u{01d0}".to_string())
        );
        assert_eq!(lines[0].below, None);
    }

    #[test]
    fn conversion_and_translation_stack_all_three_rows() {
        let original = vec![slot(0, "\u{685c}")];
        let alt = vec![SlotLine {
            at_ms: Some(0),
            text: "sakura".to_string(),
            original_text: Some("\u{685c}".to_string()),
            ..SlotLine::default()
        }];
        let converted = vec![ConvertedLine {
            text: RichText::plain("sakura-romaji"),
            original_text: "\u{685c}".to_string(),
        }];
        let lines = compose_lines(&original, Some(&alt), Some(&converted), false, true);
        assert_eq!(composed_main(&lines[0]), "\u{685c}");
        assert_eq!(
            lines[0].stacked.as_ref().map(|t| t.plain_text()),
            Some("sakura-romaji".to_string())
        );
        assert_eq!(
            lines[0].below.as_ref().map(|t| t.plain_text()),
            Some("sakura".to_string())
        );
    }

    #[test]
    fn conversion_replaces_unless_below_mode_keeps_the_original_main() {
        let original = vec![slot(0, "\u{685c}")];
        let converted = vec![ConvertedLine {
            text: RichText::plain("sakura"),
            original_text: "\u{685c}".to_string(),
        }];
        let replaced = compose_lines(&original, None, Some(&converted), false, false);
        assert_eq!(composed_main(&replaced[0]), "sakura");
        assert_eq!(replaced[0].below, None);
        let below = compose_lines(&original, None, Some(&converted), false, true);
        assert_eq!(composed_main(&below[0]), "\u{685c}");
        assert_eq!(
            below[0].below.as_ref().map(|t| t.plain_text()),
            Some("sakura".to_string())
        );
    }

    #[test]
    fn a_translation_replaces_unless_below_mode_keeps_the_original_main() {
        let original = vec![slot(0, "\u{685c}")];
        let alt = vec![SlotLine {
            at_ms: Some(0),
            text: "cherry blossom".to_string(),
            original_text: Some("\u{685c}".to_string()),
            ..SlotLine::default()
        }];
        let replaced = compose_lines(&original, Some(&alt), None, false, false);
        assert_eq!(composed_main(&replaced[0]), "cherry blossom");
        let below = compose_lines(&original, Some(&alt), None, false, true);
        assert_eq!(composed_main(&below[0]), "\u{685c}");
        assert_eq!(
            below[0].below.as_ref().map(|t| t.plain_text()),
            Some("cherry blossom".to_string())
        );
        // Identical texts never earn a below row.
        let same = vec![SlotLine {
            at_ms: Some(0),
            text: "\u{685c}".to_string(),
            original_text: Some("\u{685c}".to_string()),
            ..SlotLine::default()
        }];
        let lines = compose_lines(&original, Some(&same), None, false, true);
        assert_eq!(lines[0].below, None);
    }

    #[test]
    fn karaoke_material_matches_by_time_then_index() {
        let material = vec![
            ComposedLine {
                main: RichText::plain("one"),
                stacked: None,
                below: Some(RichText::plain("uno")),
                at_ms: Some(1000),
                end_at_ms: None,
            },
            ComposedLine {
                main: RichText::plain("two"),
                stacked: None,
                below: None,
                at_ms: Some(5000),
                end_at_ms: None,
            },
        ];
        assert_eq!(
            karaoke_below_text(&material, 1000, 9, "one"),
            Some("uno".to_string())
        );
        assert_eq!(karaoke_below_text(&material, 9999, 1, "two"), None);
        assert_eq!(karaoke_below_text(&material, 9999, 0, "uno"), None);
    }
}
