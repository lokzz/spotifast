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
use std::time::Duration;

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
/// as the reference does). `lines` must be in start order: the
/// `partition_point` below binary-searches, which is why ingest sorts
/// (see `FetchedLyrics::from_server_payload`) even though the
/// reference keeps provider line order.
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
    // Saturating: a near-u32::MAX remainder must not wrap the rounding.
    let rounded = remaining.div_ceil(100).saturating_mul(100);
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

/// Our own swap interpolation for the centred stack (not the
/// reference's CSS transform): a fixed-duration smoothstep from the
/// currently displayed offset to the new target. Endpoints are exact
/// and the curve starts and lands with zero velocity, so a target
/// change (line swap, glide arming) never steps the layout; the
/// caller restarts it from the displayed value whenever the target
/// moves, keeping the motion continuous.
pub fn swap_offset(from: f32, to: f32, elapsed_ms: f64, duration_ms: f64) -> f32 {
    if duration_ms <= 0.0 {
        return to;
    }
    let t = (elapsed_ms / duration_ms).clamp(0.0, 1.0);
    let eased = t * t * (3.0 - 2.0 * t);
    #[allow(clippy::cast_possible_truncation)]
    let eased = eased as f32;
    from + (to - from) * eased
}

/// The centred stack's offset: the active row's centre lands in the middle
/// of the viewport, less the next-up glide toward the incoming line.
/// The viewport here is the lyric body frame below the header/tabs
/// (the page and fullscreen callers pass that rect, not the whole
/// window), matching the reference compact page, which centres on its
/// lyrics container's height (`container.clientHeight / 2` less the
/// active row's centre, final_v4 Pages.js `SyncedLyricsPage` layout)
/// — so the active line sits below the window's centre by design,
/// and no window-centre or offset setting exists in the reference.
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

/// The result to display for `mode` (`fetch.js:884-915` `_pick`): the
/// currently displayed one when it fills the slot, else the filling
/// result ranked first by the configured provider `order` (unknown ids
/// rank last, arrival order breaks ties), else the displayed one (so
/// the view can say the slot is unavailable in context), else the
/// first stored result at all.
pub fn pick_result<'a>(
    results: &'a [FetchedLyrics],
    displayed_id: Option<&str>,
    mode: LyricsMode,
    order: &[String],
) -> Option<&'a FetchedLyrics> {
    let rank = |id: Option<&str>| match id {
        Some(id) => order
            .iter()
            .position(|held| held.eq_ignore_ascii_case(id))
            .unwrap_or(usize::MAX),
        None => usize::MAX,
    };
    let displayed = results
        .iter()
        .find(|result| result.source_id.as_deref() == displayed_id);
    if let Some(shown) = displayed
        && shown.fills(mode)
    {
        return Some(shown);
    }
    let mut best: Option<&FetchedLyrics> = None;
    for result in results.iter().filter(|result| result.fills(mode)) {
        if best.is_none_or(|held| rank(result.source_id.as_deref()) < rank(held.source_id.as_deref())) {
            best = Some(result);
        }
    }
    best.or(displayed).or_else(|| results.first())
}

/// What a late-arriving result does to the screen, per the reference's
/// adoption rules: it is adopted (display switches to it) only when
/// nothing is displayed yet, the screen is empty, or it fills the shown
/// slot that nothing displayed fills; otherwise the display stands and
/// the arrival is only noticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LateAdoption {
    Adopt,
    NoticeOnly,
}

/// Decides a late result's fate from the screen it lands on.
pub fn late_adoption(
    has_displayed: bool,
    screen_empty: bool,
    displayed_fills_wanted: bool,
    late_fills_wanted: bool,
) -> LateAdoption {
    if !has_displayed || screen_empty || (!displayed_fills_wanted && late_fills_wanted) {
        LateAdoption::Adopt
    } else {
        LateAdoption::NoticeOnly
    }
}

/// The find-more completion toast's verdict (`index.js:809-848`
/// `continueSearch`, for both find-one and find-all): announce the
/// hidden results by display name, grouped under each provider's
/// highest slot (`coordinator.js` `groupBySlot`). A re-hit of the
/// already-displayed provider is filtered out first and stays quiet;
/// nothing found at all is its own message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindMoreToast {
    /// `Found lyrics: [S] a, b` — by display name.
    Found(String),
    /// Only the displayed provider was re-hit: routine ledger work,
    /// no news.
    ReHitQuiet,
    /// The sweep found nothing.
    NoneFound,
}

pub fn find_more_toast(
    found_ids: &[String],
    results: &[FetchedLyrics],
    displayed_id: Option<&str>,
) -> FindMoreToast {
    let fresh: Vec<&String> = found_ids
        .iter()
        .filter(|id| displayed_id.is_none_or(|shown| !shown.eq_ignore_ascii_case(id)))
        .collect();
    let mut buckets: [Vec<String>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for id in &fresh {
        let result = results
            .iter()
            .find(|result| {
                result
                    .source_id
                    .as_deref()
                    .is_some_and(|held| held.eq_ignore_ascii_case(id))
            })
            .or_else(|| {
                // The synthetic fallback row settles under "fallback";
                // its result carries the real provider's id.
                (id.as_str() == "fallback")
                    .then(|| results.iter().find(|result| result.fallback))
                    .flatten()
            });
        let Some(result) = result else {
            continue;
        };
        let slot_index = LyricsMode::ALL
            .iter()
            .position(|mode| result.fills(*mode));
        let Some(slot_index) = slot_index else {
            continue;
        };
        let name = result
            .source_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .or(result.source_id.as_deref())
            .unwrap_or(id.as_str())
            .to_string();
        buckets[slot_index].push(name);
    }
    let mut parts: Vec<String> = Vec::new();
    for (mode, bucket) in LyricsMode::ALL.into_iter().zip(buckets) {
        if bucket.is_empty() {
            continue;
        }
        let letter = match mode {
            LyricsMode::Karaoke => "K",
            LyricsMode::Synced => "S",
            LyricsMode::Unsynced => "U",
        };
        parts.push(format!("[{letter}] {}", bucket.join(", ")));
    }
    if !parts.is_empty() {
        FindMoreToast::Found(format!("Found lyrics: {}", parts.join(", ")))
    } else if !found_ids.is_empty() {
        FindMoreToast::ReHitQuiet
    } else {
        FindMoreToast::NoneFound
    }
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
/// conversion alone replaces the main text, except in below mode where
/// the original stays main and the conversion goes below it
/// (`index.js:1434-1435`, `Pages.js:531-548`); a translation alone
/// replaces or goes below by the display mode. `below` is the
/// translation display setting.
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
    // Conversion alone: the converted lines REPLACE the main text
    // (`index.js:1434-1435`), except in below mode, where the original
    // stays main and the converted line goes below it. That is the
    // reference's below rule for every line carrying an original:
    // `Pages.js:537` keeps the original as the line text when showing
    // translated below, and the below row paints the other text
    // (`Pages.js:630-645`). A ruby conversion's base text equals the
    // original, so it differs nowhere: it stays main in both modes
    // and its readings ride in the main.
    if let Some(converted) = converted {
        return original
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let Some(converted) = converted.get(index) else {
                    return plain(line);
                };
                let differs = strip_ws(&converted.text.plain_text()) != strip_ws(&line.text);
                let below_mode = display_below && differs;
                ComposedLine {
                    main: if below_mode {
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
/// lines: the below row when there is one, else the stacked conversion,
/// else the main text, matched by start time first and by index after
/// that. The view shows it under the word wipe, never brightness-animated.
pub fn karaoke_below_text(
    material: &[ComposedLine],
    at_ms: u32,
    _index: usize,
    karaoke_plain: &str,
) -> Option<String> {
    let line = material
        .iter()
        .find(|line| line.at_ms == Some(at_ms))
        // No exact timestamp (a karaoke word grid rarely matches the
        // synced grid): the prevailing line is the last one that started
        // at or before this one. Using the array index picks the wrong
        // line whenever the two slots differ in length or a pause row
        // was inserted.
        .or_else(|| {
            material
                .iter()
                .rev()
                .find(|line| line.at_ms.is_some_and(|start| start <= at_ms))
        })
        .or_else(|| material.first())?;
    let text = line
        .below
        .as_ref()
        .or(line.stacked.as_ref())
        .map(|material| material.plain_text())
        .unwrap_or_else(|| line.main.plain_text());
    let text = text.trim().to_string();
    (!text.is_empty() && strip_ws(&text) != strip_ws(karaoke_plain)).then_some(text)
}

// ---- fetch overlay ---------------------------------------------------------

/// How a fetch session's overlay block behaves: a live sweep, a cache hit
/// replay, or a find-more sweep. Prefetch sessions are live blocks too (the
/// manager ignores the paint flag, as the reference does).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlaySessionKind {
    Live,
    CacheHit,
    More,
}

/// Why a fetch session started, in the reference's vocabulary (`fetch.js`
/// `request({reason})`, `index.js` call sites): one typed value, never a
/// string literal at a call site, so the overlay history reads exactly as
/// the reference renders it, e.g. `(~~prefetch~~ songChange)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchReason {
    /// `index.js:1826`: the next queued track warmed ahead, `paint:false`.
    Prefetch,
    /// `index.js:1809`: the playing track changed.
    SongChange,
    /// `index.js:1842`: the first track shown when the lyrics mount.
    PageOpen,
    /// `index.js:2357`: a tab or lock switch asked for its slot.
    ModeSwitch,
    /// `fetch.js:415`: a standalone find-one-more.
    RequestOne,
    /// `fetch.js:415`: a standalone find-all.
    RequestAll,
    /// `index.js:1899`: asked again after a failure.
    Retry,
    /// Debug-only `testOverlay` block (OverlayManager.js:856-942).
    TestOverlay,
}

impl FetchReason {
    /// The reference's wire spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            FetchReason::Prefetch => "prefetch",
            FetchReason::SongChange => "songChange",
            FetchReason::PageOpen => "pageOpen",
            FetchReason::ModeSwitch => "modeSwitch",
            FetchReason::RequestOne => "request=one",
            FetchReason::RequestAll => "request=all",
            FetchReason::Retry => "retry",
            FetchReason::TestOverlay => "testOverlay",
        }
    }
}

/// One provider row's state in an overlay block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayRowStatus {
    Searching,
    Found,
    Miss,
}

/// One sweep event as the overlay consumes it. The backend translates
/// server frames into these, synthesising a `try` before any outcome that
/// lacks one and a whole one-source session for a fallback fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LyricsSweepEvent {
    SessionStarted {
        session: u64,
        kind: OverlaySessionKind,
        queue_size: usize,
        reason: FetchReason,
        /// The queried track, for the header's second line.
        title: String,
        artist: String,
    },
    Try {
        session: u64,
        id: String,
    },
    Stage {
        session: u64,
        id: String,
        n: u32,
        total: u32,
        name: String,
    },
    StoredRow {
        session: u64,
        id: String,
        slots: Vec<LyricsMode>,
    },
    MissRow {
        session: u64,
        id: String,
    },
    Parked {
        session: u64,
        id: String,
    },
    LateRow {
        session: u64,
        id: String,
        slots: Vec<LyricsMode>,
    },
    Settled {
        session: u64,
        found_ids: Vec<String>,
    },
    /// A newer request for the same track superseded this session: its
    /// block turns cancelled (crimson header) and its deletion waits for
    /// its own settle, exactly as a live block's does.
    Superseded {
        session: u64,
    },
    Displayed {
        session: u64,
        id: String,
    },
    ReasonChanged {
        session: u64,
        reason: FetchReason,
    },
}

