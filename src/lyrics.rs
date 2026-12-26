//! Lyrics for the playing track, from Spotify, a local file or LRCLIB.
//!
//! [LRCLIB](https://lrclib.net) provides plain and LRC-synced lyrics without an
//! account or key. Spotifast tries Spotify's transcription first when the
//! playback session is signed in, then LRCLIB.
//!
//! Matching starts with an exact lookup, then ranks search results. Track
//! length is the strongest signal for distinguishing versions with the same
//! title.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

const API: &str = "https://lrclib.net/api";
/// Lyrics do not change; a cached answer is good for this long.
const CACHE_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A cached "none" is good for this long. Spotify's may be wrong and costs a
/// look at LRCLIB every time; LRCLIB's changes as people upload new songs.
const NONE_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A candidate this far from the playing track's length is another
/// recording, however well the names match.
const MAX_DRIFT_SECS: f64 = 30.0;
/// LRCLIB answers about one request a second and says how long to wait.
/// A search right after a missed exact lookup often lands in that second.
const RATE_LIMIT_RETRIES: u32 = 3;
const SERVICE_RETRIES: u32 = 1;
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(20);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Any longer and the song may have moved on; the error shows instead,
/// and a click on it asks again.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(5);

/// Track metadata used for lyrics lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub artist: String,
    pub title: String,
    pub album: String,
    pub duration_ms: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    /// When the line starts; `None` in lyrics that carry no timing.
    pub at_ms: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    /// Every line has a time, so the panel can follow the song.
    pub synced: bool,
    /// The database knows there are no words.
    pub instrumental: bool,
}

impl Lyrics {
    /// The line being sung at `position_ms`, or `None` before the first one
    /// starts and for lyrics without timing.
    pub fn active_line(&self, position_ms: u32) -> Option<usize> {
        if !self.synced {
            return None;
        }
        let started = self
            .lines
            .partition_point(|line| line.at_ms.is_some_and(|at| at <= position_ms));
        started.checked_sub(1)
    }
}

/// Whether `text` carries no words: empty, or the `♪` a timed source puts
/// where the band plays on. Such a line is a pause the view can dot through.
pub fn is_pause_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.is_empty() || trimmed == "\u{266a}"
}

/// One of the three lyric data slots a fetched result can fill. The tabs in
/// the lyrics view select between these; which one is shown is derived from
/// an explicit choice, a persisted lock, then this order.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum LyricsMode {
    Karaoke,
    #[default]
    Synced,
    Unsynced,
}

impl LyricsMode {
    /// Every mode, in auto-derivation priority order.
    pub const ALL: [Self; 3] = [Self::Karaoke, Self::Synced, Self::Unsynced];

    /// The wire name (`slot` in server payloads and events).
    pub fn name(self) -> &'static str {
        match self {
            Self::Karaoke => "karaoke",
            Self::Synced => "synced",
            Self::Unsynced => "unsynced",
        }
    }

    /// The mode a wire name says, if it is one of the three.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }
}

/// One line of a synced or unsynced slot, as the lyric server sends it:
/// timed lines carry `at_ms` (and maybe an end), plain ones do not.
/// `original_text` is set on translation lines, where `text` is the
/// translation and the original words belong underneath or alongside.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotLine {
    #[serde(default)]
    pub at_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_at_ms: Option<u32>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_text: Option<String>,
}

/// One timed word of a karaoke line. `duration_ms` is how long the word is
/// sung for, not when it starts: word starts accumulate from the line's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KaraokeWord {
    pub text: String,
    pub duration_ms: u32,
}

/// One line of the karaoke slot: words with durations, wiped as it is sung.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KaraokeLine {
    pub at_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_at_ms: Option<u32>,
    pub words: Vec<KaraokeWord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub performer: Option<String>,
}

impl KaraokeLine {
    /// The line's words joined: what the line says, without the timing.
    pub fn plain_text(&self) -> String {
        self.words.iter().map(|word| word.text.as_str()).collect()
    }
}

/// A translation embedded in a server result (the NetEase shape): lines
/// aligned with the slot they translate, each carrying its original text.
/// Languages a server merely advertises (`translation_available`) have no
/// lines here and nothing to show until the lyrics are embedded.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Translation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    pub lines: Vec<SlotLine>,
}

/// One fetched lyrics result: whatever slots the source filled, and who it
/// came from. A slot is `None` (or defensively empty) when the source had
/// nothing for it; a result with no slot filled is a miss, never stored.
///
/// `instrumental` is a result-level flag only the data fallback sets (a
/// local file's or LRCLIB's say-so); server results leave it unset, so an
/// all-empty server payload reads as "No lyrics", never "Instrumental".
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchedLyrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub karaoke: Option<Vec<KaraokeLine>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synced: Option<Vec<SlotLine>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsynced: Option<Vec<SlotLine>>,
    /// The provider's display name (`"Musixmatch"`), for the Providers menu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// The provider's lowercase id (`"musixmatch"`), the store key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copyright: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instrumental: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub translation: Option<Translation>,
    /// Languages the source advertises a translation for but did not embed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub translation_available: Vec<String>,
    /// This result came from the data fallback (the local/Spotify/LRCLIB
    /// chain) rather than the lyric server. The Providers menu reads its
    /// row as `Fallback (<Source>)`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fallback: bool,
}

impl FetchedLyrics {
    /// Whether this result fills `mode`'s slot with at least one line.
    pub fn fills(&self, mode: LyricsMode) -> bool {
        let filled = match mode {
            LyricsMode::Karaoke => self.karaoke.as_ref().is_some_and(|lines| !lines.is_empty()),
            LyricsMode::Synced => self.synced.as_ref().is_some_and(|lines| !lines.is_empty()),
            LyricsMode::Unsynced => self
                .unsynced
                .as_ref()
                .is_some_and(|lines| !lines.is_empty()),
        };
        filled
    }

    /// Whether any slot has a line: the line between a result and a miss.
    pub fn has_content(&self) -> bool {
        LyricsMode::ALL.iter().any(|mode| self.fills(*mode))
    }

    /// This result as the one-list shape the data fallback produces, for
    /// callers that still read a single list (the synced slot first, then
    /// karaoke flattened, then the unsynced slot).
    pub fn legacy(&self) -> Lyrics {
        if self.instrumental {
            return Lyrics {
                instrumental: true,
                ..Lyrics::default()
            };
        }
        let from_slot = |lines: &[SlotLine], synced: bool| Lyrics {
            lines: lines
                .iter()
                .map(|line| Line {
                    at_ms: line.at_ms,
                    text: line.text.clone(),
                })
                .collect(),
            synced,
            instrumental: false,
        };
        if let Some(synced) = &self.synced {
            return from_slot(synced, true);
        }
        if let Some(karaoke) = &self.karaoke {
            return Lyrics {
                lines: karaoke
                    .iter()
                    .map(|line| Line {
                        at_ms: Some(line.at_ms),
                        text: line.plain_text(),
                    })
                    .collect(),
                synced: true,
                instrumental: false,
            };
        }
        if let Some(unsynced) = &self.unsynced {
            return from_slot(unsynced, false);
        }
        Lyrics::default()
    }

    /// The fallback chain's one-list answer as a fetched result, filling
    /// whichever slot its timing fits, credited to `source_id` — or `None`
    /// when it carries no words and is not instrumental.
    pub fn from_legacy(legacy: &Lyrics, source_id: &str, source_name: &str) -> Option<Self> {
        let mut result = FetchedLyrics {
            source_id: Some(source_id.to_string()),
            source_name: Some(source_name.to_string()),
            instrumental: legacy.instrumental,
            ..FetchedLyrics::default()
        };
        if legacy.instrumental {
            return Some(result);
        }
        let lines: Vec<SlotLine> = legacy
            .lines
            .iter()
            .map(|line| SlotLine {
                at_ms: line.at_ms,
                text: line.text.clone(),
                ..SlotLine::default()
            })
            .collect();
        if lines.is_empty() {
            return None;
        }
        if legacy.synced {
            result.synced = Some(lines);
        } else {
            result.unsynced = Some(lines);
        }
        Some(result)
    }

