//! The Ctrl+K quick search: its state, debounce and keyboard navigation.
//! Drawing lives in `ui::palette`.

use std::time::{Duration, Instant};

use crate::api::models::{Artist, ArtistRef, SearchResults, Track};

/// A pause in typing before the query is sent.
pub const DEBOUNCE: Duration = Duration::from_millis(150);
/// How long closed results wait for a quick reopen.
pub const RESTORE_FOR: Duration = Duration::from_secs(2);
/// Under this width the songs column reads badly and folds its tail.
pub const SONGS_NEED_WIDTH: f32 = 300.0;
/// The songs shown while the column is folded.
pub const FOLDED_SONGS: usize = 4;
/// How many of Spotify's top songs may earn a direct-match promotion.
pub const DIRECT_MATCH_DEPTH: usize = 3;

/// Where the keyboard is in the palette.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    #[default]
    Field,
    BestBet,
    Songs,
    Artists,
}

/// The keyboard position, and the index each list left behind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Nav {
    pub focus: Focus,
    pub song: usize,
    pub artist: usize,
}

impl Nav {
    /// The first Down from the field lands on the best bet when there is one,
    /// then the two lists; from the best bet it reaches the first song.
    pub fn down(&mut self, songs: usize, artists: usize, best_bet: bool) {
        match self.focus {
            Focus::Field if best_bet => self.focus = Focus::BestBet,
            Focus::Field | Focus::BestBet => {
                if songs > 0 {
                    self.focus = Focus::Songs;
                    self.song = 0;
                } else if artists > 0 {
                    self.focus = Focus::Artists;
                    self.artist = 0;
                }
            }
            Focus::Songs if songs > 0 => self.song = (self.song + 1).min(songs - 1),
            Focus::Songs => {}
            Focus::Artists if artists > 0 => self.artist = (self.artist + 1).min(artists - 1),
            Focus::Artists => {}
        }
    }

    /// Up from the first song reaches the best bet, and from there the field.
    pub fn up(&mut self, best_bet: bool) {
        match self.focus {
            Focus::Field => {}
            Focus::BestBet => self.focus = Focus::Field,
            Focus::Songs if self.song > 0 => self.song -= 1,
            Focus::Songs => {
                self.focus = if best_bet {
                    Focus::BestBet
                } else {
                    Focus::Field
                };
            }
            Focus::Artists if self.artist > 0 => self.artist -= 1,
            Focus::Artists => self.focus = Focus::Field,
        }
    }

    /// Right from the songs reaches the artists list at the index it had.
    pub fn right(&mut self, artists: usize) {
        if self.focus == Focus::Songs && artists > 0 {
            self.focus = Focus::Artists;
            self.artist = self.artist.min(artists - 1);
        }
    }

    /// Left from the artists returns to the songs list at the index it had.
    pub fn left(&mut self, songs: usize) {
        if self.focus == Focus::Artists && songs > 0 {
            self.focus = Focus::Songs;
            self.song = self.song.min(songs - 1);
        }
    }
}

/// Everything the palette remembers between frames. Query and results outlive
/// closing by [`RESTORE_FOR`]; nothing is written to the search history.
#[derive(Default)]
pub struct State {
    pub open: bool,
    pub query: String,
    pub committed: String,
    pub serial: u64,
    pub results: Option<crate::api::models::SearchResults>,
    pub error: Option<String>,
    pub pending: bool,
    pub typed_at: Option<Instant>,
    pub closed_at: Option<Instant>,
    /// The field asks for focus on the next frame.
    pub focus_field: bool,
    /// The egui widget that had focus before the palette opened.
    pub focus_before: Option<egui::Id>,
    pub nav: Nav,
    pub expanded: bool,
    /// A song row's context menu was drawn this frame, so the palette's
    /// keys stood down for it. Reset as the palette draws each frame.
    pub menu_open: bool,
}

impl State {
    /// Opens, restoring nothing whose two seconds have passed.
    pub fn open(&mut self, now: Instant, focus_before: Option<egui::Id>) {
        if self
            .closed_at
            .is_some_and(|closed| now.duration_since(closed) >= RESTORE_FOR)
        {
            self.clear();
        }
        self.open = true;
        self.closed_at = None;
        self.focus_before = focus_before;
        self.focus_field = true;
        self.nav = Nav::default();
        self.expanded = false;
        if !self.query.trim().is_empty() && self.results.is_none() {
            // A reopen after an answer was dropped asks again once the field
            // settles, so the kept query is not left blank.
            self.typed_at = Some(now);
        }
    }