/// The overlay's reveal curve, ported exactly: the first `in_share` rises
/// in-expo to the handoff, the remainder eases out-expo to full. Deletion
/// plays it in reverse with its own constants.
pub fn reveal_progress(elapsed_ms: u64, duration_ms: u64, deletion: bool) -> f32 {
    if duration_ms == 0 {
        return 1.0;
    }
    let (in_share, handoff, in_strength, out_strength) = if deletion {
        (0.20f32, 0.80f32, 1.0f32, 1.5f32)
    } else {
        (0.20, 0.70, 1.5, 0.75)
    };
    let t = (elapsed_ms as f32 / duration_ms as f32).clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let ease_in_expo = |x: f32| {
        if x <= 0.0 {
            0.0
        } else {
            (2f32).powf(10.0 * x - 10.0).min(1.0)
        }
    };
    let ease_out_expo = |x: f32| {
        if x <= 0.0 {
            0.0
        } else if x >= 1.0 {
            1.0
        } else {
            1.0 - (2f32).powf(-10.0 * x)
        }
    };
    if t < in_share {
        let x = t / in_share;
        let blended = (1.0 - in_strength) * x + in_strength * ease_in_expo(x);
        return handoff * blended.clamp(0.0, 1.0);
    }
    let x = (t - in_share) / (1.0 - in_share);
    let blended = (1.0 - out_strength) * x + out_strength * ease_out_expo(x);
    handoff + (1.0 - handoff) * blended.clamp(0.0, 1.0)
}

/// One provider's row in an overlay block.
#[derive(Clone, Debug)]
pub struct OverlayRow {
    pub id: String,
    /// The provider's display name (the registry/roster `displayName`,
    /// OverlayManager.js:148-162), never the raw id when a name is
    /// known. Rows synthesized before any name lands carry the id
    /// until paint resolves a better one from roster/results.
    pub name: String,
    pub status: OverlayRowStatus,
    pub stage_n: u32,
    pub stage_total: u32,
    pub stage_name: String,
    pub slots: Vec<LyricsMode>,
    /// When the row appeared (its spawn reveal starts here; cached blocks
    /// stagger this by row).
    pub born_ms: u64,
    /// When its removal reveal started, once removal reaches it.
    pub removing_since_ms: Option<u64>,
}

/// An overlay block's lifecycle phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayPhase {
    /// Live sweep running.
    Fetching,
    /// Settled; header/footer showing for its hold.
    Done,
    /// Miss rows leaving bottom-up.
    RemoveReds,
    /// Waiting for the single green/header animation slot.
    WaitSlot,
    /// Any-miss pause before the hits leave.
    PauseBeforeHits,
    /// Found rows leaving bottom-up.
    RemoveHits,
    /// Header held after the last hit.
    HeaderHold,
    /// Header lines leaving as ghosts until the last ghost finishes. Live
    /// blocks keep the 150 ms steps; cached blocks split immediately into
    /// two bottom-up ghosts (query at +0, fetching at +250 ms).
    RemoveHeader,
    /// Cached rows spawning on their stagger.
    CachedSpawn,
    /// Cached block held after spawning.
    CachedWait,
    /// Cached rows leaving bottom-up.
    CachedDespawn,
    /// Cached header held after despawn.
    CachedHeaderHold,
    /// Header ghosts are gone and another block sits below: an empty shell
    /// remains in layout only while its 21 px bottom margin collapses over
    /// the uncapped 1500 ms deletion curve, then the block drops. A block
    /// with nothing below drops immediately instead of entering this phase.
    Gone,
}

/// One fetch session's overlay block: its rows and where it is in the
/// removal sequence. Blocks append in creation order and survive track
/// changes; nothing is globally cleared.
#[derive(Clone, Debug)]
pub struct OverlayBlock {
    pub session: u64,
    pub kind: OverlaySessionKind,
    pub reason: FetchReason,
    pub reason_history: Vec<FetchReason>,
    pub title: String,
    pub artist: String,
    pub queue_size: usize,
    pub rows: Vec<OverlayRow>,
    pub phase: OverlayPhase,
    pub phase_at_ms: u64,
    pub created_ms: u64,
    pub had_miss: bool,
    pub displayed_id: Option<String>,
    /// `[found/total]` counts for the finished footer. For a settled
    /// block this is the track store's result count at settle
    /// (fetch.js:317-325), handed in by the caller; for a cancelled
    /// block it is frozen at supersede time, below.
    pub found_count: usize,
    /// When the footer first appeared: the settle that entered `Done`.
    /// Its creation reveal (0 -> 1.5em with the text sliding down) runs
    /// from here, capped for cached blocks (which have no footer).
    pub footer_born_ms: Option<u64>,
    pub cancelled: bool,
    /// Rows tried when the block was superseded: the cancelled
    /// footer's frozen denominator (OverlayManager.js:272-274 sets
    /// the footer string then and never revisits it).
    pub cancelled_total: usize,
    /// Header removal steps taken: 1 = footer gone, 2 = both header
    /// lines gone together (the grouped removal,
    /// OverlayManager.js:322-338; the view still ghosts the two lines
    /// staggered bottom-first).
    pub header_removed: usize,
    /// When the header finished leaving; the block drops one deletion
    /// curve after this.
    pub gone_at_ms: Option<u64>,
    /// Rows still to remove, indices bottom-up, and their cadence.
    remove_queue: Vec<usize>,
    remove_every_ms: u64,
    next_remove_at_ms: u64,
    /// The green/header animation slot is this block's.
    anim_slot: bool,
    /// When this block queued for the animation slot, stamped when its
    /// reds finished (OverlayManager.js:352-368): a non-first live
    /// block queues 250 ms late so the first live block can take the
    /// slot ahead of it.
    anim_queue_at_ms: Option<u64>,
    /// The phase the debug paint log last reported for this block (see
    /// the paint pass in `ui/lyrics.rs`): a log-only state-change
    /// marker, so paint logging fires once per painted phase instead
    /// of once per frame. Never read by any timeline logic.
    pub logged_paint_phase: Option<OverlayPhase>,
}

impl OverlayBlock {
    /// Every row in creation order. The view hides rows whose spawn or
    /// removal reveal has finished, with its own clock.
    pub fn live_rows(&self) -> impl Iterator<Item = &OverlayRow> {
        self.rows.iter()
    }

    /// One-line state snapshot for the debug overlay logs, mirroring
    /// the reference's `debugSnapshot` (`OverlayManager.js:549-597`):
    /// identity, reason history, counts, slot state and every row's
    /// status, at this clock reading. Log-only: no caller may branch
    /// on it.
    pub fn debug_snapshot(&self, now_ms: u64) -> String {
        let history: Vec<&str> = self
            .reason_history
            .iter()
            .map(|reason| reason.as_str())
            .collect();
        let row_states: Vec<String> = self
            .rows
            .iter()
            .map(|row| {
                let mut state = format!("{}:{:?}", row.id, row.status);
                if !row.slots.is_empty() {
                    let slots: Vec<&str> = row.slots.iter().map(|mode| mode.name()).collect();
                    state.push_str(&format!("[{}]", slots.join(",")));
                }
                if row.status == OverlayRowStatus::Searching && row.stage_total > 1 {
                    state.push_str(&format!(
                        " stage={}/{}:{}",
                        row.stage_n, row.stage_total, row.stage_name
                    ));
                }
                state
            })
            .collect();
        format!(
            "session={} kind={:?} cached={} phase={:?} phase_age_ms={} age_ms={} \
             reason={} reason_history=[{}] cancelled={} queue={} found={} rows={} \
             had_miss={} displayed={} anim_slot={} queued_at={:?} header_removed={} \
             row_states=[{}]",
            self.session,
            self.kind,
            self.kind == OverlaySessionKind::CacheHit,
            self.phase,
            now_ms.saturating_sub(self.phase_at_ms),
            now_ms.saturating_sub(self.created_ms),
            self.reason.as_str(),
            history.join(" "),
            self.cancelled,
            self.queue_size,
            self.found_count,
            self.rows.len(),
            self.had_miss,
            self.displayed_id.as_deref().unwrap_or("-"),
            self.anim_slot,
            self.anim_queue_at_ms,
            self.header_removed,
            row_states.join(" "),
        )
    }

    /// The reveal duration for this block's kind: cached rows run the same
    /// curve capped at 300 ms.
    pub fn animation_ms(&self) -> u64 {
        match self.kind {
            OverlaySessionKind::CacheHit => 300,
            _ => 1500,
        }
    }

    /// When a header/footer line's deletion ghost starts, or `None` while
    /// the block is not deleting its header. `line`: 0 = footer, 1 = query
    /// (bottom header line), 2 = fetching (top header line). Live blocks
    /// stagger at the 150 ms removal steps; cached blocks have no footer
    /// and split the header group immediately, query at +0 and fetching at
    /// +250 ms, each ghost lasting the 300 ms cached animation cap.
    pub fn header_removal_start_ms(&self, line: u8) -> Option<u64> {
        if !matches!(
            self.phase,
            OverlayPhase::RemoveHeader | OverlayPhase::Gone
        ) {
            return None;
        }
        if self.kind == OverlaySessionKind::CacheHit {
            match line {
                1 => Some(self.phase_at_ms),
                2 => Some(self.phase_at_ms + OVERLAY_CACHED_HEADER_STAGGER_MS),
                _ => None,
            }
        } else {
            Some(self.phase_at_ms + (u64::from(line) + 1) * OVERLAY_HEADER_STEP_MS)
        }
    }

    /// When the header-removal ghosts all finish and the block drops (or
    /// enters the gap-collapse shell if another block follows).
    pub fn header_removal_finish_ms(&self) -> u64 {
        match self.kind {
            OverlaySessionKind::CacheHit => {
                self.phase_at_ms + OVERLAY_CACHED_HEADER_STAGGER_MS + self.animation_ms()
            }
            _ => self.phase_at_ms + OVERLAY_HEADER_FINISH_MS + self.animation_ms(),
        }
    }

    /// Whether the header group or the footer is still playing its creation
    /// reveal at `now_ms` (they slide in without opacity over the block's
    /// animation duration; cached blocks cap it at 300 ms).
    pub fn creation_animating_at(&self, now_ms: u64) -> bool {
        let anim_ms = self.animation_ms();
        let header_animating = now_ms.saturating_sub(self.created_ms) < anim_ms;
        let footer_animating = self
            .footer_born_ms
            .is_some_and(|born| now_ms.saturating_sub(born) < anim_ms);
        header_animating || footer_animating
    }