    /// A server payload (one provider's normalized result) as a fetched
    /// result, validated line by line the way the reference ingest does:
    /// arrays-or-null slots, invalid lines and negative stamps dropped,
    /// translations kept from their embedded shape. `None` when no slot
    /// survives, which the caller reads as a miss.
    pub fn from_server_payload(payload: &serde_json::Value, source_id: &str) -> Option<Self> {
        fn text<'a>(line: &'a serde_json::Value) -> Option<&'a str> {
            line.get("text").and_then(|t| t.as_str())
        }
        let performer = |line: &serde_json::Value| {
            line.get("performer")
                .and_then(|p| p.as_str())
                .filter(|p| !p.is_empty())
                .map(str::to_string)
        };
        let karaoke = payload.get("karaoke").and_then(|slot| {
            let lines = slot.as_array()?;
            let mut kept: Vec<KaraokeLine> = lines
                .iter()
                .filter_map(|line| {
                    let at_ms = stamp_ms(line.get("startTime"))?;
                    let words: Vec<KaraokeWord> = line
                        .get("text")
                        .and_then(|words| words.as_array())
                        .map(|words| {
                            words
                                .iter()
                                .filter_map(|word| {
                                    let duration = finite_ms(word.get("time"))?;
                                    Some(KaraokeWord {
                                        text: word.get("word")?.as_str()?.to_string(),
                                        duration_ms: duration,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    if words.is_empty() {
                        return None;
                    }
                    Some(KaraokeLine {
                        at_ms,
                        end_at_ms: stamp_ms(line.get("endTime")),
                        words,
                        performer: performer(line),
                    })
                })
                .collect();
            // The view finds the active line by start time, so ingest
            // sorts: a server payload may list lines in any order.
            // Sorting is load-bearing in this port (v4's normalize
            // keeps provider order, `normalize.js:249-324`, because its
            // render scans): `active_line_index` and
            // `Lyrics::active_line` binary-search with
            // `partition_point`, and the pause/window helpers walk
            // array neighbours as time neighbours. Removing the sort
            // needs those consumers rewritten to scan first.
            kept.sort_by_key(|line| line.at_ms);
            (!kept.is_empty()).then_some(kept)
        });
        let synced = payload.get("synced").and_then(|slot| {
            let lines = slot.as_array()?;
            let mut kept: Vec<SlotLine> = lines
                .iter()
                .filter_map(|line| {
                    let text = text(line).filter(|text| !text.is_empty())?;
                    Some(SlotLine {
                        at_ms: Some(stamp_ms(line.get("startTime"))?),
                        end_at_ms: stamp_ms(line.get("endTime")),
                        text: text.to_string(),
                        performer: performer(line),
                        original_text: None,
                    })
                })
                .collect();
            // Load-bearing sort, as for karaoke above.
            kept.sort_by_key(|line| line.at_ms);
            (!kept.is_empty()).then_some(kept)
        });
        let unsynced = payload.get("unsynced").and_then(|slot| {
            let lines = slot.as_array()?;
            let kept: Vec<SlotLine> = lines
                .iter()
                .filter_map(|line| {
                    let raw = match line {
                        serde_json::Value::String(text) => Some(text.as_str()),
                        _ => text(line),
                    }?;
                    (!raw.is_empty()).then(|| SlotLine {
                        at_ms: None,
                        end_at_ms: None,
                        text: raw.to_string(),
                        performer: performer(line),
                        original_text: None,
                    })
                })
                .collect();
            (!kept.is_empty()).then_some(kept)
        });
        let translation = parse_translation(payload).or_else(|| parse_musixmatch_translation(payload));
        let mut translation_available: Vec<String> = payload
            .get("translationAvailable")
            .and_then(|value| value.as_array())
            .map(|languages| {
                languages
                    .iter()
                    .filter_map(|language| language.as_str())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        // The Musixmatch extra names travel beside the generic ones
        // (`store.js` EXTRA_KEYS): merge the advertised languages so
        // the menu and the on-demand pull see the same list.
        if let Some(languages) = payload
            .get("musixmatchAvailableTranslations")
            .and_then(|value| value.as_array())
        {
            for language in languages.iter().filter_map(|language| language.as_str()) {
                if !translation_available.iter().any(|held| held == language) {
                    translation_available.push(language.to_string());
                }
            }
        }
        let result = FetchedLyrics {
            karaoke,
            synced,
            unsynced,
            source_name: Some(
                payload
                    .get("displayName")
                    .and_then(|name| name.as_str())
                    .filter(|name| !name.is_empty())
                    .or_else(|| payload.get("provider").and_then(|name| name.as_str()))
                    .unwrap_or(source_id)
                    .to_string(),
            ),
            source_id: Some(source_id.to_lowercase()),
            copyright: payload
                .get("copyright")
                .and_then(|c| c.as_str())
                .filter(|c| !c.is_empty())
                .map(str::to_string),
            instrumental: false,
            translation,
            translation_available,
            fallback: false,
        };
        result.has_content().then_some(result)
    }
}

/// A JSON timestamp in milliseconds: finite and not negative. Numbers and
/// numeric strings both count, as the reference's coercion accepts both;
/// anything else (missing, `null`, `""`) is no stamp at all.
fn finite_ms(value: Option<&serde_json::Value>) -> Option<u32> {
    let number = match value {
        Some(serde_json::Value::Number(number)) => number.as_f64()?,
        Some(serde_json::Value::String(text)) if !text.is_empty() => text.parse().ok()?,
        _ => return None,
    };
    if !number.is_finite() || number < 0.0 {
        return None;
    }
    Some(number.round().min(f64::from(u32::MAX)) as u32)
}

/// A line stamp; see [`finite_ms`].
fn stamp_ms(value: Option<&serde_json::Value>) -> Option<u32> {
    finite_ms(value)
}

/// The embedded translation in a server payload: `translation.lines` in the
/// NetEase shape first, then the legacy `neteaseTranslation` array, which
/// carries the same lines. Advertised languages without lines of their own
/// stay absent here by design.
fn parse_translation(payload: &serde_json::Value) -> Option<Translation> {
    let line = |raw: &serde_json::Value| -> Option<SlotLine> {
        Some(SlotLine {
            at_ms: stamp_ms(raw.get("startTime")),
            end_at_ms: stamp_ms(raw.get("endTime")),
            text: raw.get("text")?.as_str()?.to_string(),
            performer: None,
            original_text: raw
                .get("originalText")
                .and_then(|text| text.as_str())
                .map(str::to_string),
        })
    };
    if let Some(translation) = payload.get("translation").filter(|t| !t.is_null())
        && let Some(lines) = translation.get("lines").and_then(|lines| lines.as_array())
    {
        let kept: Vec<SlotLine> = lines.iter().filter_map(line).collect();
        if !kept.is_empty() {
            return Some(Translation {
                language: translation
                    .get("language")
                    .and_then(|language| language.as_str())
                    .map(str::to_string),
                lines: kept,
            });
        }
    }
    if let Some(lines) = payload
        .get("neteaseTranslation")
        .and_then(|lines| lines.as_array())
    {
        let kept: Vec<SlotLine> = lines.iter().filter_map(line).collect();
        if !kept.is_empty() {
            return Some(Translation {
                language: None,
                lines: kept,
            });
        }
    }
    None
}

/// The Musixmatch extra's embedded translation (`musixmatchTranslation`
/// lines with `musixmatchTranslationLanguage`), when the generic
/// `translation` shape is absent. Lines keep the synced shape; the
/// language rides along when the payload names it.
fn parse_musixmatch_translation(payload: &serde_json::Value) -> Option<Translation> {
    let lines = payload
        .get("musixmatchTranslation")
        .and_then(|lines| lines.as_array())?;
    let kept: Vec<SlotLine> = lines
        .iter()
        .filter_map(|raw| {
            Some(SlotLine {
                at_ms: stamp_ms(raw.get("startTime")),
                end_at_ms: stamp_ms(raw.get("endTime")),
                text: match raw {
                    serde_json::Value::String(text) => text.clone(),
                    _ => raw.get("text")?.as_str()?.to_string(),
                },
                performer: None,
                original_text: raw
                    .get("originalText")
                    .and_then(|text| text.as_str())
                    .map(str::to_string),
            })
        })
        .filter(|line| !line.text.is_empty())
        .collect();
    if kept.is_empty() {
        return None;
    }
    Some(Translation {
        language: payload
            .get("musixmatchTranslationLanguage")
            .and_then(|language| language.as_str())
            .filter(|language| !language.is_empty())
            .map(str::to_string),
        lines: kept,
    })
}

/// Parses Spotify's `color-lyrics` response. A timed line without words is
/// the band playing on: it stays, as `♪`, so a long gap between verses has
/// its pause row instead of silence the view cannot dot through. An answer
/// of nothing but pauses still counts as no lyrics.
pub fn from_spotify(json: &serde_json::Value) -> Option<Lyrics> {
    let lyrics = json.get("lyrics")?;
    let synced = lyrics.get("syncType").and_then(|value| value.as_str()) == Some("LINE_SYNCED");
    let lines: Vec<Line> = lyrics
        .get("lines")?
        .as_array()?
        .iter()
        .filter_map(|line| {
            let text = line.get("words")?.as_str()?.trim();
            let at_ms = line
                .get("startTimeMs")
                .and_then(|value| {
                    value
                        .as_str()
                        .and_then(|text| text.parse().ok())
                        .or_else(|| value.as_u64().and_then(|n| u32::try_from(n).ok()))
                })
                .filter(|_| synced);
            if text.is_empty() && at_ms.is_none() {
                return None;
            }
            Some(Line {
                at_ms,
                text: if text.is_empty() {
                    "\u{266a}".to_string()
                } else {
                    text.to_string()
                },
            })
        })
        .collect();
    if lines.is_empty() || !lines.iter().any(|line| !is_pause_text(&line.text)) {
        return None;
    }
    let synced = synced && lines.iter().all(|line| line.at_ms.is_some());
    Some(Lyrics {
        lines,
        synced,
        instrumental: false,
    })
}

/// The cached answer at `path`, while it is fresh.
pub fn cached(path: &Path) -> Option<Option<Lyrics>> {
    let answer = read_cache(&path.to_path_buf())?;
    if answer.is_none() && older_than(path, NONE_LIFETIME) {
        return None;
    }
    Some(answer)
}

/// Whether the file at `path` was written over `age` ago.
fn older_than(path: &Path, age: Duration) -> bool {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_none_or(|elapsed| elapsed > age)
}

/// Remember an answer at `path`, `None` included.
pub fn store(path: &Path, found: &Option<Lyrics>) {
    write_cache(path, found);
}

/// A previously found transcription still helps during an outage. An old
/// negative answer must never turn a failed request into "no lyrics".
pub fn previously_found(path: &Path) -> Option<Lyrics> {
    read_cache_contents(path).flatten()
}

/// Fetches lyrics for `query`, using the disk cache when available.
pub async fn fetch(
    http: &reqwest::Client,
    cache_dir: &Path,
    query: &Query,
) -> Result<Option<Lyrics>> {
    fetch_from(http, API, cache_dir, query).await
}

async fn fetch_from(
    http: &reqwest::Client,
    api: &str,
    cache_dir: &Path,
    query: &Query,
) -> Result<Option<Lyrics>> {
    let cache_path = cache_dir.join(format!("{}.json", cache_key(query)));
    if let Some(cached) = cached(&cache_path) {
        return Ok(cached);
    }
    let result = tokio::time::timeout(LOOKUP_TIMEOUT, lookup(http, api, query))
        .await
        .context("lyrics service did not respond in time")
        .and_then(|result| result);
    let found = match result {
        Ok(found) => found,
        Err(error) => return previously_found(&cache_path).map(Some).ok_or(error),
    };
    write_cache(&cache_path, &found);
    Ok(found)
}

async fn lookup(http: &reqwest::Client, api: &str, query: &Query) -> Result<Option<Lyrics>> {
    let title = clean_title(&query.title);
    let artist = clean_artist(&query.artist);
    if title.is_empty() || artist.is_empty() {
        return Ok(None);
    }
    let duration = (query.duration_ms / 1000).to_string();
    let mut exact = vec![
        ("artist_name", artist.as_str()),
        ("track_name", title.as_str()),
    ];
    if !query.album.trim().is_empty() {
        exact.push(("album_name", query.album.trim()));
    }
    if query.duration_ms > 0 {
        exact.push(("duration", duration.as_str()));
    }
    let exact_error = match get_from::<Record>(http, api, "/get", &exact).await {
        Ok(Some(record)) => {
            if let Some(lyrics) = record.lyrics() {
                return Ok(Some(lyrics));
            }
            None
        }
        Ok(None) => None,
        Err(error) => {
            // LRCLIB's exact lookup and search can fail independently. A
            // transient exact failure is not proof that search has no lyrics.
            let Some(wait) = search_after(&error) else {
                return Err(error);
            };
            tokio::time::sleep(wait).await;
            Some(error)
        }
    };
    let candidates = get_from::<Vec<Record>>(
        http,
        api,
        "/search",
        &[
            ("artist_name", artist.as_str()),
            ("track_name", title.as_str()),
        ],
    )
    .await?
    .unwrap_or_default();
    let found = pick(candidates, query).and_then(|record| record.lyrics());
    match (found, exact_error) {
        (None, Some(error)) => Err(error),
        (found, _) => Ok(found),
    }
}

#[derive(Debug)]
struct RequestFailure {
    status: reqwest::StatusCode,
    wait: Duration,
}

impl std::fmt::Display for RequestFailure {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "LRCLIB answered {}", self.status)
    }
}

impl std::error::Error for RequestFailure {}

fn service_busy(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 502..=504)
}

fn search_after(error: &anyhow::Error) -> Option<Duration> {
    if let Some(failure) = error.downcast_ref::<RequestFailure>() {
        return (service_busy(failure.status) && failure.wait <= MAX_RETRY_AFTER)
            .then_some(failure.wait);
    }
    error
        .downcast_ref::<reqwest::Error>()
        .filter(|error| error.is_connect() || error.is_timeout())
        .map(|_| Duration::from_secs(1))
}

fn retry_after(headers: &reqwest::header::HeaderMap) -> Duration {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .map_or(Duration::from_secs(1), |value| {
            value
                .to_str()
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .map_or(Duration::MAX, Duration::from_secs)
        })
}

/// One LRCLIB request. A 404 is "nobody has transcribed this" and a 400 is
/// "that is not a question I can answer"; neither is a fault worth showing.
/// Retry short overloads, but stop when the requested wait exceeds our
/// budget. Never shorten Retry-After, including an unparsed HTTP date.
async fn get_from<T: DeserializeOwned>(
    http: &reqwest::Client,
    api: &str,
    path: &str,
    params: &[(&str, &str)],
) -> Result<Option<T>> {
    let mut attempt = 0;
    let response = loop {
        let response = http
            .get(format!("{api}{path}"))
            .query(params)
            .header("Accept", "application/json")
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("cannot reach LRCLIB")?;
        let retries = if response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
            RATE_LIMIT_RETRIES
        } else if service_busy(response.status()) {
            SERVICE_RETRIES
        } else {
            0
        };
        let wait = retry_after(response.headers());
        if attempt >= retries || wait > MAX_RETRY_AFTER {
            break response;
        }
        attempt += 1;
        tokio::time::sleep(wait).await;
    };
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::BAD_REQUEST {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(RequestFailure {
            status,
            wait: retry_after(response.headers()),
        }
        .into());
    }
    Ok(Some(
        response
            .json()
            .await
            .context("unexpected answer from LRCLIB")?,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Record {
    track_name: String,
    artist_name: String,
    duration: Option<f64>,
    instrumental: bool,
    synced_lyrics: Option<String>,
    plain_lyrics: Option<String>,
}

impl Record {
    fn synced(&self) -> Option<&str> {
        self.synced_lyrics
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    }

    fn plain(&self) -> Option<&str> {
        self.plain_lyrics
            .as_deref()
            .filter(|text| !text.trim().is_empty())
    }

    fn lyrics(&self) -> Option<Lyrics> {
        if self.instrumental {
            return Some(Lyrics {
                instrumental: true,
                ..Lyrics::default()
            });
        }
        if let Some(synced) = self.synced() {
            let lines = parse_lrc(synced);
            if !lines.is_empty() {
                return Some(Lyrics {
                    lines,
                    synced: true,
                    instrumental: false,
                });
            }
        }
        let plain = self.plain()?;
        Some(Lyrics {
            lines: plain
                .lines()
                .map(|line| Line {
                    at_ms: None,
                    text: line.trim_end().to_string(),
                })
                .collect(),
            synced: false,
            instrumental: false,
        })
    }
}

/// How well a search result fits what is playing; `None` rules it out.
fn score(record: &Record, query: &Query) -> Option<i64> {
    if !loose_match(&record.track_name, &clean_title(&query.title)) {
        return None;
    }
    let mut score = 0;
    if loose_match(&record.artist_name, &clean_artist(&query.artist)) {
        score += 1000;
    }
    if query.duration_ms > 0
        && let Some(duration) = record.duration.filter(|duration| *duration > 0.0)
    {
        let drift = (duration - f64::from(query.duration_ms) / 1000.0).abs();
        if drift > MAX_DRIFT_SECS {
            return None;
        }
        score += ((MAX_DRIFT_SECS - drift) * 10.0) as i64;
    }
    // Timing is the point, so a synced upload wins a tie.
    if record.synced().is_some() {
        score += 200;
    } else if record.plain().is_some() {
        score += 50;
    }
    Some(score)
}

fn pick(records: Vec<Record>, query: &Query) -> Option<Record> {
    let mut best: Option<(i64, Record)> = None;
    for record in records {
        let Some(score) = score(&record, query) else {
            continue;
        };
        if best.as_ref().is_none_or(|(held, _)| score > *held) {
            best = Some((score, record));
        }
    }
    best.map(|(_, record)| record)
}

// ---- names ----------------------------------------------------------------

/// Words a title carries in brackets that a lyrics database does not.
const BRACKET_NOISE: &[&str] = &[
    "remaster",
    "remastered",
    "remix",
    "live",
    "acoustic",
    "version",
    "edit",
    "mix",
    "mono",
    "stereo",
    "deluxe",
    "bonus",
    "expanded",
    "explicit",
    "anniversary",
    "feat",
    "featuring",
    "with",
];

/// What a " - " suffix says when it is not part of the title.
const SUFFIX_NOISE: &[&str] = &[
    "remaster",
    "remastered",
    "radio edit",
    "single version",
    "album version",
    "live",
    "mono",
    "stereo",
    "rerecorded",
    "re-recorded",
];

/// Invisible characters that carry no meaning: a zero-width space, the word
/// joiner and the invisible operators, and a byte order mark. Not the
/// zero-width joiner or non-joiner, which hold emoji sequences and Indic
/// and Persian words together.
fn is_disposable(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{2060}'..='\u{2064}' | '\u{feff}')
}

/// Whether `text` contains `phrase` as whole words, case-insensitively.
fn has_phrase(text: &str, phrase: &str) -> bool {
    let words: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|word| !word.is_empty())
        .map(|word| word.trim_matches('-').to_string())
        .collect();
    let wanted: Vec<&str> = phrase.split(' ').collect();
    words
        .windows(wanted.len())
        .any(|window| window.iter().zip(&wanted).all(|(a, b)| a == b))
}

/// Strips what a player adds to a title and a database leaves out:
/// "(Remastered 2011)", " - Live at Wembley", "feat. Someone".
pub fn clean_title(title: &str) -> String {
    let original: String = title.chars().filter(|c| !is_disposable(*c)).collect();
    let mut cleaned = String::with_capacity(original.len());
    let mut rest = original.as_str();
    while let Some(open) = rest.find(['(', '[']) {
        let closer = if rest[open..].starts_with('(') {
            ')'
        } else {
            ']'
        };
        let Some(close) = rest[open..].find(closer) else {
            break;
        };
        let inner = &rest[open + 1..open + close];
        let noisy = BRACKET_NOISE.iter().any(|word| has_phrase(inner, word));
        if noisy {
            cleaned.push_str(rest[..open].trim_end());
        } else {
            cleaned.push_str(&rest[..open + close + 1]);
        }
        rest = &rest[open + close + 1..];
    }
    cleaned.push_str(rest);
    let mut cleaned = cleaned.trim().to_string();
    // " - Remastered 2009" and friends, from the first dash whose tail is
    // noise; a dash inside a real title stays.
    let mut cut = None;
    for (index, _) in cleaned.match_indices(" - ") {
        let tail = &cleaned[index + 3..];
        if SUFFIX_NOISE.iter().any(|phrase| has_phrase(tail, phrase))
            || tail
                .split_whitespace()
                .next()
                .is_some_and(|word| word.len() == 4 && word.chars().all(|c| c.is_ascii_digit()))
                && has_phrase(tail, "version")
        {
            cut = Some(index);
            break;
        }
    }
    if let Some(index) = cut {
        cleaned.truncate(index);
    }
    let cleaned = strip_featuring(cleaned.trim());
    if cleaned.is_empty() {
        original.trim().to_string()
    } else {
        cleaned
    }
}

/// Everything from a standalone "feat", "ft", or "featuring" on.
fn strip_featuring(text: &str) -> String {
    // The marker is looked for in a lower-cased copy and the cut is made in
    // `text`, and lower casing does not preserve length: Turkish 'İ' becomes
    // two characters and one byte longer, capital sharp s one byte shorter.
    // An offset measured in the copy therefore means somewhere else in the
    // title -- letters kept that should have gone, or, when it lands inside a
    // character, a panic. `starts` carries every offset in the copy back to
    // the same place in `text`, so no offset is ever used in the string it
    // was not measured in.
    let mut lower = String::with_capacity(text.len());
    let mut starts: Vec<usize> = Vec::with_capacity(text.len() + 1);
    for (at, character) in text.char_indices() {
        for lowered in character.to_lowercase() {
            for _ in 0..lowered.len_utf8() {
                starts.push(at);
            }
            lower.push(lowered);
        }
    }
    starts.push(text.len());
    let mut cut = None;
    for marker in ["featuring", "feat", "ft"] {
        let mut from = 0;
        while let Some(found) = lower[from..].find(marker) {
            let start = from + found;
            let end = start + marker.len();
            let before = lower[..start]
                .trim_end()
                .trim_end_matches(['-', '('])
                .trim_end();
            let preceded = before.len() < start && !before.is_empty();
            let followed = lower[end..]
                .strip_prefix('.')
                .unwrap_or(&lower[end..])
                .starts_with(' ');
            if preceded && followed {
                let at = before.len();
                cut = Some(cut.map_or(at, |held: usize| held.min(at)));
                break;
            }
            from = end;
        }
    }
    match cut {
        Some(at) => text[..starts[at]].trim().to_string(),
        None => text.trim().to_string(),
    }
}

/// Players report collaborations in ways a database does not file them, and
/// LRCLIB itself sometimes stores "TOOL;Tool" for one artist.
pub fn clean_artist(artist: &str) -> String {
    let original: String = artist.chars().filter(|c| !is_disposable(*c)).collect();
    let cleaned = strip_featuring(&original);
    let cleaned = cleaned.split(';').next().unwrap_or_default().trim();
    if cleaned.is_empty() {
        original.trim().to_string()
    } else {
        cleaned.to_string()
    }
}

/// Lowercase, accents folded, punctuation gone, one space between words.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.chars() {
        let folded = fold(c);
        if folded == '\'' || folded == '’' || folded == '`' {
            continue;
        }
        if folded == '&' {
            for word in [' ', 'a', 'n', 'd', ' '] {
                push_normalized(&mut out, &mut space, word);
            }
            continue;
        }
        push_normalized(&mut out, &mut space, folded);
    }
    out.trim().to_string()
}

fn push_normalized(out: &mut String, space: &mut bool, c: char) {
    if c.is_alphanumeric() {
        out.extend(c.to_lowercase());
        *space = false;
    } else if !*space {
        out.push(' ');
        *space = true;
    }
}

/// The plain letter behind the Latin accents titles most often carry.
fn fold(c: char) -> char {
    match c {
        'À'..='Å' | 'à'..='å' => 'a',
        'Ç' | 'ç' => 'c',
        'È'..='Ë' | 'è'..='ë' => 'e',
        'Ì'..='Ï' | 'ì'..='ï' => 'i',
        'Ñ' | 'ñ' => 'n',
        'Ò'..='Ö' | 'Ø' | 'ò'..='ö' | 'ø' => 'o',
        'Ù'..='Ü' | 'ù'..='ü' => 'u',
        'Ý' | 'ý' | 'ÿ' => 'y',
        'ß' => 's',
        _ => c,
    }
}

fn loose_match(left: &str, right: &str) -> bool {
    let a = normalize(left);
    let b = normalize(right);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    a == b || a.contains(&b) || b.contains(&a)
}

/// Lyrics from text a file holds: timed when its lines carry LRC stamps,
/// plain lines otherwise. `None` for text without words.
pub fn from_text(text: &str) -> Option<Lyrics> {
    if text.trim().is_empty() {
        return None;
    }
    let timed = parse_lrc(text);
    if !timed.is_empty() {
        return Some(Lyrics {
            lines: timed,
            synced: true,
            instrumental: false,
        });
    }
    Some(Lyrics {
        lines: text
            .trim()
            .lines()
            .map(|line| Line {
                at_ms: None,
                text: line.trim_end().to_string(),
            })
            .collect(),
        synced: false,
        instrumental: false,
    })
}

// ---- LRC ------------------------------------------------------------------

/// Parses `[mm:ss.xx]` lines. A line may open with several stamps when the
/// same words repeat; tags such as `[ar:...]` carry no digits and are
/// skipped. The result is sorted by time.
pub fn parse_lrc(text: &str) -> Vec<Line> {
    let mut lines = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim_start();
        let mut times = Vec::new();
        while let Some(stamp) = leading_stamp(rest) {
            times.push(stamp.0);
            rest = &rest[stamp.1..];
        }
        if times.is_empty() {
            continue;
        }
        let body = rest.trim();
        for at_ms in times {
            lines.push(Line {
                at_ms: Some(at_ms),
                text: body.to_string(),
            });
        }
    }
    lines.sort_by_key(|line| line.at_ms);
    lines
}

/// A timestamp at the head of `text`: its milliseconds and its length.
pub(crate) fn leading_stamp(text: &str) -> Option<(u32, usize)> {
    let inner = text.strip_prefix('[')?;
    let close = inner.find(']')?;
    let stamp = &inner[..close];
    let (minutes, seconds) = stamp.split_once(':')?;
    let (seconds, fraction) = match seconds.find(['.', ':']) {
        Some(dot) => (&seconds[..dot], Some(&seconds[dot + 1..])),
        None => (seconds, None),
    };
    let minutes: u32 = minutes.parse().ok()?;
    let seconds: u32 = seconds.parse().ok()?;
    let fraction_ms = match fraction {
        Some(digits) if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) => {
            let value: u32 = digits.chars().take(3).collect::<String>().parse().ok()?;
            value * 10u32.pow(3u32.saturating_sub(digits.len().min(3) as u32))
        }
        Some(_) => return None,
        None => 0,
    };
    // Remote LRC text can carry absurd stamps (a wrapped 32-bit minute
    // field): checked arithmetic rejects them instead of panicking in
    // debug or wrapping in release.
    let total = minutes
        .checked_mul(60_000)?
        .checked_add(seconds.checked_mul(1_000)?)?
        .checked_add(fraction_ms)?;
    Some((total, close + 2))
}