    /// Closes but keeps the query and results for a quick reopen.
    pub fn close(&mut self, now: Instant) {
        self.open = false;
        self.menu_open = false;
        self.closed_at = Some(now);
        self.pending = false;
        self.typed_at = None;
        self.serial = self.serial.wrapping_add(1);
    }

    /// A keystroke starts a newer query, so nothing older may land.
    pub fn typed(&mut self, now: Instant) {
        self.serial = self.serial.wrapping_add(1);
        self.committed.clear();
        self.results = None;
        self.error = None;
        self.pending = false;
        self.typed_at = (!self.query.trim().is_empty()).then_some(now);
    }

    /// Whether the pause since the last keystroke has passed.
    pub fn due(&self, now: Instant) -> bool {
        self.typed_at
            .is_some_and(|typed| now.duration_since(typed) >= DEBOUNCE)
    }

    /// Commits the query to send. Returns the serial to ask under.
    pub fn commit(&mut self, query: String) -> Option<u64> {
        let query = query.trim().to_string();
        if query.is_empty() || query == self.committed {
            return None;
        }
        self.committed = query;
        self.typed_at = None;
        self.error = None;
        self.results = None;
        self.pending = true;
        Some(self.serial)
    }

    /// Clears kept results a little after closing.
    pub fn expire(&mut self, now: Instant) -> bool {
        if self.open
            || !self
                .closed_at
                .is_some_and(|closed| now.duration_since(closed) >= RESTORE_FOR)
        {
            return false;
        }
        self.clear();
        true
    }

    pub fn clear(&mut self) {
        self.query.clear();
        self.committed.clear();
        self.results = None;
        self.error = None;
        self.pending = false;
        self.typed_at = None;
        self.closed_at = None;
        self.nav = Nav::default();
        self.expanded = false;
    }
}

/// The item that deserves the top of the palette.
#[derive(Clone, Debug, PartialEq)]
pub enum BestBet {
    Artist(Artist),
    Track(Track),
}

/// Lowercase, map l33t digits to letters, then keep only a-z.
pub fn normalise(text: &str) -> String {
    text.chars()
        .flat_map(|ch| match ch {
            '0' => Some('o'),
            '1' => Some('l'),
            '3' => Some('e'),
            '4' => Some('a'),
            '5' => Some('s'),
            '6' => Some('g'),
            '7' => Some('t'),
            '8' => Some('b'),
            other => Some(other),
        })
        .filter_map(|ch| {
            let ch = ch.to_ascii_lowercase();
            ch.is_ascii_lowercase().then_some(ch)
        })
        .collect()
}

/// A song title without the words that name one version of it. Digits stay
/// so "blink-182" and "1979" keep their shape.
pub fn title_base(title: &str) -> String {
    let lower = title.to_lowercase();
    let mut text = strip_version_brackets(&lower);
    if let Some(cut) = feat_start(&text) {
        text.truncate(cut);
    }
    let kept: Vec<&str> = text
        .split(['-', '–', '—'])
        .enumerate()
        .take_while(|(index, part)| *index == 0 || !has_version_marker(part))
        .map(|(_, part)| part)
        .collect();
    let mut text = kept.join(" ");
    loop {
        let words: Vec<&str> = text.split_whitespace().collect();
        let Some(last) = words.last() else {
            break;
        };
        if has_version_marker(last) {
            let keep = words.len() - 1;
            text = words[..keep].join(" ");
        } else if words.len() >= 2
            && has_version_marker(&format!("{} {}", words[words.len() - 2], last))
        {
            let keep = words.len() - 2;
            text = words[..keep].join(" ");
        } else {
            break;
        }
    }
    text.chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect()
}

const VERSION_MARKERS: &[&str] = &[
    "remaster",
    "remastered",
    "live",
    "sped up",
    "slowed",
    "radio edit",
    "explicit",
    "deluxe",
    "version",
    "remix",
    "acoustic",
    "instrumental",
    "extended",
    "mono",
    "stereo",
];