    fn row_mut(&mut self, id: &str) -> Option<&mut OverlayRow> {
        self.rows.iter_mut().find(|row| row.id == id)
    }

    fn ensure_row(&mut self, id: &str, now_ms: u64) {
        if self.row_mut(id).is_some() {
            return;
        }
        // Cached rows spawn staggered: 500 ms before the first, then one
        // every 100 ms in arrival order. The base is the spawn phase's
        // start (`phase_at_ms`, which conversion resets), not the
        // block's creation: a block opened live long before its cache
        // answer converted it would otherwise be born in the past, and
        // the spawn phase would already have ticked away, dropping
        // rows that arrive after it.
        let born_ms = match self.kind {
            OverlaySessionKind::CacheHit => self.phase_at_ms + 500 + self.rows.len() as u64 * 100,
            _ => now_ms,
        };
        self.rows.push(OverlayRow {
            id: id.to_string(),
            name: id.to_string(),
            status: OverlayRowStatus::Searching,
            stage_n: 1,
            stage_total: 1,
            stage_name: "search".to_string(),
            slots: Vec::new(),
            born_ms,
            removing_since_ms: None,
        });
    }

    fn begin_removals(&mut self, indices: Vec<usize>, every_ms: u64, now_ms: u64) {
        self.remove_queue = indices;
        self.remove_every_ms = every_ms;
        self.next_remove_at_ms = now_ms;
    }

    fn tick_removals(&mut self, now_ms: u64) -> bool {
        // True while removals remain scheduled (queue not yet drained).
        let mut drained = true;
        while !self.remove_queue.is_empty() && now_ms >= self.next_remove_at_ms {
            let index = self.remove_queue.remove(0);
            if let Some(row) = self.rows.get_mut(index) {
                row.removing_since_ms = Some(self.next_remove_at_ms);
            }
            self.next_remove_at_ms += self.remove_every_ms;
            drained = false;
        }
        drained && self.remove_queue.is_empty()
    }
}

/// The timed-lyrics position ticker cadence: 20 fps.
pub(crate) const APP_FPS_RATE: Duration = Duration::from_millis(50);

/// The fetch overlay's motion cadence: 60 fps, the same 16 ms step the
/// lyric animations use, while any block is still painting motion.
pub(crate) const OVERLAY_FPS_RATE: Duration = Duration::from_millis(16);

/// The fetch overlay's idle cadence: 10 fps, for a visible block sitting in
/// a static hold or a Fetching row still waiting on its sweep. It advances
/// the lifecycle ticker and the 500 ms searching dots without the whole
/// window repainting every 16 ms.
pub(crate) const OVERLAY_STATIC_RATE: Duration = Duration::from_millis(100);

/// Pause between the last green row leaving and the header starting to
/// be deleted (was 1750 ms).
pub(crate) const OVERLAY_HEADER_HOLD_MS: u64 = 750;

/// Gap between the live header-removal steps: footer first, then both
/// header lines together (was 250 ms).
pub(crate) const OVERLAY_HEADER_STEP_MS: u64 = 150;

/// When the live last header ghost starts leaving: three steps' worth of
/// stagger (was 750 ms).
pub(crate) const OVERLAY_HEADER_FINISH_MS: u64 = 3 * OVERLAY_HEADER_STEP_MS;

/// Stagger between the two cached header ghosts: query starts immediately,
/// fetching starts 250 ms later (OverlayManager.js `_splitHeaderGroup`).
pub(crate) const OVERLAY_CACHED_HEADER_STAGGER_MS: u64 = 250;

/// The uncapped deletion curve of the gap-collapse shell (manager
/// `_getDeletionReveal()` is always 1500 ms, even after a cached block).
pub(crate) const OVERLAY_GAP_COLLAPSE_MS: u64 = 1500;

/// The fetch overlay: one block per session, fed purely by sweep events.
/// The view reads blocks and clocks; this type owns the lifecycle timings
/// (holds, staggers, the serialized green/header sequence, TTL).
#[derive(Clone, Debug, Default)]
pub struct OverlayManager {
    pub blocks: Vec<OverlayBlock>,
    /// Debug setting: freeze the removal sequence until TTL.
    pub no_remove: bool,
    /// Debug setting: log phase transitions (the reference's
    /// logCtl tick trace, OverlayManager.js:209-215).
    pub debug: bool,
}

/// The debug fake overlay's provider ids, in spawn order
/// (OverlayManager.js TEST_OVERLAY_PROVIDERS).
pub const TEST_OVERLAY_PROVIDERS: [&str; 16] = [
    "spotify", "lrclib", "netease", "netease163", "lrcmux", "lyricsplus", "unison", "amll",
    "binilyrics", "lrcred", "betterlyrics", "reborn", "kugou", "qqmusic", "lyricsify",
    "musixmatch",
];

/// A block older than this is dropped outright, whatever phase it reached.
pub const OVERLAY_TTL_MS: u64 = 5 * 60 * 1000;

impl OverlayManager {
    /// Applies one sweep event at `now_ms`. Unknown sessions (other than a
    /// start) are ignored; an outcome arriving before its row synthesises
    /// the row first, so a block never shows fewer rows than were tried.
    pub fn apply(&mut self, event: &LyricsSweepEvent, now_ms: u64) {
        self.apply_with_store_count(event, now_ms, None);
    }