// ---- cache ------------------------------------------------------------------

/// The shape of a cached answer. One written by another shape is read again,
/// so a cache never serves lyrics the parser no longer makes.
const CACHE_VERSION: u32 = 2;

#[derive(Serialize, Deserialize)]
struct Cached {
    #[serde(default)]
    version: u32,
    found: Option<Lyrics>,
}

fn cache_key(query: &Query) -> String {
    let digest = Sha1::digest(
        format!(
            "{}|{}|{}|{}",
            query.artist, query.title, query.album, query.duration_ms
        )
        .as_bytes(),
    );
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_cache(path: &PathBuf) -> Option<Option<Lyrics>> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    if modified.elapsed().unwrap_or(CACHE_LIFETIME) >= CACHE_LIFETIME {
        return None;
    }
    read_cache_contents(path)
}

fn read_cache_contents(path: &Path) -> Option<Option<Lyrics>> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Cached>(&text)
        .ok()
        .map(|cached| cached.found)
}

fn write_cache(path: &Path, found: &Option<Lyrics>) {
    if let Ok(text) = serde_json::to_string(&Cached {
        version: CACHE_VERSION,
        found: found.clone(),
    }) {
        write_atomically(path, &text);
    }
}

/// Writes `text` to `path` atomically: a uniquely named temp file in the
/// same directory, then a rename. A crash or a second sweep mid-write
/// therefore never leaves a truncated cache file that reads as a miss.
fn write_atomically(path: &Path, text: &str) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("cache");
    let temp = path.with_file_name(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if std::fs::write(&temp, text).is_ok() {
        if std::fs::rename(&temp, path).is_err() {
            let _ = std::fs::remove_file(&temp);
        }
    } else {
        let _ = std::fs::remove_file(&temp);
    }
}