fn has_version_marker(text: &str) -> bool {
    let lower = text.to_lowercase();
    VERSION_MARKERS
        .iter()
        .any(|marker| contains_word(&lower, marker))
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(found) = haystack[from..].find(needle) {
        let start = from + found;
        let end = start + needle.len();
        let before = haystack[..start].chars().next_back();
        let after = haystack[end..].chars().next();
        if before.is_none_or(|ch| !ch.is_alphanumeric())
            && after.is_none_or(|ch| !ch.is_alphanumeric())
        {
            return true;
        }
        from = start + needle.len().max(1);
        if from >= haystack.len() {
            break;
        }
    }
    false
}

/// Keep bracketed words that are part of the title, drop bracketed versions.
fn strip_version_brackets(text: &str) -> String {
    let mut out = String::new();
    let mut buffer = String::new();
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '(' | '[' | '{' => {
                if depth == 0 {
                    buffer.clear();
                } else {
                    buffer.push(ch);
                }
                depth += 1;
            }
            ')' | ']' | '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if !has_version_marker(&buffer) {
                        out.push(' ');
                        out.push_str(&buffer);
                        out.push(' ');
                    }
                } else {
                    buffer.push(ch);
                }
            }
            _ if depth > 0 => buffer.push(ch),
            _ => out.push(ch),
        }
    }
    if depth > 0 {
        out.push_str(&buffer);
    }
    out
}

fn feat_start(text: &str) -> Option<usize> {
    for (index, _ch) in text.char_indices() {
        if index > 0 {
            let before = text[..index].chars().next_back();
            if before.is_some_and(|ch| ch.is_alphanumeric()) {
                continue;
            }
        }
        let rest = &text[index..];
        let word = if rest.starts_with("feat") {
            4
        } else if rest.starts_with("ft") {
            2
        } else {
            continue;
        };
        let after = index + word;
        let next = text[after..].chars().next();
        if next.is_none_or(|ch| !ch.is_alphanumeric()) {
            return Some(index);
        }
    }
    None
}

/// `1 - levenshtein(a, b) / max(len)`, and 1.0 for equal strings.
pub fn similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    let longest = a.chars().count().max(b.chars().count());
    if longest == 0 {
        return 1.0;
    }
    1.0 - levenshtein(a, b) as f32 / longest as f32
}

/// Edit distance over chars, written here so no crate is added.
fn levenshtein(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for (row, left) in a.chars().enumerate() {
        let mut current = Vec::with_capacity(b.len() + 1);
        current.push(row + 1);
        for (column, right) in b.iter().enumerate() {
            let replace = previous[column] + usize::from(left != *right);
            let delete = current[column] + 1;
            let insert = previous[column + 1] + 1;
            current.push(replace.min(delete).min(insert));
        }
        previous = current;
    }
    previous[b.len()]
}

/// 0 for an exact title match, 1 for an exact artist match, 2 otherwise.
/// Both sides are compared through [`normalise`].
fn direct_match_rank(query: &str, track: &Track) -> u8 {
    if normalise(&track.name) == query {
        0
    } else if track
        .artists
        .iter()
        .any(|artist| normalise(&artist.name) == query)
    {
        1
    } else {
        2
    }
}

/// Promote exact matches within Spotify's first [`DIRECT_MATCH_DEPTH`] songs:
/// title matches first, then artist matches, each in Spotify order. Every
/// other song keeps its Spotify order.
pub fn prioritise(query: &str, results: &mut SearchResults) {
    let query = normalise(query.trim());
    if query.is_empty() {
        return;
    }
    let Some(page) = results.tracks.as_mut() else {
        return;
    };
    let depth = page.items.len().min(DIRECT_MATCH_DEPTH);
    let mut sources: Vec<Option<Track>> = std::mem::take(&mut page.items)
        .into_iter()
        .map(Some)
        .collect();
    let mut order: Vec<usize> = (0..sources.len()).collect();
    order[..depth].sort_by_key(|&index| {
        sources[index]
            .as_ref()
            .map_or(2, |track| direct_match_rank(&query, track))
    });
    page.items = order
        .into_iter()
        .filter_map(|index| sources[index].take())
        .collect();
}