    /// Applies one sweep event, with the track store's result count for
    /// a `Settled` event: the finished footer's `found` is the store
    /// count at settle (fetch.js:317-325 counts `store.peek(uri)` when
    /// the sweep closes, so a parked provider storing after `done`
    /// still counts), not this block's found-row count. `None` (the
    /// store is another track's, or a test) falls back to the found
    /// rows.
    pub fn apply_with_store_count(
        &mut self,
        event: &LyricsSweepEvent,
        now_ms: u64,
        store_count: Option<usize>,
    ) {
        match event {
            LyricsSweepEvent::SessionStarted {
                session,
                kind,
                queue_size,
                reason,
                title,
                artist,
            } => {
                let debug = self.debug;
                if let Some(block) = self.block_mut(*session) {
                    // A cache answer arriving for a session already opened
                    // live (its queue was known before the seed check)
                    // converts the block in place: the reference emits
                    // exactly one of `session-started` / `cache-hit` per
                    // session (`fetch.js:183-192` vs `:270-279`), and a
                    // cached block then runs its own scripted timeline
                    // (`OverlayManager.js:187` `end()` returns immediately
                    // for cached blocks). Leaving the live block to wait
                    // for a settle is what stranded the overlay on screen,
                    // so conversion applies even when the live block was
                    // superseded (cancelled): the cached timeline despawns
                    // regardless, where a cancelled Fetching block with no
                    // settle would strand until the TTL. Rows already
                    // present do not block conversion: a promoted
                    // prefetch's body leg runs the disk-seed check only
                    // after the warm sweep's rows have landed, so the
                    // cache answer arrives for a Fetching block with
                    // rows (refusing conversion there left it Live:
                    // no `[cached]` header, and no cache-path settle,
                    // whose defer/pending-slot gates hold it for a
                    // caller settle that may never come). The rows are
                    // kept and their spawn stagger restarts from the
                    // conversion, like a fresh cached block's; the
                    // cache rows that follow update them in place
                    // (`rows_block_mut` admits `CachedSpawn`).
                    if *kind == OverlaySessionKind::CacheHit
                        && block.kind != OverlaySessionKind::CacheHit
                        && block.phase == OverlayPhase::Fetching
                    {
                        let previous_kind = block.kind;
                        let previous_rows = block.rows.len();
                        block.kind = OverlaySessionKind::CacheHit;
                        block.queue_size = *queue_size;
                        block.title = title.clone();
                        block.artist = artist.clone();
                        block.phase = OverlayPhase::CachedSpawn;
                        block.phase_at_ms = now_ms;
                        for (index, row) in block.rows.iter_mut().enumerate() {
                            row.born_ms = now_ms + 500 + index as u64 * 100;
                            row.removing_since_ms = None;
                        }
                        if debug {
                            log::debug!(
                                "[lyrics-plus:overlay] tick {} Fetching -> CachedSpawn \
                                 (cache conversion kind={previous_kind:?} queue={queue_size} \
                                 rows_kept={previous_rows} {})",
                                block.session,
                                block.debug_snapshot(now_ms),
                            );
                        }
                    } else if debug {
                        // The reference drops a second start silently
                        // (`OverlayManager.js:834`); log the drop so a
                        // refused conversion is visible in the trace.
                        log::debug!(
                            "[lyrics-plus:overlay] session-started ignored (existing block) \
                             session={} incoming_kind={kind:?} {}",
                            block.session,
                            block.debug_snapshot(now_ms),
                        );
                    }
                    return;
                }
                self.blocks.push(OverlayBlock {
                    session: *session,
                    kind: *kind,
                    reason: reason.clone(),
                    reason_history: vec![reason.clone()],
                    title: title.clone(),
                    artist: artist.clone(),
                    queue_size: *queue_size,
                    rows: Vec::new(),
                    phase: match kind {
                        OverlaySessionKind::CacheHit => OverlayPhase::CachedSpawn,
                        _ => OverlayPhase::Fetching,
                    },
                    phase_at_ms: now_ms,
                    created_ms: now_ms,
                    had_miss: false,
                    displayed_id: None,
                    found_count: 0,
                    footer_born_ms: None,
                    cancelled: false,
                    cancelled_total: 0,
                    header_removed: 0,
                    gone_at_ms: None,
                    remove_queue: Vec::new(),
                    remove_every_ms: 0,
                    next_remove_at_ms: 0,
                    anim_slot: false,
                    anim_queue_at_ms: None,
                    logged_paint_phase: None,
                });
                if debug {
                    // The reference's start line (`OverlayManager.js:837`),
                    // with the Rust session standing in for its key/code.
                    let phase = match kind {
                        OverlaySessionKind::CacheHit => OverlayPhase::CachedSpawn,
                        _ => OverlayPhase::Fetching,
                    };
                    log::debug!(
                        "[lyrics-plus:overlay] start {} kind={kind:?} cached={} reason={} \
                         queue={queue_size} phase={phase:?} title={} artist={}",
                        session,
                        *kind == OverlaySessionKind::CacheHit,
                        reason.as_str(),
                        title,
                        artist,
                    );
                }
            }
            LyricsSweepEvent::ReasonChanged { session, reason } => {
                let debug = self.debug;
                let mut changed = false;
                if let Some(block) = self.block_mut(*session)
                    && block.reason_history.last() != Some(reason)
                {
                    block.reason = reason.clone();
                    block.reason_history.push(reason.clone());
                    changed = true;
                }
                if debug
                    && changed
                    && let Some(block) = self.blocks.iter().find(|block| block.session == *session)
                {
                    log::debug!(
                        "[lyrics-plus:overlay] reason-changed session={} to={} {}",
                        session,
                        reason.as_str(),
                        block.debug_snapshot(now_ms),
                    );
                }
            }
            LyricsSweepEvent::Displayed { session, id } => {
                if let Some(block) = self.block_mut(*session) {
                    block.displayed_id = Some(id.clone());
                }
            }
            LyricsSweepEvent::Superseded { session } => {
                let debug = self.debug;
                let mut superseded = false;
                if let Some(block) = self.block_mut(*session) {
                    block.cancelled = true;
                    // Freeze the cancelled footer's counts now
                    // (OverlayManager.js:272-274): found/searched at
                    // supersede time, never revised by the settle.
                    block.found_count = block
                        .rows
                        .iter()
                        .filter(|row| row.status == OverlayRowStatus::Found)
                        .count();
                    block.cancelled_total = block.rows.len();
                    superseded = true;
                }
                if debug
                    && superseded
                    && let Some(block) = self.blocks.iter().find(|block| block.session == *session)
                {
                    log::debug!(
                        "[lyrics-plus:overlay] superseded session={} frozen_found={} \
                         frozen_total={} {}",
                        session,
                        block.found_count,
                        block.cancelled_total,
                        block.debug_snapshot(now_ms),
                    );
                }
            }
            LyricsSweepEvent::Settled { session, found_ids } => {
                let debug = self.debug;
                let mut accepted = false;
                if let Some(block) = self.block_mut(*session)
                    && block.phase == OverlayPhase::Fetching
                {
                    for row in &mut block.rows {
                        if row.status == OverlayRowStatus::Searching {
                            row.status = if found_ids.contains(&row.id) {
                                OverlayRowStatus::Found
                            } else {
                                OverlayRowStatus::Miss
                            };
                        }
                    }
                    block.had_miss = block.had_miss
                        || block
                            .rows
                            .iter()
                            .any(|row| row.status == OverlayRowStatus::Miss);
                    // A cancelled block keeps its frozen supersede
                    // counts; any other settled block takes the store
                    // count handed in (see `apply_with_store_count`),
                    // falling back to its found rows.
                    if !block.cancelled {
                        block.found_count = store_count.unwrap_or_else(|| {
                            block
                                .rows
                                .iter()
                                .filter(|row| row.status == OverlayRowStatus::Found)
                                .count()
                        });
                    }
                    block.phase = OverlayPhase::Done;
                    block.phase_at_ms = now_ms;
                    block.footer_born_ms = Some(now_ms);
                    accepted = true;
                }
                if debug {
                    match self.blocks.iter().find(|block| block.session == *session) {
                        Some(block) if accepted => {
                            // The reference's end line
                            // (`OverlayManager.js:190-192`): found over
                            // total, with the session reason riding along.
                            log::debug!(
                                "[lyrics-plus:overlay] end {} found={}/{} ({}) cancelled={} {}",
                                session,
                                block.found_count,
                                block.queue_size,
                                block.reason.as_str(),
                                block.cancelled,
                                block.debug_snapshot(now_ms),
                            );
                        }
                        Some(block) => {
                            // No log in the reference (`_arm()` returns
                            // silently when not fetching, `end()` when
                            // cached); added because a swallowed settle
                            // is exactly how a block strands unseen.
                            log::debug!(
                                "[lyrics-plus:overlay] settle ignored session={} found_ids={:?} {}",
                                session,
                                found_ids,
                                block.debug_snapshot(now_ms),
                            );
                        }
                        None => {
                            log::debug!(
                                "[lyrics-plus:overlay] settle ignored session={} found_ids={:?} (no block)",
                                session,
                                found_ids,
                            );
                        }
                    }
                }
            }
            LyricsSweepEvent::Try { session, id } => {
                if let Some(block) = self.rows_block_mut(*session) {
                    block.ensure_row(id, now_ms);
                }
            }
            LyricsSweepEvent::Stage {
                session,
                id,
                n,
                total,
                name,
            } => {
                if let Some(block) = self.rows_block_mut(*session) {
                    block.ensure_row(id, now_ms);
                    if let Some(row) = block.row_mut(id) {
                        row.stage_n = *n;
                        row.stage_total = *total;
                        row.stage_name = name.clone();
                    }
                }
            }
            LyricsSweepEvent::StoredRow { session, id, slots }
            | LyricsSweepEvent::LateRow { session, id, slots } => {
                if let Some(block) = self.rows_block_mut(*session) {
                    block.ensure_row(id, now_ms);
                    if let Some(row) = block.row_mut(id) {
                        row.status = OverlayRowStatus::Found;
                        row.slots = slots.clone();
                    }
                }
            }
            LyricsSweepEvent::MissRow { session, id, .. } => {
                if let Some(block) = self.rows_block_mut(*session) {
                    block.ensure_row(id, now_ms);
                    if let Some(row) = block.row_mut(id)
                        && row.status == OverlayRowStatus::Searching
                    {
                        row.status = OverlayRowStatus::Miss;
                        block.had_miss = true;
                    }
                }
            }
            LyricsSweepEvent::Parked { session, id } => {
                // No handler in the reference either: the row stays
                // searching (hourglass) until a late outcome lands.
                if let Some(block) = self.rows_block_mut(*session) {
                    block.ensure_row(id, now_ms);
                }
            }
        }
        // Every applied event lands in the trace with the block it
        // landed on (or plainly without one, which is how a stranded
        // session shows there was never a block for it to settle).
        // The reference logs through `logCtl` at this same choke point
        // (`OverlayManager.js:239-288` `_onEvent`, `:537-545` manager
        // routing), snapshot attached when its debug toggle is on.
        if self.debug {
            let session = match event {
                LyricsSweepEvent::SessionStarted { session, .. }
                | LyricsSweepEvent::Try { session, .. }
                | LyricsSweepEvent::Stage { session, .. }
                | LyricsSweepEvent::StoredRow { session, .. }
                | LyricsSweepEvent::MissRow { session, .. }
                | LyricsSweepEvent::Parked { session, .. }
                | LyricsSweepEvent::LateRow { session, .. }
                | LyricsSweepEvent::Settled { session, .. }
                | LyricsSweepEvent::Superseded { session, .. }
                | LyricsSweepEvent::Displayed { session, .. }
                | LyricsSweepEvent::ReasonChanged { session, .. } => *session,
            };
            match self.blocks.iter().find(|block| block.session == session) {
                Some(block) => {
                    log::debug!(
                        "[lyrics-plus:overlay] apply event={event:?} -> {}",
                        block.debug_snapshot(now_ms),
                    );
                }
                None => {
                    log::debug!(
                        "[lyrics-plus:overlay] apply session={session} event={event:?} -> no block (ignored)",
                    );
                }
            }
        }
    }

    /// The block row events may still land in: a live fetch, or a cached
    /// block still spawning its rows. Once a live block settles (the one
    /// `Settled`/`FETCH END!`, `fetch.js:326`) or a cached block leaves
    /// spawn, it is closed: late rows cannot resurrect it or strand a
    /// row the removal sequence already passed.
    fn rows_block_mut(&mut self, session: u64) -> Option<&mut OverlayBlock> {
        self.blocks.iter_mut().find(|block| {
            block.session == session
                && matches!(
                    block.phase,
                    OverlayPhase::Fetching | OverlayPhase::CachedSpawn
                )
        })
    }

    fn block_mut(&mut self, session: u64) -> Option<&mut OverlayBlock> {
        self.blocks
            .iter_mut()
            .find(|block| block.session == session)
    }

    /// Whether any block is actually painting motion that needs the 60 fps
    /// repaint cadence: a cached row spawn, a row removal ghost, the header
    /// ghosts, or the `Gone` margin collapse. Static waits and holds
    /// (`Fetching`, `Done`, `WaitSlot`, `PauseBeforeHits`, `HeaderHold`,
    /// `CachedWait`, `CachedHeaderHold`) and every block frozen by
    /// `no_remove` only need the slower idle cadence.
    pub fn has_animating_block(&self) -> bool {
        if self.no_remove {
            return false;
        }
        self.blocks.iter().any(|block| {
            matches!(
                block.phase,
                OverlayPhase::CachedSpawn
                    | OverlayPhase::CachedDespawn
                    | OverlayPhase::RemoveReds
                    | OverlayPhase::RemoveHits
                    | OverlayPhase::RemoveHeader
                    | OverlayPhase::Gone
            )
        })
    }

    /// As `has_animating_block`, and also counts the header/footer creation
    /// slide: a `Fetching` or `Done` block still revealing its lines paints
    /// motion for its first animation duration (1500 ms live, 300 ms cached).
    pub fn has_animating_block_at(&self, now_ms: u64) -> bool {
        if self.no_remove {
            return false;
        }
        self.has_animating_block()
            || self
                .blocks
                .iter()
                .any(|block| block.creation_animating_at(now_ms))
    }

    /// Whether any block currently holds the green/header animation slot.
    fn slot_taken(&self) -> bool {
        self.blocks.iter().any(|block| block.anim_slot)
    }