/// One fetched result on disk, beside the server version that produced it:
/// when both sides name a version and they differ, the entry is dropped
/// rather than shown, since a behavioural server change can mean the
/// stored slots no longer match what the server would send now.
#[derive(Serialize, Deserialize)]
struct CachedFetched {
    version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server_version: Option<String>,
    /// The track the result belongs to, so a provider change can find its
    /// files without knowing every uri the session ever visited.
    #[serde(default)]
    uri: String,
    /// The provider that produced it (the `source_id`), matched when a
    /// provider's settings change invalidates its cached results.
    #[serde(default)]
    source_id: String,
    /// Digest of the provider's user-editable settings when the entry
    /// was written (credentials excluded, `ProviderFields.js:95-106`).
    /// A read whose current digest differs drops the entry
    /// (`LyricCache.js:122-133`); absent on entries written before the
    /// guard existed, which read as unguarded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings_digest: Option<String>,
    result: FetchedLyrics,
}

/// Cache format version for [`CachedFetched`].
const FETCHED_CACHE_VERSION: u32 = 1;

/// The fetched result stored at `path`, while it is fresh and from the
/// running server's version.
pub fn cached_fetched(path: &Path, server_version: Option<&str>) -> Option<FetchedLyrics> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    if modified.elapsed().unwrap_or(CACHE_LIFETIME) >= CACHE_LIFETIME {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    let cached: CachedFetched = serde_json::from_str(&text).ok()?;
    if cached.version != FETCHED_CACHE_VERSION {
        return None;
    }
    if let (Some(stored), Some(running)) = (&cached.server_version, server_version)
        && stored != running
    {
        return None;
    }
    Some(cached.result)
}