/// Final rule: an exact title match in Spotify's top songs, then an artist
/// whose name is close enough, then a consensus artist when the two signals
/// name different artists, then Spotify's first song.
pub fn best_bet(query: &str, results: &SearchResults) -> Option<BestBet> {
    let tracks: &[Track] = results
        .tracks
        .as_ref()
        .map_or(&[], |page| page.items.as_slice());
    let artists: &[Artist] = results
        .artists
        .as_ref()
        .map_or(&[], |page| page.items.as_slice());
    let query = normalise(query.trim());
    if query.is_empty() {
        return None;
    }
    if let Some(track) = tracks
        .iter()
        .take(DIRECT_MATCH_DEPTH)
        .find(|track| direct_match_rank(&query, track) == 0)
    {
        return Some(BestBet::Track(track.clone()));
    }
    let threshold = if query.chars().count() < 5 {
        0.60
    } else {
        0.80
    };
    let name_match = best_artist_match(&query, artists)
        .filter(|(_, score, _)| *score >= threshold)
        .map(|(_, score, artist)| (score, artist));
    let consensus = consensus_artist(tracks, artists);
    match (name_match, consensus) {
        (Some((_, artist)), None) => Some(BestBet::Artist(artist.clone())),
        (None, Some(artist)) => Some(BestBet::Artist(artist)),
        (Some((score, artist)), Some(consensus))
            if normalise(&artist.name) != normalise(&consensus.name) =>
        {
            let consensus_score = similarity(&query, &normalise(&consensus.name));
            if consensus_score > score {
                Some(BestBet::Artist(consensus))
            } else {
                Some(BestBet::Artist(artist.clone()))
            }
        }
        (Some((_, artist)), Some(_)) => Some(BestBet::Artist(artist.clone())),
        (None, None) => tracks.first().cloned().map(BestBet::Track),
    }
}