    /// Advances every block's lifecycle to `now_ms`, grants the animation
    /// slot, and drops finished or expired blocks.
    pub fn tick(&mut self, now_ms: u64) {
        // TTL first: anything too old drops outright. The expiry drops
        // here (the reference's `ttl expired`, `OverlayManager.js:398`)
        // only in the trace: the retain itself is unchanged.
        if self.debug {
            for block in &self.blocks {
                if now_ms.saturating_sub(block.created_ms) >= OVERLAY_TTL_MS {
                    log::debug!(
                        "[lyrics-plus:overlay] ttl expired {}",
                        block.debug_snapshot(now_ms),
                    );
                }
            }
        }
        self.blocks
            .retain(|block| now_ms.saturating_sub(block.created_ms) < OVERLAY_TTL_MS);
        let mut index = 0;
        while index < self.blocks.len() {
            let frozen = self.no_remove;
            let before = self.blocks[index].phase;
            let before_removed = self.blocks[index].header_removed;
            // A block only leaves a gap-collapse shell when another control
            // (not an already-dropped gap shell) sits below it.
            let has_next = self.blocks[index + 1..]
                .iter()
                .any(|block| block.phase != OverlayPhase::Gone);
            let drop_block = {
                let block = &mut self.blocks[index];
                tick_block(block, now_ms, frozen, has_next)
            };
            if self.debug && self.blocks[index].phase != before {
                // The reference's per-transition tick line
                // (`OverlayManager.js:211`), extended with the phase
                // age and snapshot its debug toggle attaches.
                log::debug!(
                    "[lyrics-plus:overlay] tick {} {:?} -> {:?} phase_age_ms={} {}",
                    self.blocks[index].session,
                    before,
                    self.blocks[index].phase,
                    now_ms.saturating_sub(self.blocks[index].phase_at_ms),
                    self.blocks[index].debug_snapshot(now_ms),
                );
            }
            if self.debug && self.blocks[index].header_removed != before_removed {
                // Header-removal steps stay in `RemoveHeader`, so the
                // transition line above cannot see them. The reference
                // logs neither step (`OverlayManager.js:322-338`); added
                // so the despawn's last steps are traceable too.
                let step = self.blocks[index].header_removed;
                log::debug!(
                    "[lyrics-plus:overlay] header-removal session={} step={} {} {}",
                    self.blocks[index].session,
                    step,
                    if step >= 2 {
                        "(header lines removed)"
                    } else {
                        "(footer removed)"
                    },
                    self.blocks[index].debug_snapshot(now_ms),
                );
            }
            if drop_block {
                if self.debug {
                    // The reference's drop line (`OverlayManager.js:1307`).
                    log::debug!(
                        "[lyrics-plus:overlay] drop {}",
                        self.blocks[index].debug_snapshot(now_ms),
                    );
                }
                self.blocks.remove(index);
            } else {
                index += 1;
            }
        }
        // Stamp queue times for blocks whose reds just finished
        // (OverlayManager.js:352-368): with more than one live block
        // alive, a non-first live block queues 250 ms late so the
        // first (creation order) can take the slot ahead of it; the
        // first live block, and any block when it is the only live
        // one, queues now. Decided here, at request time, not at
        // creation: an earlier block may be long gone by then.
        let first_live = self
            .blocks
            .iter()
            .position(|block| block.kind != OverlaySessionKind::CacheHit);
        let live_count = self
            .blocks
            .iter()
            .filter(|block| block.kind != OverlaySessionKind::CacheHit)
            .count();
        let debug = self.debug;
        for (index, block) in self.blocks.iter_mut().enumerate() {
            if block.phase == OverlayPhase::WaitSlot && block.anim_queue_at_ms.is_none() {
                let delayed = live_count > 1 && first_live != Some(index);
                let queued_at = if delayed { now_ms + 250 } else { now_ms };
                block.anim_queue_at_ms = Some(queued_at);
                if debug {
                    // Queueing/delay has no log in the reference
                    // (`OverlayManager.js:352-368` requests silently);
                    // added so a block waiting on the slot explains
                    // itself in the trace.
                    log::debug!(
                        "[lyrics-plus:overlay] slot queued session={} delayed={delayed} \
                         live_count={live_count} queued_at={queued_at} {}",
                        block.session,
                        block.debug_snapshot(now_ms),
                    );
                }
            }
        }
        // Grant the slot to the oldest ready waiter (after this tick's
        // transitions, so a block reaching the slot starts its hold now).
        if !self.slot_taken() {
            let mut oldest: Option<usize> = None;
            for (index, block) in self.blocks.iter().enumerate() {
                let waiting = matches!(
                    block.phase,
                    OverlayPhase::WaitSlot | OverlayPhase::PauseBeforeHits
                ) && block
                    .anim_queue_at_ms
                    .is_some_and(|queued_at| now_ms >= queued_at);
                if waiting
                    && oldest.is_none_or(|held| self.blocks[held].created_ms > block.created_ms)
                {
                    oldest = Some(index);
                }
            }
            if let Some(index) = oldest {
                let block = &mut self.blocks[index];
                let before = block.phase;
                let queued_age_ms = block
                    .anim_queue_at_ms
                    .map(|queued_at| now_ms.saturating_sub(queued_at));
                block.anim_slot = true;
                if block.phase == OverlayPhase::WaitSlot {
                    block.phase = OverlayPhase::PauseBeforeHits;
                    block.phase_at_ms = now_ms;
                }
                if debug {
                    // The grant moves WaitSlot without going through
                    // `tick_block`, so the tick line never sees it.
                    // Added for the same reason as the queue line.
                    log::debug!(
                        "[lyrics-plus:overlay] slot granted session={} {:?} -> {:?} \
                         queued_age_ms={queued_age_ms:?} {}",
                        block.session,
                        before,
                        block.phase,
                        block.debug_snapshot(now_ms),
                    );
                }
            }
        }
    }
}