/// The disk-cache path for one provider's result for `uri` (keyed by a
/// hash of both, so odd URIs stay filesystem-safe).
pub fn server_cache_path(cache_dir: &Path, uri: &str, provider: &str) -> PathBuf {
    let digest = Sha1::digest(format!("{uri}|{provider}").as_bytes());
    let key: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    cache_dir.join(format!("server-{key}.json"))
}

/// Remember a fetched result at `path`, with the server version that
/// produced it and the track and provider it belongs to.
pub fn store_fetched(
    path: &Path,
    uri: &str,
    source_id: &str,
    result: &FetchedLyrics,
    server_version: Option<&str>,
) {
    if let Ok(text) = serde_json::to_string(&CachedFetched {
        version: FETCHED_CACHE_VERSION,
        server_version: server_version.map(str::to_string),
        uri: uri.to_string(),
        source_id: source_id.to_string(),
        settings_digest: None,
        result: result.clone(),
    }) {
        write_atomically(path, &text);
    }
}

/// How many displayed-provider cache entries are kept (`LyricCache.js`
/// `MAX_ENTRIES`).
pub const DISPLAYED_CACHE_MAX_ENTRIES: usize = 50;
/// Total size cap for displayed-provider entries (`LyricCache.js`
/// `MAX_BYTES`).
pub const DISPLAYED_CACHE_MAX_BYTES: u64 = 1024 * 1024;

/// The disk-cache path for `uri`'s displayed-provider entry, keyed by a
/// hash of the uri alone (one entry per track, `LyricCache.js:14-16`).
pub fn displayed_cache_path(cache_dir: &Path, uri: &str) -> PathBuf {
    let digest = Sha1::digest(uri.as_bytes());
    let key: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    cache_dir.join(format!("displayed-{key}.json"))
}

/// Reads `uri`'s displayed-provider entry, dropping (and deleting) it
/// when the server version or the provider's settings digest no longer
/// matches (`LyricCache.js:117-135`). Only the single persisted
/// displayed provider seeds a sweep (`fetch.js:592-593`); entries for
/// other providers are never read here.
pub fn cached_displayed_fetched(
    cache_dir: &Path,
    uri: &str,
    server_version: Option<&str>,
    values: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
) -> Option<FetchedLyrics> {
    let path = displayed_cache_path(cache_dir, uri);
    let modified = std::fs::metadata(&path).ok()?.modified().ok()?;
    if modified.elapsed().unwrap_or(CACHE_LIFETIME) >= CACHE_LIFETIME {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let cached: CachedFetched = serde_json::from_str(&text).ok()?;
    if cached.version != FETCHED_CACHE_VERSION {
        return None;
    }
    let drop_entry = |cached: &CachedFetched| {
        if let (Some(stored), Some(running)) = (&cached.server_version, server_version)
            && stored != running
        {
            return true;
        }
        if let Some(stored_digest) = &cached.settings_digest {
            let source = if cached.source_id.is_empty() {
                cached
                    .result
                    .source_id
                    .as_deref()
                    .unwrap_or_default()
                    .to_string()
            } else {
                cached.source_id.clone()
            };
            let current =
                crate::lyrics_server::provider_settings_digest(values, &source);
            if *stored_digest != current {
                return true;
            }
        }
        false
    };
    if drop_entry(&cached) {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    Some(cached.result)
}

/// Persists `uri`'s displayed provider (`LyricCache.js:93-114`), then
/// bounds the displayed entries to [`DISPLAYED_CACHE_MAX_ENTRIES`] and
/// [`DISPLAYED_CACHE_MAX_BYTES`], evicting oldest first. Runs on a
/// blocking worker, never the UI thread.
pub fn store_displayed_fetched(
    cache_dir: &Path,
    uri: &str,
    source_id: &str,
    result: &FetchedLyrics,
    server_version: Option<&str>,
    settings_digest: &str,
) {
    if let Ok(text) = serde_json::to_string(&CachedFetched {
        version: FETCHED_CACHE_VERSION,
        server_version: server_version.map(str::to_string),
        uri: uri.to_string(),
        source_id: source_id.to_string(),
        settings_digest: Some(settings_digest.to_string()),
        result: result.clone(),
    }) {
        write_atomically(&displayed_cache_path(cache_dir, uri), &text);
    }
    prune_displayed_cache(cache_dir);
}

/// Evicts oldest displayed-provider entries past the count/size caps.
fn prune_displayed_cache(cache_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return;
    };
    let mut kept: Vec<(std::time::SystemTime, u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_displayed = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("displayed-") && name.ends_with(".json"));
        if !is_displayed {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        kept.push((
            metadata
                .modified()
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH),
            metadata.len(),
            path,
        ));
    }
    kept.sort_by_key(|(modified, _, _)| *modified);
    let mut total: u64 = kept.iter().map(|(_, size, _)| *size).sum();
    let mut remaining = kept.len();
    for (_, size, path) in &kept {
        if remaining <= DISPLAYED_CACHE_MAX_ENTRIES && total <= DISPLAYED_CACHE_MAX_BYTES {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total = total.saturating_sub(*size);
            remaining -= 1;
        }
    }
}

/// How many lyrics cache files are kept; older ones are pruned at start.
pub const MAX_CACHE_FILES: usize = 2000;