/// Rule A: three of the first five songs name one artist, and those songs
/// span at least two titles, so versions of one song cannot vote an artist in.
fn consensus_artist(tracks: &[Track], artists: &[Artist]) -> Option<Artist> {
    let first: Vec<&Track> = tracks.iter().take(5).collect();
    if first.len() < 3 {
        return None;
    }
    // Candidate order: the returned artists, then where a track first names
    // an artist the search did not return.
    let mut names: Vec<String> = Vec::new();
    for artist in artists {
        let name = normalise(&artist.name);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    for track in &first {
        for artist in &track.artists {
            let name = normalise(&artist.name);
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    let mut counts = vec![0usize; names.len()];
    let mut bases: Vec<std::collections::BTreeSet<String>> = vec![Default::default(); names.len()];
    for track in &first {
        let mut seen: Vec<usize> = Vec::new();
        for artist in &track.artists {
            let name = normalise(&artist.name);
            if let Some(index) = names.iter().position(|candidate| *candidate == name)
                && !seen.contains(&index)
            {
                counts[index] += 1;
                bases[index].insert(title_base(&track.name));
                seen.push(index);
            }
        }
    }
    let (index, _) = counts
        .iter()
        .enumerate()
        .filter(|(index, count)| **count >= 3 && bases[*index].len() >= 2)
        .max_by_key(|(index, count)| (**count, std::cmp::Reverse(*index)))?;
    let name = &names[index];
    if let Some(artist) = artists
        .iter()
        .find(|artist| normalise(&artist.name) == *name)
    {
        return Some(artist.clone());
    }
    for track in &first {
        for reference in &track.artists {
            if normalise(&reference.name) == *name {
                return Some(artist_from_reference(reference, track));
            }
        }
    }
    None
}

fn best_artist_match<'a>(query: &str, artists: &'a [Artist]) -> Option<(usize, f32, &'a Artist)> {
    artists
        .iter()
        .enumerate()
        .map(|(index, artist)| (index, similarity(query, &normalise(&artist.name)), artist))
        .max_by(|(left_index, left, _), (right_index, right, _)| {
            left.total_cmp(right)
                .then_with(|| right_index.cmp(left_index))
        })
}

fn artist_from_reference(reference: &ArtistRef, track: &Track) -> Artist {
    Artist {
        id: reference.id.clone().unwrap_or_default(),
        name: reference.name.clone(),
        uri: reference.uri.clone().unwrap_or_else(|| {
            format!(
                "spotify:artist:{}",
                reference.id.clone().unwrap_or_default()
            )
        }),
        images: track
            .album
            .as_ref()
            .map_or(Vec::new(), |album| album.images.clone()),
        ..Artist::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::Page;

    fn page<T>(items: Vec<T>) -> Page<T> {
        Page {
            items,
            total: 0,
            limit: 0,
            offset: 0,
            next: None,
        }
    }

    fn artist(name: &str) -> Artist {
        Artist {
            id: normalise(name),
            name: name.into(),
            uri: format!("spotify:artist:{}", normalise(name)),
            ..Artist::default()
        }
    }

    fn song(title: &str, artist_name: &str) -> Track {
        Track {
            name: title.into(),
            uri: format!("spotify:track:{}", title_base(title)),
            artists: vec![ArtistRef {
                name: artist_name.into(),
                ..ArtistRef::default()
            }],
            ..Track::default()
        }
    }

    fn results(tracks: Vec<Track>, artists: Vec<Artist>) -> SearchResults {
        SearchResults {
            tracks: Some(page(tracks)),
            artists: Some(page(artists)),
            ..SearchResults::default()
        }
    }

    #[test]
    fn normalisation_maps_l33t_and_drops_punctuation() {
        assert_eq!(normalise("6arely"), "garely");
        assert_eq!(normalise("Radiohead!"), "radiohead");
        assert_eq!(normalise("B1ack 7ea"), "blacktea");
    }

    #[test]
    fn title_bases_remove_version_words() {
        assert_eq!(title_base("Song (Remastered 2011)"), "song");
        assert_eq!(title_base("Song - Live at Wembley"), "song");
        assert_eq!(title_base("Song [Sped Up]"), "song");
        assert_eq!(title_base("Song (feat. Guest)"), "song");
        assert_eq!(title_base("Song - Radio Edit"), "song");
        assert_eq!(title_base("Song (Acoustic)"), "song");
        assert_eq!(title_base("Song Remastered"), "song");
        assert_eq!(title_base("1979"), "1979");
        assert_eq!(title_base("Spider-Man (Theme)"), "spidermantheme");
    }

    #[test]
    fn similarity_meets_its_thresholds_on_both_sides() {
        // Above 0.80: one edit in eight.
        assert!(similarity("abcdefgh", "abcdefgx") >= 0.80);
        // Below 0.80: three edits in eight.
        assert!(similarity("abcdefgh", "abcdexxx") < 0.80);
        // A short query uses 0.60: one edit in three.
        assert!(similarity("abc", "abd") >= 0.60);
        assert!(similarity("abc", "axx") < 0.60);
        assert_eq!(similarity("radiohead", "radiohead"), 1.0);
    }

    #[test]
    fn versions_of_one_song_do_not_elect_an_artist() {
        let found = results(
            vec![
                song("Song (Remastered)", "Someone Unrelated"),
                song("Song - Live", "Someone Unrelated"),
                song("Song (Sped Up)", "Someone Unrelated"),
                song("Song (Slowed)", "Someone Unrelated"),
                song("Song (Radio Edit)", "Someone Unrelated"),
            ],
            vec![artist("Someone Unrelated")],
        );
        assert_eq!(
            best_bet("Song", &found),
            Some(BestBet::Track(song(
                "Song (Remastered)",
                "Someone Unrelated"
            )))
        );
    }

    #[test]
    fn three_distinct_titles_by_one_artist_elect_that_artist() {
        let found = results(
            vec![
                song("One", "Portishead"),
                song("Two", "Portishead"),
                song("Three", "Portishead"),
                song("Four", "Portishead"),
                song("Five", "Portishead"),
            ],
            vec![artist("Portishead")],
        );
        assert_eq!(
            best_bet("portishead", &found),
            Some(BestBet::Artist(artist("Portishead")))
        );
    }

    #[test]
    fn three_of_five_by_one_artist_with_distinct_titles_elect_the_artist() {
        let found = results(
            vec![
                song("One", "Portishead"),
                song("Two", "Portishead"),
                song("Three", "Portishead"),
                song("Four", "Radiohead"),
                song("Five", "Radiohead"),
            ],
            vec![artist("Portishead"), artist("Radiohead")],
        );
        assert_eq!(
            best_bet("portishead", &found),
            Some(BestBet::Artist(artist("Portishead")))
        );
    }

    #[test]
    fn two_of_five_is_not_consensus() {
        let found = results(
            vec![
                song("One", "Portishead"),
                song("Two", "Portishead"),
                song("Three", "Radiohead"),
                song("Four", "Radiohead"),
                song("Five", "Massive Attack"),
            ],
            vec![artist("Massive Attack")],
        );
        assert_eq!(
            best_bet("portishead", &found),
            Some(BestBet::Track(song("One", "Portishead")))
        );
    }

    #[test]
    fn no_artist_match_returns_the_first_track_even_when_a_later_title_is_closer() {
        let found = results(
            vec![
                song("Something Else", "A"),
                song("Avocado", "B"),
                song("Aardvark", "C"),
            ],
            vec![artist("Nobody Here")],
        );
        assert_eq!(
            best_bet("avoc", &found),
            Some(BestBet::Track(song("Something Else", "A")))
        );
    }

    #[test]
    fn a_typo_in_the_artist_name_returns_the_artist() {
        let found = results(vec![song("Airbag", "Radiohead")], vec![artist("Radiohead")]);
        assert_eq!(
            best_bet("radiohesd", &found),
            Some(BestBet::Artist(artist("Radiohead")))
        );
    }

    #[test]
    fn a_short_query_still_uses_the_060_threshold() {
        let found = results(vec![song("Unrelated", "Someone")], vec![artist("abd")]);
        assert_eq!(
            best_bet("abc", &found),
            Some(BestBet::Artist(artist("abd")))
        );
    }

    #[test]
    fn consensus_with_a_weak_artist_name_returns_the_artist() {
        // 0.7 against the name: below the 0.80 threshold, but the songs agree.
        let found = results(
            vec![
                song("One", "abcdefgxxx"),
                song("Two", "abcdefgxxx"),
                song("Three", "abcdefgxxx"),
                song("Four", "abcdefgxxx"),
                song("Five", "abcdefgxxx"),
            ],
            vec![artist("abcdefgxxx")],
        );
        assert_eq!(
            best_bet("abcdefghij", &found),
            Some(BestBet::Artist(artist("abcdefgxxx")))
        );
    }

    #[test]
    fn when_name_and_consensus_differ_the_higher_similarity_wins() {
        let found = results(
            vec![
                song("One", "Radiohead"),
                song("Two", "Radiohead"),
                song("Three", "Radiohead"),
                song("Four", "Portishead"),
                song("Five", "Portishead"),
            ],
            vec![artist("Radiohead"), artist("Portishead")],
        );
        // The name match is exact, the consensus artist is farther away.
        assert_eq!(
            best_bet("portishead", &found),
            Some(BestBet::Artist(artist("Portishead")))
        );
    }

    fn ordered(found: &SearchResults, query: &str) -> Vec<String> {
        let mut found = found.clone();
        prioritise(query, &mut found);
        found
            .tracks
            .expect("tracks")
            .items
            .into_iter()
            .map(|track| format!("{} / {}", track.name, track.artist_names()))
            .collect()
    }

    #[test]
    fn exact_title_match_outranks_exact_artist_match() {
        let found = results(
            vec![
                song("Glory Box", "Portishead"),
                song("Portishead", "Nobody"),
            ],
            vec![artist("Portishead")],
        );
        assert_eq!(
            ordered(&found, "PORTISHEAD"),
            vec!["Portishead / Nobody", "Glory Box / Portishead"]
        );
        assert_eq!(
            best_bet("PORTISHEAD", &found),
            Some(BestBet::Track(song("Portishead", "Nobody")))
        );
    }

    #[test]
    fn direct_match_priority_stops_after_the_spotify_top_three() {
        let found = results(
            vec![
                song("Warmup", "Nobody"),
                song("Song", "Target"),
                song("Filler", "Nobody"),
                song("Target", "Late"),
            ],
            vec![artist("Target")],
        );
        assert_eq!(
            ordered(&found, "target"),
            vec![
                "Song / Target",
                "Warmup / Nobody",
                "Filler / Nobody",
                "Target / Late",
            ]
        );
        assert_eq!(
            best_bet("target", &found),
            Some(BestBet::Artist(artist("Target")))
        );
    }

    #[test]
    fn exact_title_match_ignores_case_spacing_and_punctuation() {
        let found = results(
            vec![
                song("Warmup", "Nobody"),
                song("  bOhEmIaN   RhApSoDy! ", "Queen"),
            ],
            vec![],
        );
        assert_eq!(
            ordered(&found, "Bohemian Rhapsody"),
            vec!["  bOhEmIaN   RhApSoDy!  / Queen", "Warmup / Nobody"]
        );
        assert_eq!(
            best_bet("BOHEMIAN RHAPSODY", &found),
            Some(BestBet::Track(song(
                "  bOhEmIaN   RhApSoDy! ",
                "Queen"
            )))
        );
    }

    #[test]
    fn direct_matches_keep_their_spotify_order_within_each_group() {
        let found = results(
            vec![
                song("Target!", "First"),
                song("Song", "Target"),
                song("target", "Second"),
            ],
            vec![],
        );
        assert_eq!(
            ordered(&found, "target"),
            vec![
                "Target! / First",
                "target / Second",
                "Song / Target",
            ]
        );
    }

    #[test]
    fn songs_without_a_direct_match_keep_spotify_order() {
        let found = results(
            vec![
                song("First", "Alpha"),
                song("Second", "Beta"),
                song("Third", "Gamma"),
                song("Fourth", "Delta"),
            ],
            vec![],
        );
        assert_eq!(
            ordered(&found, "zzz"),
            vec![
                "First / Alpha",
                "Second / Beta",
                "Third / Gamma",
                "Fourth / Delta",
            ]
        );
    }

    #[test]
    fn only_versions_of_one_song_leave_a_single_title_base() {
        assert_eq!(title_base("Song (Remastered)"), title_base("Song - Live"));
        assert_eq!(title_base("Song [Slowed]"), "song");
    }

    #[test]
    fn down_reaches_the_best_bet_then_the_first_song_and_right_remembers_the_artists_index() {
        let mut nav = Nav::default();
        nav.down(5, 4, true);
        assert_eq!(nav.focus, Focus::BestBet);
        nav.down(5, 4, true);
        assert_eq!((nav.focus, nav.song), (Focus::Songs, 0));
        nav.down(5, 4, true);
        assert_eq!((nav.focus, nav.song), (Focus::Songs, 1));
        nav.up(true);
        assert_eq!((nav.focus, nav.song), (Focus::Songs, 0));
        nav.up(true);
        assert_eq!(nav.focus, Focus::BestBet);
        nav.up(true);
        assert_eq!(nav.focus, Focus::Field);
        nav.down(5, 4, true);
        nav.down(5, 4, true);
        nav.right(4);
        nav.down(5, 4, true);
        nav.down(5, 4, true);
        assert_eq!((nav.focus, nav.artist), (Focus::Artists, 2));
        nav.left(5);
        assert_eq!((nav.focus, nav.song), (Focus::Songs, 0));
        nav.right(4);
        assert_eq!((nav.focus, nav.artist), (Focus::Artists, 2));
    }

    #[test]
    fn without_a_best_bet_down_goes_straight_to_the_first_song() {
        let mut nav = Nav::default();
        nav.down(5, 4, false);
        assert_eq!((nav.focus, nav.song), (Focus::Songs, 0));
        nav.up(false);
        assert_eq!(nav.focus, Focus::Field);
    }

    #[test]
    fn up_from_the_first_song_reaches_the_best_bet() {
        let mut nav = Nav::default();
        nav.down(5, 2, true);
        nav.down(5, 2, true);
        assert_eq!((nav.focus, nav.song), (Focus::Songs, 0));
        nav.up(true);
        assert_eq!(nav.focus, Focus::BestBet);
        nav.up(true);
        assert_eq!(nav.focus, Focus::Field);
    }

    #[test]
    fn a_new_query_supersedes_an_answer_still_in_flight() {
        let now = Instant::now();
        let mut state = State::default();
        state.query = "portis".into();
        state.open(now, None);
        let first = state.commit("portis".into()).expect("a serial");
        let typed = state.serial;
        state.query = "portishead".into();
        state.typed(now);
        assert_ne!(state.serial, typed);
        assert!(state.committed.is_empty(), "the old answer has no owner");
        assert!(!state.due(now + Duration::from_millis(149)));
        assert!(state.due(now + crate::quick_search::DEBOUNCE));
        assert_eq!(state.commit("portishead".into()), Some(state.serial));
        assert_ne!(first, state.serial);
    }

    #[test]
    fn a_closed_palette_keeps_its_results_for_two_seconds() {
        let now = Instant::now();
        let mut state = State::default();
        state.query = "radiohead".into();
        state.open(now, None);
        state.close(now);
        assert!(!state.expire(now + Duration::from_millis(1999)));
        assert_eq!(state.query, "radiohead");
        assert!(state.expire(now + RESTORE_FOR));
        assert!(state.query.is_empty());
    }
}