/// One block's lifecycle step; returns true when the block should drop.
/// `has_next` says whether another control sits below this block (the
/// manager's order check): only then does a finished block keep a shell
/// whose margin collapses.
fn tick_block(block: &mut OverlayBlock, now_ms: u64, frozen: bool, has_next: bool) -> bool {
    match block.phase {
        OverlayPhase::Fetching => false,
        OverlayPhase::CachedSpawn => {
            // Spawn exhausted once every row's stagger time has passed
            // (an empty cache block counts from the spawn phase's start,
            // which conversion resets like the stagger itself).
            let spawn_end = block
                .rows
                .iter()
                .map(|row| row.born_ms)
                .max()
                .unwrap_or(block.phase_at_ms + 500);
            if now_ms >= spawn_end {
                block.phase = OverlayPhase::CachedWait;
                block.phase_at_ms = now_ms;
            }
            false
        }
        OverlayPhase::CachedWait => {
            if frozen {
                return false;
            }
            if now_ms >= block.phase_at_ms + 3000 {
                let has_reds = block
                    .rows
                    .iter()
                    .any(|row| row.status == OverlayRowStatus::Miss);
                let every = if has_reds { 100 } else { 250 };
                let indices: Vec<usize> = (0..block.rows.len()).rev().collect();
                block.begin_removals(indices, every, now_ms);
                block.phase = OverlayPhase::CachedDespawn;
                block.phase_at_ms = now_ms;
            }
            false
        }
        OverlayPhase::CachedDespawn => {
            if frozen {
                return false;
            }
            let drained = block.tick_removals(now_ms) && now_ms >= block.next_remove_at_ms;
            if drained {
                block.phase = OverlayPhase::CachedHeaderHold;
                block.phase_at_ms = now_ms;
            }
            false
        }
        OverlayPhase::CachedHeaderHold => {
            if frozen {
                return false;
            }
            if now_ms >= block.phase_at_ms + 750 {
                // Cached blocks have no footer and drop the header group
                // at once, splitting it into the query ghost (+0) and
                // fetching ghost (+250 ms), each capped at 300 ms.
                block.phase = OverlayPhase::RemoveHeader;
                block.phase_at_ms = now_ms;
                block.header_removed = 0;
            }
            false
        }
        OverlayPhase::Done => {
            if frozen {
                return false;
            }
            if now_ms >= block.phase_at_ms + 1250 {
                let reds: Vec<usize> = block
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.status == OverlayRowStatus::Miss)
                    .map(|(index, _)| index)
                    .rev()
                    .collect();
                block.begin_removals(reds, 150, now_ms);
                block.phase = OverlayPhase::RemoveReds;
                block.phase_at_ms = now_ms;
            }
            false
        }
        OverlayPhase::RemoveReds => {
            if frozen {
                return false;
            }
            if block.tick_removals(now_ms) && now_ms >= block.next_remove_at_ms {
                block.phase = OverlayPhase::WaitSlot;
                block.phase_at_ms = now_ms;
            }
            false
        }
        OverlayPhase::WaitSlot => false,
        OverlayPhase::PauseBeforeHits => {
            if frozen {
                return false;
            }
            // The red-to-green pause is only for a block with both: a miss
            // is what the hits are being separated from.
            let has_hits = block
                .rows
                .iter()
                .any(|row| row.status == OverlayRowStatus::Found);
            let hold = if block.had_miss && has_hits { 1250 } else { 0 };
            if now_ms >= block.phase_at_ms + hold {
                let hits: Vec<usize> = block
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| row.status == OverlayRowStatus::Found)
                    .map(|(index, _)| index)
                    .rev()
                    .collect();
                block.begin_removals(hits, 200, now_ms);
                block.phase = OverlayPhase::RemoveHits;
                block.phase_at_ms = now_ms;
            }
            false
        }
        OverlayPhase::RemoveHits => {
            if frozen {
                return false;
            }
            if block.tick_removals(now_ms) && now_ms >= block.next_remove_at_ms {
                block.phase = OverlayPhase::HeaderHold;
                block.phase_at_ms = now_ms;
            }
            false
        }
        OverlayPhase::HeaderHold => {
            if frozen {
                return false;
            }
            if now_ms >= block.phase_at_ms + OVERLAY_HEADER_HOLD_MS {
                block.phase = OverlayPhase::RemoveHeader;
                block.phase_at_ms = now_ms;
                block.header_removed = 0;
            }
            false
        }
        OverlayPhase::RemoveHeader => {
            if frozen {
                return false;
            }
            // Live blocks keep the footer-first steps then both header lines
            // leaving together as one group (OverlayManager.js:322-338);
            // the view ghosts them bottom-first, staggered
            // OVERLAY_HEADER_STEP_MS. Cached blocks have no footer and split
            // the header group immediately into a query ghost at +0 and a
            // fetching ghost at +250 ms, each lasting the 300 ms cached cap.
            // The animation slot is held until the last ghost finishes,
            // never released when a ghost merely starts.
            if block.kind != OverlaySessionKind::CacheHit {
                while block.header_removed < 2
                    && now_ms
                        >= block.phase_at_ms
                            + (block.header_removed as u64 + 1) * OVERLAY_HEADER_STEP_MS
                {
                    block.header_removed += 1;
                }
            }
            let live_ready = block.kind == OverlaySessionKind::CacheHit
                || block.header_removed >= 2;
            if live_ready && now_ms >= block.header_removal_finish_ms() {
                block.anim_slot = false;
                if has_next {
                    // Another block sits below: keep an empty shell whose
                    // 1.5em bottom margin collapses over the uncapped
                    // deletion curve (OverlayManager.js:1267-1310).
                    block.phase = OverlayPhase::Gone;
                    block.gone_at_ms = Some(now_ms);
                    false
                } else {
                    // Last block: drop immediately, no collapse animation.
                    true
                }
            } else {
                false
            }
        }
        OverlayPhase::Gone => {
            if frozen {
                return false;
            }
            let Some(gone_at) = block.gone_at_ms else {
                return true;
            };
            now_ms >= gone_at + OVERLAY_GAP_COLLAPSE_MS
        }
    }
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
        // A near-u32::MAX remainder saturates instead of wrapping.
        assert_eq!(timer_text(u32::MAX, 0), "4294967.2s");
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
    fn swap_offset_eases_without_stepping() {
        // Endpoints exact, midpoint halfway, no overshoot, monotone.
        assert_eq!(swap_offset(100.0, 40.0, 0.0, 300.0), 100.0);
        assert_eq!(swap_offset(100.0, 40.0, 300.0, 300.0), 40.0);
        assert_eq!(swap_offset(100.0, 40.0, 9_999.0, 300.0), 40.0);
        assert_eq!(swap_offset(100.0, 40.0, -50.0, 300.0), 100.0);
        assert!((swap_offset(100.0, 40.0, 150.0, 300.0) - 70.0).abs() < 0.01);
        let mut previous = f32::INFINITY;
        for step in 0..=30 {
            let value = swap_offset(100.0, 40.0, step as f64 * 10.0, 300.0);
            assert!(value <= previous + 1e-4, "not monotone at {step}: {value}");
            assert!(
                (40.0..=100.0).contains(&value),
                "overshoot at {step}: {value}"
            );
            previous = value;
        }
        // Gentle ends: the first tenth moves less than a linear ramp
        // would, so a swap never starts with a jump.
        assert!(swap_offset(0.0, 100.0, 30.0, 300.0) < 10.0);
        assert_eq!(swap_offset(0.0, 100.0, 30.0, 0.0), 100.0);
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
    fn late_results_adopt_only_into_an_empty_or_unfilled_screen() {
        use LateAdoption::*;
        // Nothing displayed yet, or an empty screen: adopt.
        assert_eq!(late_adoption(false, false, false, true), Adopt);
        assert_eq!(late_adoption(true, true, false, false), Adopt);
        // Shown slot unfilled and the late result fills it: adopt.
        assert_eq!(late_adoption(true, false, false, true), Adopt);
        // Displayed result already fills the slot: notice only, even
        // when the late one fills it too.
        assert_eq!(late_adoption(true, false, true, true), NoticeOnly);
        // Shown slot unfilled and the late result does not fill it either.
        assert_eq!(late_adoption(true, false, false, false), NoticeOnly);
    }

    #[test]
    fn find_more_toast_groups_by_highest_slot_and_silences_rehits() {
        let mut kara = FetchedLyrics {
            source_id: Some("musixmatch".to_string()),
            ..FetchedLyrics::default()
        };
        kara.karaoke = Some(vec![crate::lyrics::KaraokeLine::default()]);
        kara.synced = Some(vec![crate::lyrics::SlotLine {
            at_ms: Some(0),
            text: "x".to_string(),
            ..Default::default()
        }]);
        let plain = FetchedLyrics {
            source_id: Some("lrclib".to_string()),
            unsynced: Some(vec![crate::lyrics::SlotLine {
                text: "x".to_string(),
                ..Default::default()
            }]),
            ..FetchedLyrics::default()
        };
        let results = vec![kara, plain];
        // Each provider announces once, by display name (here the id,
        // no name stored), under its highest slot.
        assert_eq!(
            find_more_toast(
                &["musixmatch".to_string(), "lrclib".to_string()],
                &results,
                None
            ),
            FindMoreToast::Found("Found lyrics: [K] musixmatch, [U] lrclib".to_string())
        );
        assert_eq!(
            find_more_toast(&["lrclib".to_string()], &results, None),
            FindMoreToast::Found("Found lyrics: [U] lrclib".to_string())
        );
        // A re-hit of the displayed provider is filtered before
        // announcing, and stays quiet when it is all there was.
        assert_eq!(
            find_more_toast(&["musixmatch".to_string()], &results, Some("musixmatch")),
            FindMoreToast::ReHitQuiet
        );
        assert_eq!(find_more_toast(&[], &results, None), FindMoreToast::NoneFound);
    }

    #[test]
    fn detection_covers_the_reference_cases() {
        assert_eq!(
            detect_language(&["\u{d55c}\u{ad6d}\u{c758} \u{bc24}"], 40, 40),
            Some("ko")
        );
        let ja = [
            "\u{685c}\u{306e}\u{82b1}\u{304c}\u{54b2}\u{304f}",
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
    fn a_ruby_conversion_replaces_main_even_though_its_base_text_matches() {
        // Furigana's converted text carries readings in its segments: it
        // replaces the main (painting its readings), and since its base
        // text equals the original it earns no below row in either mode.
        let original = vec![slot(0, "\u{685c}")];
        let converted = vec![ConvertedLine {
            text: RichText::Ruby(vec![RubySeg {
                text: "\u{685c}".to_string(),
                reading: Some("sakura".to_string()),
            }]),
            original_text: "\u{685c}".to_string(),
        }];
        for display_below in [false, true] {
            let lines = compose_lines(&original, None, Some(&converted), false, display_below);
            assert!(
                matches!(lines[0].main, RichText::Ruby(_)),
                "the furigana conversion was dropped: {:?}",
                lines[0].main
            );
            assert_eq!(lines[0].stacked, None);
            assert_eq!(lines[0].below, None);
        }
    }

    #[test]
    fn conversion_alone_replaces_the_main_unless_below_mode_keeps_it() {
        let original = vec![slot(0, "\u{685c}")];
        let converted = vec![ConvertedLine {
            text: RichText::plain("sakura"),
            original_text: "\u{685c}".to_string(),
        }];
        // Conversion alone replaces the main text (`index.js:1434-1435`),
        // except in below mode, where the original stays main and the
        // converted line goes below it (`Pages.js:537`, `Pages.js:548`).
        let replaced = compose_lines(&original, None, Some(&converted), false, false);
        assert_eq!(composed_main(&replaced[0]), "sakura");
        assert_eq!(replaced[0].stacked, None);
        assert_eq!(replaced[0].below, None);
        let below = compose_lines(&original, None, Some(&converted), false, true);
        assert_eq!(composed_main(&below[0]), "\u{685c}");
        assert_eq!(below[0].stacked, None);
        assert_eq!(
            below[0].below.as_ref().map(|t| t.plain_text()),
            Some("sakura".to_string())
        );
        // A conversion identical to the original differs nowhere: no
        // below row in either mode.
        let same = vec![ConvertedLine {
            text: RichText::plain("\u{685c}"),
            original_text: "\u{685c}".to_string(),
        }];
        for display_below in [false, true] {
            let lines = compose_lines(&original, None, Some(&same), false, display_below);
            assert_eq!(composed_main(&lines[0]), "\u{685c}");
            assert_eq!(lines[0].stacked, None);
            assert_eq!(lines[0].below, None);
        }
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
    fn karaoke_material_matches_by_time_then_the_prevailing_line() {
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
        // No exact timestamp: the last line that started at or before it,
        // whatever index the karaoke slot happens to carry.
        assert_eq!(
            karaoke_below_text(&material, 9999, 0, "uno"),
            Some("two".to_string())
        );
        // Before the first line, the first line is the prevailing one.
        assert_eq!(
            karaoke_below_text(&material, 1, 1, "zero"),
            Some("uno".to_string())
        );
        // A pause row inserted into the material does not shift the pick.
        let with_pause = vec![
            material[0].clone(),
            ComposedLine {
                main: RichText::plain("\u{266a}"),
                stacked: None,
                below: None,
                at_ms: Some(4000),
                end_at_ms: None,
            },
            material[1].clone(),
        ];
        assert_eq!(
            karaoke_below_text(&with_pause, 7000, 1, "third"),
            Some("two".to_string())
        );
        assert_eq!(karaoke_below_text(&material, 9999, 1, "two"), None);
    }

    #[test]
    fn the_reveal_curve_starts_ends_and_holds_its_handoff() {
        assert_eq!(reveal_progress(0, 1500, false), 0.0);
        assert_eq!(reveal_progress(1500, 1500, false), 1.0);
        assert_eq!(reveal_progress(10_000, 1500, false), 1.0);
        assert_eq!(reveal_progress(5, 0, false), 1.0);
        // At the in-share boundary (20% of 1500) the curve is at its handoff.
        assert!((reveal_progress(300, 1500, false) - 0.7).abs() < 0.02);
        // Monotone across the whole run.
        let mut previous = 0.0;
        for step in 0..=30 {
            let value = reveal_progress(step * 50, 1500, false);
            assert!(
                value >= previous - 1e-6,
                "step {step}: {value} < {previous}"
            );
            previous = value;
        }
    }

    fn started(session: u64, kind: OverlaySessionKind, queue_size: usize) -> LyricsSweepEvent {
        LyricsSweepEvent::SessionStarted {
            session,
            kind,
            queue_size,
            reason: FetchReason::SongChange,
            title: "Song".to_string(),
            artist: "Artist".to_string(),
        }
    }

    #[test]
    fn a_live_block_runs_its_removal_sequence_on_schedule() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(1, OverlaySessionKind::Live, 2), 0);
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 1,
                id: "a".to_string(),
            },
            10,
        );
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 1,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            20,
        );
        // An outcome with no try synthesises its row first.
        manager.apply(
            &LyricsSweepEvent::MissRow {
                session: 1,
                id: "b".to_string(),
            },
            30,
        );
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 1,
                found_ids: vec!["a".to_string()],
            },
            100,
        );
        let block = &manager.blocks[0];
        assert_eq!(block.phase, OverlayPhase::Done);
        assert_eq!(block.found_count, 1);
        assert!(block.had_miss);
        // Done hold is 1250 ms; then the red row leaves first.
        manager.tick(1349);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Done);
        manager.tick(1350);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveReds);
        // One red row: removal starts at once, drained after its 150 step.
        manager.tick(1500);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveReds);
        assert_eq!(manager.blocks[0].rows[1].removing_since_ms, Some(1350));
        // Slot granted as the reds finish; a miss pauses 1250 ms before
        // the hits leave.
        manager.tick(1501);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::PauseBeforeHits);
        manager.tick(2750);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::PauseBeforeHits);
        manager.tick(2751);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHits);
        manager.tick(2752);
        assert_eq!(manager.blocks[0].rows[0].removing_since_ms, Some(2751));
        manager.tick(2951);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::HeaderHold);
        manager.tick(3700);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::HeaderHold);
        manager.tick(3701);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        // Footer at +150, then both header lines together at +300:
        // two steps, and the slot is held until the last ghost
        // finishes at +450 + animation (3701 + 450 + 1500 = 5651).
        manager.tick(3850);
        assert_eq!(manager.blocks[0].header_removed, 0);
        manager.tick(3851);
        assert_eq!(manager.blocks[0].header_removed, 1);
        manager.tick(4000);
        assert_eq!(manager.blocks[0].header_removed, 1);
        manager.tick(4001);
        assert_eq!(manager.blocks[0].header_removed, 2);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        manager.tick(4251);
        assert_eq!(
            manager.blocks[0].phase,
            OverlayPhase::RemoveHeader,
            "the slot released before the deleting ghosts finished"
        );
        manager.tick(5650);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        // Last block: it drops the moment the last header ghost finishes,
        // with no gap-collapse hold (nothing sits below it to move).
        manager.tick(5651);
        assert!(manager.blocks.is_empty());
    }

    #[test]
    fn overlay_animation_is_active_until_the_block_is_gone() {
        let mut manager = OverlayManager::default();
        assert!(!manager.has_animating_block(), "empty overlay asked to repaint");
        manager.apply(&started(7, OverlaySessionKind::CacheHit, 0), 1000);
        assert!(manager.has_animating_block(), "spawned block is not active");
        manager.tick(1500);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedWait);
        assert!(
            !manager.has_animating_block(),
            "cached hold paints no motion"
        );
        manager.tick(4500);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedDespawn);
        assert!(manager.has_animating_block(), "cached despawn animates");
        manager.tick(4500);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedHeaderHold);
        assert!(
            !manager.has_animating_block(),
            "cached header hold paints no motion"
        );
        manager.tick(5250);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        assert!(manager.has_animating_block(), "header ghosts still animate");
        // Cached split: query ghost at +0 and fetching ghost at +250,
        // each 300 ms, so the last one finishes at +550 (5800).
        manager.tick(5799);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        assert!(manager.has_animating_block());
        manager.tick(5800);
        assert!(manager.blocks.is_empty());
        assert!(!manager.has_animating_block(), "dropped block still active");
    }

    /// Only phases whose paint moves geometry or opacity request the 60 fps
    /// cadence; Fetching and every static hold stay on the idle cadence, and
    /// the debug freeze (`no_remove`) never asks for motion repaints.
    #[test]
    fn overlay_motion_repaint_is_limited_to_painted_motion() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(1, OverlaySessionKind::Live, 2), 0);
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 1,
                id: "a".to_string(),
            },
            10,
        );
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Fetching);
        assert!(
            !manager.has_animating_block(),
            "Fetching waits on its sweep, not on 60 fps"
        );
        let motion = [
            OverlayPhase::CachedSpawn,
            OverlayPhase::CachedDespawn,
            OverlayPhase::RemoveReds,
            OverlayPhase::RemoveHits,
            OverlayPhase::RemoveHeader,
            OverlayPhase::Gone,
        ];
        let still = [
            OverlayPhase::Fetching,
            OverlayPhase::Done,
            OverlayPhase::WaitSlot,
            OverlayPhase::PauseBeforeHits,
            OverlayPhase::HeaderHold,
            OverlayPhase::CachedWait,
            OverlayPhase::CachedHeaderHold,
        ];
        for phase in still {
            manager.blocks[0].phase = phase;
            assert!(!manager.has_animating_block(), "{phase:?} is static");
        }
        for phase in motion {
            manager.blocks[0].phase = phase;
            assert!(manager.has_animating_block(), "{phase:?} paints motion");
        }
        manager.no_remove = true;
        for phase in motion {
            manager.blocks[0].phase = phase;
            assert!(
                !manager.has_animating_block(),
                "{phase:?} frozen by no_remove must not repaint"
            );
        }
        manager.no_remove = false;
        manager.blocks[0].phase = OverlayPhase::Done;
        assert!(!manager.has_animating_block());
    }

    /// The debug freeze holds a cache-hit block too: its wait, despawn,
    /// header hold and gone phases never advance while frozen.
    #[test]
    fn a_frozen_cache_block_never_removes_itself() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(7, OverlaySessionKind::CacheHit, 1), 1000);
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 7,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            1001,
        );
        manager.tick(1600);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedWait);
        manager.no_remove = true;
        manager.tick(5000);
        assert_eq!(
            manager.blocks[0].phase,
            OverlayPhase::CachedWait,
            "a frozen cache block entered despawn"
        );
        manager.tick(30_000);
        assert_eq!(manager.blocks.len(), 1, "a frozen cache block was removed");
        manager.no_remove = false;
        manager.tick(30_100);
        assert_ne!(manager.blocks[0].phase, OverlayPhase::CachedWait);
        for step in 0..80 {
            if manager.blocks.is_empty() {
                break;
            }
            manager.tick(30_200 + step * 250);
        }
        assert!(manager.blocks.is_empty(), "the unfrozen block never left");
    }

    #[test]
    fn a_cache_block_spawns_staggered_waits_then_despawns() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(7, OverlaySessionKind::CacheHit, 2), 1000);
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 7,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            1001,
        );
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 7,
                id: "b".to_string(),
                slots: vec![LyricsMode::Unsynced],
            },
            1002,
        );
        let rows: Vec<u64> = manager.blocks[0]
            .rows
            .iter()
            .map(|row| row.born_ms)
            .collect();
        assert_eq!(rows, [1500, 1600]);
        manager.tick(1600);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedWait);
        // 3000 ms on green, then despawn every 250 (no reds), bottom-up.
        manager.tick(4599);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedWait);
        manager.tick(4600);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedDespawn);
        manager.tick(4601);
        assert_eq!(manager.blocks[0].rows[1].removing_since_ms, Some(4600));
        manager.tick(4850);
        assert_eq!(manager.blocks[0].rows[0].removing_since_ms, Some(4850));
        manager.tick(5100);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedHeaderHold);
        // The 750ms cached hold removes the header group at once: query
        // ghost at +0, fetching ghost at +250, each 300 ms (cached cap), so
        // the block is done at +550. Nothing sits below it, so it drops
        // immediately instead of keeping a `Gone` collapse shell.
        manager.tick(5850);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        assert_eq!(
            manager.blocks[0].header_removal_start_ms(1),
            Some(5850),
            "query/bottom line ghost starts immediately"
        );
        assert_eq!(
            manager.blocks[0].header_removal_start_ms(2),
            Some(6100),
            "fetching/top line ghost starts +250 ms"
        );
        manager.tick(6399);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        manager.tick(6400);
        assert!(manager.blocks.is_empty());
    }

    #[test]
    fn a_cached_answer_converts_the_live_block_and_vanishes_without_an_end() {
        // The reported stuck overlay: the queue was known, so the session
        // opened live, then the disk seed answered. The cache start
        // converts that block to the cached timeline, which despawns on
        // its own — no Settled ever arrives (`OverlayManager.js:187`).
        let mut manager = OverlayManager::default();
        manager.apply(&started(21, OverlaySessionKind::Live, 3), 0);
        manager.apply(&started(21, OverlaySessionKind::CacheHit, 2), 100);
        assert_eq!(manager.blocks[0].kind, OverlaySessionKind::CacheHit);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedSpawn);
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 21,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            110,
        );
        manager.apply(
            &LyricsSweepEvent::MissRow {
                session: 21,
                id: "b".to_string(),
            },
            120,
        );
        for step in 0..60 {
            manager.tick(200 + step * 250);
        }
        assert!(
            manager.blocks.is_empty(),
            "the cached block never vanished without an end event"
        );
    }

    #[test]
    fn a_cached_answer_converts_a_cancelled_live_block() {
        // Superseded before any row landed, then the disk seed answers:
        // conversion must not be refused for the cancelled flag, or the
        // Fetching block waits for a settle the cache path never sends
        // until its TTL.
        let mut manager = OverlayManager::default();
        manager.apply(&started(23, OverlaySessionKind::Live, 3), 0);
        manager.apply(&LyricsSweepEvent::Superseded { session: 23 }, 1);
        assert!(manager.blocks[0].cancelled);
        manager.apply(&started(23, OverlaySessionKind::CacheHit, 2), 100);
        assert_eq!(manager.blocks[0].kind, OverlaySessionKind::CacheHit);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedSpawn);
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 23,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            110,
        );
        for step in 0..60 {
            manager.tick(200 + step * 250);
        }
        assert!(
            manager.blocks.is_empty(),
            "the cancelled cached block never vanished"
        );
    }

    #[test]
    fn a_cached_prefetch_block_with_warm_rows_converts_and_despawns_without_a_settle() {
        // The stuck `(prefetch)` overlay: the warm prefetch sweep opened
        // the block live and its rows landed, a painting request promoted
        // it, then the body leg's disk seed answered with a cache-hit
        // start for the same session. Conversion must not be refused for
        // the rows already present: the block becomes the cached block
        // (its header paints `done! [cached] (~~prefetch~~ songChange)`,
        // the CacheHit branch in the header galley) and runs the cached
        // spawn/hold/despawn timeline with no Settled ever arriving, as
        // `OverlayManager.js:187` requires of cached blocks. (A cached
        // block carries no `Finished!` footer in the reference: `end()`
        // returns before `_arm()` sets one, and the paint here likewise
        // reserves the footer for non-cache blocks. The live `Done`
        // footer is the refused-conversion outcome this replaces.)
        let mut manager = OverlayManager::default();
        manager.apply(
            &LyricsSweepEvent::SessionStarted {
                session: 24,
                kind: OverlaySessionKind::Live,
                queue_size: 3,
                reason: FetchReason::Prefetch,
                title: "Song".to_string(),
                artist: "Artist".to_string(),
            },
            0,
        );
        // Warm sweep rows land before the promotion and the body leg.
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 24,
                id: "a".to_string(),
            },
            100,
        );
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 24,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            200,
        );
        manager.apply(
            &LyricsSweepEvent::MissRow {
                session: 24,
                id: "b".to_string(),
            },
            300,
        );
        // The painting request joins the prefetch: promotion relabels it.
        manager.apply(
            &LyricsSweepEvent::ReasonChanged {
                session: 24,
                reason: FetchReason::SongChange,
            },
            400,
        );
        // The body leg's disk seed answers as a cache block.
        manager.apply(&started(24, OverlaySessionKind::CacheHit, 2), 1000);
        let block = &manager.blocks[0];
        assert_eq!(block.kind, OverlaySessionKind::CacheHit);
        assert_eq!(block.phase, OverlayPhase::CachedSpawn);
        assert_eq!(
            block.reason_history,
            [FetchReason::Prefetch, FetchReason::SongChange]
        );
        // Warm rows are kept, restaggered from the conversion.
        let born: Vec<u64> = block.rows.iter().map(|row| row.born_ms).collect();
        assert_eq!(born, [1500, 1600]);
        // The cache answer's own rows follow and update in place.
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 24,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            1000,
        );
        manager.apply(
            &LyricsSweepEvent::MissRow {
                session: 24,
                id: "b".to_string(),
            },
            1000,
        );
        assert_eq!(manager.blocks[0].rows.len(), 2);
        // No Settled is ever applied: the cached timeline alone must
        // carry the block from spawn through despawn to dropped.
        manager.tick(1600);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedWait);
        manager.tick(4599);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedWait);
        manager.tick(4600);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedDespawn);
        manager.tick(4700);
        assert_eq!(manager.blocks[0].rows[1].removing_since_ms, Some(4600));
        assert_eq!(manager.blocks[0].rows[0].removing_since_ms, Some(4700));
        manager.tick(4800);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::CachedHeaderHold);
        manager.tick(5550);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        manager.tick(6099);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHeader);
        manager.tick(6100);
        assert!(
            manager.blocks.is_empty(),
            "the promoted cached prefetch block never despawned without a settle"
        );
    }

    #[test]
    fn a_settled_block_ignores_a_second_end_and_late_rows() {
        // One code, one END (`fetch.js:413`): after the settle the block
        // is closed, so a duplicate settle and stray rows change nothing,
        // and the removal sequence still takes it off screen.
        let mut manager = OverlayManager::default();
        manager.apply(&started(22, OverlaySessionKind::Live, 1), 0);
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 22,
                id: "a".to_string(),
            },
            10,
        );
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 22,
                found_ids: vec![],
            },
            20,
        );
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Done);
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 22,
                found_ids: vec!["a".to_string()],
            },
            30,
        );
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 22,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            40,
        );
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 22,
                id: "late".to_string(),
            },
            50,
        );
        let block = &manager.blocks[0];
        assert_eq!(block.phase, OverlayPhase::Done);
        assert_eq!(block.rows.len(), 1, "a late try resurrected a row");
        assert_eq!(block.rows[0].status, OverlayRowStatus::Miss);
        assert_eq!(block.found_count, 0);
        for step in 0..40 {
            manager.tick(100 + step * 250);
        }
        assert!(manager.blocks.is_empty(), "the settled block never left");
    }

    #[test]
    fn parked_rows_stay_searching_and_misses_only_land_while_searching() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(3, OverlaySessionKind::Live, 2), 0);
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 3,
                id: "a".to_string(),
            },
            1,
        );
        manager.apply(
            &LyricsSweepEvent::Parked {
                session: 3,
                id: "a".to_string(),
            },
            2,
        );
        assert_eq!(
            manager.blocks[0].rows[0].status,
            OverlayRowStatus::Searching
        );
        manager.apply(
            &LyricsSweepEvent::LateRow {
                session: 3,
                id: "a".to_string(),
                slots: vec![],
            },
            3,
        );
        manager.apply(
            &LyricsSweepEvent::MissRow {
                session: 3,
                id: "a".to_string(),
            },
            4,
        );
        assert_eq!(manager.blocks[0].rows[0].status, OverlayRowStatus::Found);
        assert!(!manager.blocks[0].had_miss);
        // A frozen (no-remove) block holds its settled state until TTL.
        manager.no_remove = true;
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 3,
                found_ids: vec!["a".to_string()],
            },
            10,
        );
        manager.tick(100_000);
        assert_eq!(manager.blocks.len(), 1);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Done);
        manager.tick(OVERLAY_TTL_MS + 1);
        assert!(manager.blocks.is_empty());
    }

    #[test]
    fn a_parked_row_stays_searching_until_the_settle_lands_after_its_late_hit() {
        // The reference holds the finish while a provider is parked: the
        // block must not reconcile the row to a miss at `done` time.
        let mut manager = OverlayManager::default();
        manager.apply(&started(9, OverlaySessionKind::Live, 1), 0);
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 9,
                id: "slow".to_string(),
            },
            1,
        );
        manager.apply(
            &LyricsSweepEvent::Parked {
                session: 9,
                id: "slow".to_string(),
            },
            2,
        );
        manager.tick(10_000);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Fetching);
        assert_eq!(
            manager.blocks[0].rows[0].status,
            OverlayRowStatus::Searching
        );
        manager.apply(
            &LyricsSweepEvent::LateRow {
                session: 9,
                id: "slow".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            20_000,
        );
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 9,
                found_ids: vec!["slow".to_string()],
            },
            20_001,
        );
        assert_eq!(manager.blocks[0].rows[0].status, OverlayRowStatus::Found);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Done);
        assert_eq!(manager.blocks[0].found_count, 1);
    }

    #[test]
    fn a_superseded_block_turns_cancelled_and_still_settles() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(4, OverlaySessionKind::Live, 1), 0);
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 4,
                id: "a".to_string(),
            },
            1,
        );
        manager.apply(&LyricsSweepEvent::Superseded { session: 4 }, 2);
        assert!(manager.blocks[0].cancelled);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Fetching);
        // Its own settle still runs the removal sequence.
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 4,
                found_ids: vec![],
            },
            3,
        );
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Done);
        assert!(manager.blocks[0].cancelled);
    }

    #[test]
    fn a_promotion_records_the_reason_history_the_overlay_strikes_through() {
        // `fetch.js:122` + `OverlayManager.js:204`: a live request joining
        // a prefetch relabels the one session; the header strikes the old
        // reason through and keeps the new one plain.
        let mut manager = OverlayManager::default();
        manager.apply(
            &LyricsSweepEvent::SessionStarted {
                session: 5,
                kind: OverlaySessionKind::Live,
                queue_size: 1,
                reason: FetchReason::Prefetch,
                title: "Song".to_string(),
                artist: "Artist".to_string(),
            },
            0,
        );
        manager.apply(
            &LyricsSweepEvent::ReasonChanged {
                session: 5,
                reason: FetchReason::SongChange,
            },
            10,
        );
        // A repeat of the current reason changes nothing.
        manager.apply(
            &LyricsSweepEvent::ReasonChanged {
                session: 5,
                reason: FetchReason::SongChange,
            },
            20,
        );
        let block = &manager.blocks[0];
        assert_eq!(block.reason, FetchReason::SongChange);
        assert_eq!(
            block.reason_history,
            [FetchReason::Prefetch, FetchReason::SongChange]
        );
        assert_eq!(FetchReason::RequestOne.as_str(), "request=one");
        assert_eq!(FetchReason::RequestAll.as_str(), "request=all");
    }

    #[test]
    fn the_settled_footer_takes_the_store_count_and_cancelled_counts_freeze() {
        // Store count at settle wins over the block's found rows
        // (fetch.js:317-325): a parked provider storing after `done`
        // is in the store, hence in the footer.
        let mut manager = OverlayManager::default();
        manager.apply(&started(31, OverlaySessionKind::Live, 3), 0);
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 31,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            1,
        );
        manager.apply_with_store_count(
            &LyricsSweepEvent::Settled {
                session: 31,
                found_ids: vec!["a".to_string()],
            },
            2,
            Some(2),
        );
        assert_eq!(manager.blocks[0].found_count, 2);

        // A superseded block freezes found/searched at supersede time
        // (OverlayManager.js:272-274); its later settle revises neither.
        let mut manager = OverlayManager::default();
        manager.apply(&started(32, OverlaySessionKind::Live, 3), 0);
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 32,
                id: "a".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            1,
        );
        manager.apply(
            &LyricsSweepEvent::Try {
                session: 32,
                id: "b".to_string(),
            },
            2,
        );
        manager.apply(&LyricsSweepEvent::Superseded { session: 32 }, 3);
        assert_eq!(manager.blocks[0].found_count, 1);
        assert_eq!(manager.blocks[0].cancelled_total, 2);
        manager.apply_with_store_count(
            &LyricsSweepEvent::Settled {
                session: 32,
                found_ids: vec!["a".to_string(), "b".to_string()],
            },
            4,
            Some(5),
        );
        assert_eq!(manager.blocks[0].found_count, 1);
        assert_eq!(manager.blocks[0].cancelled_total, 2);
    }

    #[test]
    fn a_non_first_live_block_queues_for_the_slot_250ms_late() {
        // OverlayManager.js:352-368: the delay is decided when the
        // reds are gone (request time), by live-block order then.
        let mut manager = OverlayManager::default();
        manager.apply(&started(41, OverlaySessionKind::Live, 1), 0);
        manager.apply(&started(42, OverlaySessionKind::Live, 1), 100);
        manager.apply(
            &LyricsSweepEvent::StoredRow {
                session: 42,
                id: "x".to_string(),
                slots: vec![LyricsMode::Synced],
            },
            200,
        );
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 42,
                found_ids: vec!["x".to_string()],
            },
            200,
        );
        // Done hold (1250) lapses, no reds: next tick reaches the slot
        // queue and stamps it 250 ms out, the first live block (41)
        // still fetching ahead of it.
        manager.tick(1450);
        manager.tick(1451);
        let block = &manager.blocks[1];
        assert_eq!(block.phase, OverlayPhase::WaitSlot);
        assert_eq!(block.anim_queue_at_ms, Some(1701));
        manager.tick(1700);
        assert_eq!(manager.blocks[1].phase, OverlayPhase::WaitSlot);
        manager.tick(1701);
        assert_eq!(manager.blocks[1].phase, OverlayPhase::PauseBeforeHits);
    }

    #[test]
    fn the_red_to_green_pause_needs_both_hits_and_misses() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(11, OverlaySessionKind::Live, 1), 0);
        manager.apply(
            &LyricsSweepEvent::MissRow {
                session: 11,
                id: "only".to_string(),
            },
            1,
        );
        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 11,
                found_ids: vec![],
            },
            2,
        );
        // Done hold, red removal, then straight to header hold: with no
        // hits there is no pause-before-hits to sit through.
        manager.tick(1252);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveReds);
        manager.tick(1402);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveReds);
        manager.tick(1403);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::PauseBeforeHits);
        manager.tick(1404);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::RemoveHits);
        manager.tick(1405);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::HeaderHold);
    }

    #[test]
    fn a_dropped_block_leaves_a_gap_shell_only_when_another_sits_below() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(51, OverlaySessionKind::Live, 0), 0);
        manager.apply(&started(52, OverlaySessionKind::Live, 0), 10);
        // Finish the top block's header ghosts at 0 + 450 + 1500 = 1950.
        manager.blocks[0].phase = OverlayPhase::RemoveHeader;
        manager.blocks[0].phase_at_ms = 0;
        manager.tick(1950);
        assert_eq!(
            manager.blocks[0].phase,
            OverlayPhase::Gone,
            "a block with a block below keeps a collapsing gap shell"
        );
        assert_eq!(manager.blocks[0].gone_at_ms, Some(1950));
        // The shell's margin collapses over the uncapped 1500 ms deletion
        // curve, even for a cached block whose own animation cap is 300 ms.
        manager.blocks[0].kind = OverlaySessionKind::CacheHit;
        manager.tick(3449);
        assert_eq!(manager.blocks.len(), 2);
        manager.tick(3450);
        assert_eq!(manager.blocks.len(), 1);
        assert_eq!(manager.blocks[0].session, 52, "the block below survives");
    }

    #[test]
    fn a_cached_block_with_a_block_below_keeps_its_gap_shell_for_1500ms() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(61, OverlaySessionKind::Live, 0), 0);
        manager.apply(&started(62, OverlaySessionKind::CacheHit, 0), 10);
        manager.blocks[1].phase = OverlayPhase::RemoveHeader;
        manager.blocks[1].phase_at_ms = 100;
        // Cached block is last (nothing below it): drops at +550, no shell.
        manager.tick(650);
        assert_eq!(manager.blocks.len(), 1);
        assert_eq!(manager.blocks[0].session, 61);

        // Now the cached block is above a live block: its 1500 ms gap shell
        // still runs to +1500 after its own removal finishes.
        let mut manager = OverlayManager::default();
        manager.apply(&started(63, OverlaySessionKind::CacheHit, 0), 0);
        manager.apply(&started(64, OverlaySessionKind::Live, 0), 10);
        manager.blocks[0].phase = OverlayPhase::RemoveHeader;
        manager.blocks[0].phase_at_ms = 0;
        manager.tick(550);
        assert_eq!(manager.blocks[0].phase, OverlayPhase::Gone);
        assert_eq!(manager.blocks[0].gone_at_ms, Some(550));
        manager.tick(2049);
        assert_eq!(manager.blocks.len(), 2);
        manager.tick(2050);
        assert_eq!(manager.blocks.len(), 1);
        assert_eq!(manager.blocks[0].session, 64);
    }

    #[test]
    fn header_and_footer_creation_motion_is_reported_by_the_clocked_check() {
        let mut manager = OverlayManager::default();
        manager.apply(&started(71, OverlaySessionKind::Live, 0), 1000);
        assert!(!manager.has_animating_block(), "no phase motion yet");
        assert!(manager.has_animating_block_at(1000));
        assert!(manager.has_animating_block_at(2499));
        assert!(!manager.has_animating_block_at(2500));

        manager.apply(
            &LyricsSweepEvent::Settled {
                session: 71,
                found_ids: vec![],
            },
            3000,
        );
        assert_eq!(manager.blocks[0].footer_born_ms, Some(3000));
        assert!(
            manager.has_animating_block_at(4499),
            "the footer still slides in for 1500 ms after Done"
        );
        assert!(!manager.has_animating_block_at(4500));
    }
}