/// Removes expired cache files (older than [`CACHE_LIFETIME`]), leftovers
/// from an interrupted write, and everything past `max_files` (oldest
/// first), so the lyrics cache cannot grow for the life of the install.
/// Returns how many files were removed.
pub fn prune_cache(cache_dir: &Path, max_files: usize) -> usize {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut kept: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.ends_with(".json") && !name.contains(".tmp-") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let interrupted = name.contains(".tmp-");
        let modified = metadata
            .modified()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let expired = now
            .duration_since(modified)
            .map(|age| age > CACHE_LIFETIME)
            .unwrap_or(false);
        if interrupted || expired {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
            continue;
        }
        kept.push((modified, path));
    }
    if kept.len() > max_files {
        kept.sort_by_key(|(modified, _)| *modified);
        let excess = kept.len() - max_files;
        for (_, path) in kept.into_iter().take(excess) {
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// Removes every cached server result produced by `provider`, wherever in
/// the cache directory it sits. A provider's settings change makes its old
/// answers stale, and the in-memory session only knows the tracks it saw;
/// the envelope's `source_id` is what identifies the rest. Returns how
/// many files were removed. Runs on a blocking worker, never the UI thread.
pub fn invalidate_cached_provider(cache_dir: &Path, provider: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(cache_dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let is_server_file = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| {
                (name.starts_with("server-") || name.starts_with("displayed-"))
                    && name.ends_with(".json")
            });
        if !is_server_file {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(cached) = serde_json::from_str::<CachedFetched>(&text) else {
            continue;
        };
        // Older envelopes carry no source id: their result's own id still
        // identifies the provider.
        let source = if cached.source_id.is_empty() {
            cached
                .result
                .source_id
                .as_deref()
                .unwrap_or_default()
                .to_string()
        } else {
            cached.source_id
        };
        if source == provider && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg_attr(not(feature = "full-tests"), allow(dead_code, unused_imports))]
#[cfg(test)]
mod tests {
    use super::*;

    /// A local LRCLIB that gives each request, in turn, one of `answers`.
    async fn lrclib(
        answers: Vec<impl Into<String>>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let answers: Vec<String> = answers.into_iter().map(Into::into).collect();
        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for answer in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0u8; 4096];
                let len = socket.read(&mut bytes).await.unwrap();
                assert!(len > 0);
                paths.push(
                    String::from_utf8_lossy(&bytes[..len])
                        .split_whitespace()
                        .nth(1)
                        .unwrap()
                        .split('?')
                        .next()
                        .unwrap()
                        .to_owned(),
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
            paths
        });
        (format!("http://{address}"), server)
    }

    const LIMITED: &str = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    const UNAVAILABLE: &str = "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    fn answer(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn outage_query() -> Query {
        Query {
            artist: "Artist".into(),
            title: "Song".into(),
            album: "Album".into(),
            duration_ms: 120_000,
        }
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn search_recovers_when_the_exact_lookup_stays_unavailable() {
        let found = answer(
            r#"[{"trackName":"Song","artistName":"Artist","duration":120,"syncedLyrics":"[00:01.00] A test line"}]"#,
        );
        let (api, server) =
            lrclib(vec![UNAVAILABLE.to_owned(), UNAVAILABLE.to_owned(), found]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let lyrics = lookup(&http, &api, &outage_query()).await.unwrap().unwrap();
        assert!(lyrics.synced);
        assert_eq!(lyrics.lines[0].text, "A test line");
        assert_eq!(server.await.unwrap(), ["/get", "/get", "/search"]);
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn a_short_503_is_retried_before_search() {
        let found = answer(r#"{"plainLyrics":"A test line"}"#);
        let (api, server) = lrclib(vec![UNAVAILABLE.to_owned(), found]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        assert!(
            lookup(&http, &api, &outage_query())
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(server.await.unwrap(), ["/get", "/get"]);
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn an_empty_search_after_a_failed_exact_lookup_is_not_a_cached_miss() {
        let (api, server) = lrclib(vec![
            UNAVAILABLE.to_owned(),
            UNAVAILABLE.to_owned(),
            answer("[]"),
        ])
        .await;
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-miss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        assert!(
            fetch_from(&http, &api, &root, &outage_query())
                .await
                .is_err()
        );
        assert!(
            !root
                .join(format!("{}.json", cache_key(&outage_query())))
                .exists()
        );
        assert_eq!(server.await.unwrap(), ["/get", "/get", "/search"]);
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn outages_keep_old_lyrics_without_renewing_their_cache_or_reusing_old_misses() {
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-stale-{}", std::process::id()));
        let path = root.join(format!("{}.json", cache_key(&outage_query())));
        for found in [from_text("[00:01.00] A test line"), None] {
            write_cache(&path, &found);
            let stale = std::time::SystemTime::now() - CACHE_LIFETIME - Duration::from_secs(60);
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(stale))
                .unwrap();
            assert!(read_cache(&path).is_none());
            let (api, server) = lrclib(vec![UNAVAILABLE; 4]).await;
            let result = fetch_from(&http, &api, &root, &outage_query()).await;
            if found.is_some() {
                assert_eq!(result.unwrap().unwrap().lines[0].text, "A test line");
            } else {
                assert!(result.is_err());
            }
            assert!(
                std::fs::metadata(&path)
                    .unwrap()
                    .modified()
                    .unwrap()
                    .elapsed()
                    .unwrap()
                    > CACHE_LIFETIME
            );
            assert_eq!(
                server.await.unwrap(),
                ["/get", "/get", "/search", "/search"]
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Someone may upload a new song's words the day after it came out, so
    /// a miss is asked again after a week while found words keep a month.
    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn a_miss_is_asked_again_after_a_week() {
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-week-{}", std::process::id()));
        let path = root.join(format!("{}.json", cache_key(&outage_query())));
        let eight_days = std::time::SystemTime::now() - Duration::from_secs(60 * 60 * 24 * 8);
        let age = |path: &Path| {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(eight_days))
                .unwrap();
        };

        write_cache(&path, &from_text("[00:01.00] Kept"));
        age(&path);
        let (api, _server) = lrclib(Vec::<String>::new()).await;
        let kept = fetch_from(&http, &api, &root, &outage_query()).await;
        assert_eq!(kept.unwrap().unwrap().lines[0].text, "Kept");

        write_cache(&path, &None);
        let (api, _server) = lrclib(Vec::<String>::new()).await;
        assert_eq!(
            fetch_from(&http, &api, &root, &outage_query())
                .await
                .unwrap(),
            None,
            "a fresh miss needs no request"
        );

        age(&path);
        let found = answer(r#"{"plainLyrics":"Uploaded since"}"#);
        let (api, server) = lrclib(vec![found]).await;
        let lyrics = fetch_from(&http, &api, &root, &outage_query())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lyrics.lines[0].text, "Uploaded since");
        assert_eq!(server.await.unwrap(), ["/get"]);
        assert_eq!(read_cache(&path), Some(Some(lyrics)));
        std::fs::remove_dir_all(root).unwrap();
    }


    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn a_long_retry_after_is_not_shortened_or_bypassed_by_search() {
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        for wait in ["60", "Thu, 29 Oct 2099 12:00:00 GMT"] {
            let response = format!(
                "HTTP/1.1 503 Service Unavailable\r\nRetry-After: {wait}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let (api, server) = lrclib(vec![response]).await;
            let result =
                tokio::time::timeout(Duration::from_secs(1), lookup(&http, &api, &outage_query()))
                    .await
                    .unwrap();
            assert!(result.unwrap_err().to_string().contains("503"));
            assert_eq!(server.await.unwrap(), ["/get"]);
        }
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn a_busy_lrclib_is_asked_again_when_it_says() {
        let found = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]";
        let (api, server) = lrclib(vec![LIMITED, LIMITED, found]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let answer = get_from::<Vec<Record>>(&http, &api, "/search", &[]).await;
        assert!(matches!(answer, Ok(Some(records)) if records.is_empty()));
        server.await.unwrap();
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn a_lrclib_that_stays_busy_is_an_error() {
        let answers = vec![LIMITED; RATE_LIMIT_RETRIES as usize + 1];
        let (api, server) = lrclib(answers).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let answer = get_from::<Vec<Record>>(&http, &api, "/search", &[]).await;
        let error = answer.expect_err("still limited");
        assert!(error.to_string().contains("429"), "{error}");
        server.await.unwrap();
    }

    #[test]
    fn a_featuring_is_cut_where_it_starts_whatever_the_case_costs() {
        // The cut is found in a lower-cased copy and applied to the original,
        // and lower casing is not always the same number of bytes. Turkish
        // 'İ' grows by one byte, so every offset past it points one byte too
        // far into the title, and the letters between are kept.
        assert_eq!(
            clean_title("\u{130}\u{130} feat. Someone"),
            "\u{130}\u{130}"
        );
        assert_eq!(clean_artist("\u{130}zel feat. Someone"), "\u{130}zel");

        // Capital sharp s shrinks by one, so the offset points one byte SHORT
        // -- and one byte short of the end of a character is a panic.
        assert_eq!(
            clean_title("\u{1e9e} caf\u{e9} feat. Someone"),
            "\u{1e9e} caf\u{e9}"
        );

        // The ASCII case, which already worked, still does.
        assert_eq!(clean_title("Song feat. Someone"), "Song");
        assert_eq!(clean_title("Song ft. Someone"), "Song");
        assert_eq!(clean_artist("Artist featuring Other"), "Artist");
    }

    #[test]
    fn titles_lose_what_a_database_leaves_out() {
        assert_eq!(clean_title("Song (Remastered 2011)"), "Song");
        assert_eq!(clean_title("Song - Live at Wembley"), "Song");
        assert_eq!(clean_title("Song - 2009 Remaster"), "Song");
        assert_eq!(clean_title("Song (feat. Someone)"), "Song");
        assert_eq!(clean_title("Song feat. Someone"), "Song");
        assert_eq!(clean_title("Song ft. Someone"), "Song");
        assert_eq!(clean_title("Song (Part One)"), "Song (Part One)");
        assert_eq!(clean_title("Hyphen - Ated"), "Hyphen - Ated");
        assert_eq!(clean_title("(Remastered)"), "(Remastered)", "never empty");
        assert_eq!(clean_title("Feat\u{200b}ure"), "Feature");
    }

    #[test]
    fn a_featuring_after_a_dash_takes_the_dash_with_it() {
        // Spotify writes some guests as "Title - feat. Guest". The space
        // between the dash and the marker hid the dash from the trim, so the
        // lookup asked LRCLIB for "Title -".
        assert_eq!(clean_title("Song - feat. Someone"), "Song");
        assert_eq!(clean_title("Song - ft. Someone"), "Song");
        assert_eq!(clean_title("Song - featuring Someone"), "Song");
        assert_eq!(clean_artist("Artist - feat. Guest"), "Artist");
        // A dash that belongs to the title stays.
        assert_eq!(clean_title("Hyphen - Ated feat. Someone"), "Hyphen - Ated");
    }

    #[test]
    fn artists_keep_their_first_name() {
        assert_eq!(clean_artist("TOOL;Tool"), "TOOL");
        assert_eq!(clean_artist("Artist feat. Guest"), "Artist");
        assert_eq!(clean_artist("Artist (feat. Guest)"), "Artist");
        assert_eq!(clean_artist("Beyoncé"), "Beyoncé");
    }

    #[test]
    fn matching_is_loose_about_case_accents_and_punctuation() {
        assert!(loose_match("Beyoncé", "beyonce"));
        assert!(loose_match("Rock & Roll", "rock and roll"));
        assert!(loose_match("Don't Stop", "dont stop"));
        assert!(loose_match("Song (Live)", "Song"));
        assert!(!loose_match("Something", "Else"));
        assert!(!loose_match("", "Else"));
    }

    fn record(track: &str, artist: &str, duration: f64, synced: bool) -> Record {
        Record {
            track_name: track.into(),
            artist_name: artist.into(),
            duration: Some(duration),
            instrumental: false,
            synced_lyrics: synced.then(|| "[00:01.00] a".to_string()),
            plain_lyrics: Some("a".to_string()),
        }
    }

    #[test]
    fn the_closest_length_wins_and_synced_breaks_ties() {
        let query = Query {
            artist: "Artist".into(),
            title: "Song".into(),
            album: String::new(),
            duration_ms: 200_000,
        };
        let picked = pick(
            vec![
                record("Song", "Artist", 260.0, true),
                record("Song", "Artist", 201.0, false),
                record("Song", "Artist", 202.0, true),
                record("Other", "Artist", 200.0, true),
            ],
            &query,
        )
        .unwrap();
        assert_eq!(picked.duration, Some(202.0));
        assert!(pick(vec![record("Song", "Artist", 400.0, true)], &query).is_none());
    }

    /// An absurd timestamp from remote LRC text must not panic (debug) or
    /// wrap (release); the stamp is rejected and the text is left plain.
    #[test]
    fn an_overflowing_timestamp_is_rejected() {
        assert_eq!(super::leading_stamp("[4294967295:00] x"), None);
        assert_eq!(super::leading_stamp("[0:4294967295] x"), None);
        assert_eq!(super::leading_stamp("[999999999999:00] x"), None);
        assert_eq!(super::leading_stamp("[1:02.5] x"), Some((62_500, 8)));
        let lines = parse_lrc("[4294967295:00] Oversized\n[00:05]Fine");
        let times: Vec<u32> = lines.iter().filter_map(|line| line.at_ms).collect();
        assert_eq!(times, vec![5_000]);
        assert!(
            !lines.iter().any(|line| line.text.contains("Oversized")),
            "the rejected-stamp line became a timed line: {lines:?}"
        );
    }

    #[test]
    fn lrc_lines_parse_and_sort() {
        let lines = parse_lrc(
            "[ar:Someone]\n[00:12.50]First\n[00:05]Early\n[01:00.1][02:00.123]Twice\n\nNo stamp\n",
        );
        let times: Vec<u32> = lines.iter().filter_map(|line| line.at_ms).collect();
        assert_eq!(times, vec![5_000, 12_500, 60_100, 120_123]);
        assert_eq!(lines[0].text, "Early");
        assert_eq!(lines[2].text, "Twice");
        assert_eq!(lines[3].text, "Twice");
    }

    #[test]
    fn the_active_line_is_the_last_one_started() {
        let lyrics = Lyrics {
            lines: parse_lrc("[00:05]a\n[00:10]b\n[00:15]c"),
            synced: true,
            instrumental: false,
        };
        assert_eq!(lyrics.active_line(0), None);
        assert_eq!(lyrics.active_line(5_000), Some(0));
        assert_eq!(lyrics.active_line(12_000), Some(1));
        assert_eq!(lyrics.active_line(99_000), Some(2));
        let plain = Lyrics {
            lines: vec![Line::default()],
            synced: false,
            instrumental: false,
        };
        assert_eq!(plain.active_line(5_000), None);
    }

    #[test]
    fn records_turn_into_lyrics() {
        let mut instrumental = record("Song", "Artist", 100.0, false);
        instrumental.instrumental = true;
        assert!(instrumental.lyrics().unwrap().instrumental);
        let synced = record("Song", "Artist", 100.0, true).lyrics().unwrap();
        assert!(synced.synced);
        let plain = record("Song", "Artist", 100.0, false).lyrics().unwrap();
        assert!(!plain.synced);
        assert_eq!(plain.lines.len(), 1);
        let nothing = Record::default();
        assert!(nothing.lyrics().is_none());
    }

    #[test]
    fn spotify_pauses_stay_and_pause_only_answers_do_not() {
        let json = serde_json::json!({
            "lyrics": {
                "syncType": "LINE_SYNCED",
                "lines": [
                    {"startTimeMs": "0", "words": ""},
                    {"startTimeMs": "5000", "words": "A verse"},
                    {"startTimeMs": "9000", "words": "\u{266a}"},
                    {"startTimeMs": "20000", "words": "Next verse"},
                ],
            }
        });
        let found = from_spotify(&json).unwrap();
        assert_eq!(found.lines.len(), 4);
        assert!(is_pause_text(&found.lines[0].text));
        assert!(is_pause_text(&found.lines[2].text));
        let only_pauses = serde_json::json!({
            "lyrics": {
                "syncType": "LINE_SYNCED",
                "lines": [{"startTimeMs": "0", "words": ""}],
            }
        });
        assert!(from_spotify(&only_pauses).is_none());
        // LRC keeps its empty timed lines too.
        let timed = parse_lrc("[00:00.00]\n[00:05.00]A verse\n[00:09.00]♪\n[00:20.00]Next");
        assert_eq!(timed.len(), 4);
        assert!(is_pause_text(&timed[0].text));
    }

    /// A server payload may list lines in any order; ingest sorts them by
    /// start time because the view's active-line lookup assumes order.
    #[test]
    fn server_lines_arrive_sorted() {
        let payload = serde_json::json!({
            "synced": [
                {"startTime": 5000, "text": "third"},
                {"startTime": 1000, "text": "first"},
                {"startTime": 3000, "text": "second"},
            ],
            "karaoke": [
                {"startTime": 7000, "text": [{"time": 500, "word": "later "}]},
                {"startTime": 2000, "text": [{"time": 500, "word": "sooner "}]},
            ],
        });
        let result = FetchedLyrics::from_server_payload(&payload, "x").unwrap();
        let synced: Vec<Option<u32>> = result
            .synced
            .as_ref()
            .unwrap()
            .iter()
            .map(|line| line.at_ms)
            .collect();
        assert_eq!(synced, vec![Some(1000), Some(3000), Some(5000)]);
        let karaoke: Vec<u32> = result
            .karaoke
            .as_ref()
            .unwrap()
            .iter()
            .map(|line| line.at_ms)
            .collect();
        assert_eq!(karaoke, vec![2000, 7000]);
    }

    #[test]
    fn server_payloads_validate_to_slots_or_a_miss() {
        let payload = serde_json::json!({
            "karaoke": [
                {"startTime": 1000, "endTime": 4000, "text": [
                    {"word": "Hel", "time": 300},
                    {"word": "lo", "time": -5},
                    {"word": " world", "time": 700},
                ]},
                {"startTime": -10, "text": [{"word": "bad", "time": 100}]},
                {"startTime": 9000, "text": [{"word": "x", "time": "soon"}]},
            ],
            "synced": [
                {"startTime": 1000, "endTime": 4000, "text": "Hello world"},
                {"startTime": 9000, "text": ""},
                {"startTime": "oops", "text": "dropped"},
                {"startTime": 12000.4, "text": "\u{266a}", "performer": "Ada"},
            ],
            "unsynced": [{"text": "Hello world"}, "plain string", {"text": ""}],
            "copyright": "(c) Someone",
            "displayName": "Musixmatch",
            "translation": {
                "language": null,
                "lines": [{"startTime": 1000, "text": "translated", "originalText": "Hello world"}],
            },
            "translationAvailable": ["en", 7, "fr"],
        });
        let result = FetchedLyrics::from_server_payload(&payload, "Musixmatch").unwrap();
        assert_eq!(result.source_id.as_deref(), Some("musixmatch"));
        assert_eq!(result.source_name.as_deref(), Some("Musixmatch"));
        assert!(!result.instrumental);
        let karaoke = result.karaoke.as_ref().unwrap();
        assert_eq!(karaoke.len(), 1);
        // The negative-time word drops, the line stays.
        assert_eq!(karaoke[0].plain_text(), "Hel world");
        assert_eq!(karaoke[0].end_at_ms, Some(4000));
        let synced = result.synced.as_ref().unwrap();
        assert_eq!(synced.len(), 2);
        assert_eq!(synced[0].end_at_ms, Some(4000));
        assert_eq!(synced[1].at_ms, Some(12_000));
        assert_eq!(synced[1].performer.as_deref(), Some("Ada"));
        assert_eq!(result.unsynced.as_ref().unwrap().len(), 2);
        assert_eq!(
            result.translation.as_ref().unwrap().lines[0].text,
            "translated"
        );
        assert_eq!(result.translation_available, ["en", "fr"]);
        assert!(result.fills(LyricsMode::Karaoke));
        assert!(result.has_content());
        // An all-empty payload is a miss, never a stored success.
        let empty = serde_json::json!({"karaoke": null, "synced": [], "unsynced": [{"text": ""}]});
        assert!(FetchedLyrics::from_server_payload(&empty, "x").is_none());
        assert!(FetchedLyrics::from_server_payload(&serde_json::json!(null), "x").is_none());
    }

    #[test]
    fn legacy_answers_round_trip_through_slots() {
        let synced = Lyrics {
            lines: parse_lrc("[00:05]a\n[00:10]b"),
            synced: true,
            instrumental: false,
        };
        let fetched = FetchedLyrics::from_legacy(&synced, "LRCLIB", "LRCLIB").unwrap();
        assert!(fetched.fills(LyricsMode::Synced));
        assert_eq!(fetched.legacy(), synced);
        let plain = Lyrics {
            lines: vec![Line {
                at_ms: None,
                text: "words".to_string(),
            }],
            synced: false,
            instrumental: false,
        };
        let fetched = FetchedLyrics::from_legacy(&plain, "local", "Local file").unwrap();
        assert!(fetched.fills(LyricsMode::Unsynced));
        assert_eq!(fetched.legacy(), plain);
        let instrumental = Lyrics {
            instrumental: true,
            ..Lyrics::default()
        };
        let fetched = FetchedLyrics::from_legacy(&instrumental, "LRCLIB", "LRCLIB").unwrap();
        assert!(fetched.instrumental && !fetched.has_content());
        assert!(fetched.legacy().instrumental);
        assert!(FetchedLyrics::from_legacy(&Lyrics::default(), "x", "X").is_none());
    }

    /// A provider change drops its cached results wherever they sit, found
    /// by the envelope's source id (a legacy envelope falls back to the
    /// result's own id), without touching another provider's files.
    #[test]
    fn invalidating_a_provider_clears_its_disk_cache() {
        let root = std::env::temp_dir().join(format!(
            "spotifast-lyrics-invalidate-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let result = |source: &str| FetchedLyrics {
            synced: Some(vec![SlotLine {
                at_ms: Some(0),
                text: "words".to_string(),
                ..SlotLine::default()
            }]),
            source_id: Some(source.to_string()),
            ..FetchedLyrics::default()
        };
        let first = server_cache_path(&root, "spotify:track:one", "musixmatch");
        let second = server_cache_path(&root, "spotify:track:two", "lrclib");
        store_fetched(
            &first,
            "spotify:track:one",
            "musixmatch",
            &result("musixmatch"),
            Some("1.0.0"),
        );
        store_fetched(
            &second,
            "spotify:track:two",
            "lrclib",
            &result("lrclib"),
            Some("1.0.0"),
        );
        // A legacy envelope without the new fields still matches by result.
        let legacy = server_cache_path(&root, "spotify:track:three", "musixmatch");
        let legacy_body = serde_json::json!({
            "version": FETCHED_CACHE_VERSION,
            "result": result("musixmatch"),
        });
        std::fs::write(&legacy, legacy_body.to_string()).unwrap();
        assert_eq!(invalidate_cached_provider(&root, "musixmatch"), 2);
        assert!(!first.exists(), "current-provider file survived");
        assert!(!legacy.exists(), "legacy envelope survived");
        assert!(second.exists(), "another provider's file was removed");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Pruning removes interrupted-write temp files and caps the number of
    /// cache files, keeping fresh entries and unrelated files.
    #[test]
    fn the_lyrics_cache_is_pruned_and_capped() {
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".server-a.json.tmp-1-2"), "partial").unwrap();
        std::fs::write(root.join("notes.txt"), "keep").unwrap();
        for index in 0..6 {
            std::fs::write(root.join(format!("server-{index}.json")), "{}").unwrap();
        }
        let removed = prune_cache(&root, 3);
        assert!(removed >= 3, "removed only {removed}");
        assert!(!root.join(".server-a.json.tmp-1-2").exists(), "temp kept");
        assert!(root.join("notes.txt").exists(), "unrelated file removed");
        let kept = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("server-"))
            .count();
        assert_eq!(kept, 3, "cap not enforced");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn cache_writes_are_atomic_and_leave_no_temp_files() {
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path = root.join("server-abc.json");
        write_atomically(&path, "first");
        write_atomically(&path, "second");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let mut names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["server-abc.json"], "temp files left behind");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn fetched_cache_round_trips_and_honours_the_server_version() {
        let root =
            std::env::temp_dir().join(format!("spotifast-lyrics-fetched-{}", std::process::id()));
        let path = root.join("fetched.json");
        let result = FetchedLyrics {
            synced: Some(vec![SlotLine {
                at_ms: Some(1000),
                text: "words".to_string(),
                ..SlotLine::default()
            }]),
            source_id: Some("lrclib".to_string()),
            ..FetchedLyrics::default()
        };
        store_fetched(&path, "spotify:track:x", "lrclib", &result, Some("1.0.0"));
        assert_eq!(cached_fetched(&path, Some("1.0.0")), Some(result.clone()));
        assert_eq!(cached_fetched(&path, None), Some(result));
        assert_eq!(cached_fetched(&path, Some("2.0.0")), None);
        // An old-format cache file still reads as a legacy miss-or-hit.
        let legacy_path = root.join("legacy.json");
        write_cache(&legacy_path, &None);
        assert_eq!(read_cache_contents(&legacy_path), Some(None));
        let _ = std::fs::remove_dir_all(root);
    }

    /// Only the displayed provider's entry exists on disk, and a read
    /// drops it when the server version or the settings digest moved.
    #[test]
    fn displayed_cache_round_trips_and_drops_on_guard_change() {
        let root = std::env::temp_dir().join(format!(
            "spotifast-lyrics-displayed-{}",
            std::process::id()
        ));
        let result = FetchedLyrics {
            synced: Some(vec![SlotLine {
                at_ms: Some(1000),
                text: "words".to_string(),
                ..SlotLine::default()
            }]),
            source_id: Some("musixmatch".to_string()),
            ..FetchedLyrics::default()
        };
        let mut values: std::collections::BTreeMap<
            String,
            std::collections::BTreeMap<String, String>,
        > = std::collections::BTreeMap::new();
        values
            .entry("musixmatch".to_string())
            .or_default()
            .insert("mode".to_string(), "synced".to_string());
        let digest = crate::lyrics_server::provider_settings_digest(&values, "musixmatch");
        store_displayed_fetched(
            &root,
            "spotify:track:x",
            "musixmatch",
            &result,
            Some("1.0.0"),
            &digest,
        );
        assert_eq!(
            cached_displayed_fetched(&root, "spotify:track:x", Some("1.0.0"), &values),
            Some(result.clone())
        );
        // Server version moved: dropped and deleted.
        assert_eq!(
            cached_displayed_fetched(&root, "spotify:track:x", Some("2.0.0"), &values),
            None
        );
        assert!(!displayed_cache_path(&root, "spotify:track:x").exists());
        // Settings digest moved: dropped and deleted.
        store_displayed_fetched(
            &root,
            "spotify:track:x",
            "musixmatch",
            &result,
            Some("1.0.0"),
            &digest,
        );
        values
            .get_mut("musixmatch")
            .unwrap()
            .insert("mode".to_string(), "karaoke".to_string());
        assert_eq!(
            cached_displayed_fetched(&root, "spotify:track:x", Some("1.0.0"), &values),
            None
        );
        assert!(!displayed_cache_path(&root, "spotify:track:x").exists());
        let _ = std::fs::remove_dir_all(root);
    }
}
