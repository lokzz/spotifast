// TAG::AI generated code
//! Client for the lyric Provider Server (`server_v1`): the user's own
//! component that runs the lyric providers and streams sweep events back
//! over one SSE POST per sweep. Spotifast implements no providers itself;
//! this module is only transport: meta, roster, config push, and the sweep
//! stream, with frames translated into the shared sweep vocabulary. One
//! malformed frame never ends a stream: it is skipped and the rest still
//! ingest, as the reference client guarantees.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::lyrics::Query;

/// The wire protocol this client speaks (`server_v1/protocol.js`).
pub const PROTOCOL_VERSION: u32 = 1;
/// Sweep budget and park clocks, the reference defaults, echoed to the
/// server per sweep.
pub const BUDGET_MS: u32 = 3000;
pub const PARK_MS: u32 = 30000;
/// The client id our config snapshots are stored under on the server.
pub const CLIENT_ID: &str = "spotifast";
/// How long meta and roster lookups may take before the server counts as
/// unreachable and the data fallback answers instead.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a configuration's meta + roster stay fresh, so successive
/// sweeps do not pay the two lookups again; a failure is remembered for a
/// shorter while so an unreachable server is not hammered.
const PREP_FRESH: Duration = Duration::from_secs(60);
const PREP_NEGATIVE: Duration = Duration::from_secs(10);

/// The server's meta and roster for one configuration, kept briefly.
struct PrepEntry {
    config: ServerConfig,
    at: std::time::Instant,
    result: Option<(Meta, Vec<RosterProvider>)>,
}

static PREP: std::sync::OnceLock<std::sync::Mutex<Option<PrepEntry>>> = std::sync::OnceLock::new();

/// What a cached prep entry means for a lookup now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrepState {
    /// The meta and roster are recent enough to reuse.
    Fresh,
    /// The last attempt failed recently: fail fast instead of retrying.
    Failed,
    /// Absent, other configuration, or older than its window.
    Stale,
}

fn prep_state(entry: &PrepEntry, config: &ServerConfig) -> PrepState {
    if entry.config != *config {
        return PrepState::Stale;
    }
    let age = entry.at.elapsed();
    match &entry.result {
        Some(_) if age < PREP_FRESH => PrepState::Fresh,
        None if age < PREP_NEGATIVE => PrepState::Failed,
        _ => PrepState::Stale,
    }
}

/// Whether this configuration still needs pushing to the server.
fn push_needed(
    last: Option<&(ServerConfig, Vec<String>)>,
    config: &ServerConfig,
    queue: &[String],
) -> bool {
    last.is_none_or(|(pushed, pushed_queue)| pushed != config || pushed_queue != queue)
}

/// The meta and roster for `config`, from a short cache keyed by the whole
/// configuration (a changed value, queue or transport misses it).
pub async fn fetch_prep(
    http: &reqwest::Client,
    config: &ServerConfig,
) -> Result<(Meta, Vec<RosterProvider>, bool)> {
    {
        let guard = PREP
            .get_or_init(|| std::sync::Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = guard.as_ref() {
            match prep_state(entry, config) {
                PrepState::Fresh => {
                    let result = entry.result.clone().unwrap_or_default();
                    return Ok((result.0, result.1, true));
                }
                PrepState::Failed => {
                    anyhow::bail!("lyric server unreachable (recently failed)");
                }
                PrepState::Stale => {}
            }
        }
    }
    let result = async {
        let meta = fetch_meta(http, config).await?;
        let roster = fetch_roster(http, config).await?;
        Ok::<_, anyhow::Error>((meta, roster))
    }
    .await;
    let mut guard = PREP
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(PrepEntry {
        config: config.clone(),
        at: std::time::Instant::now(),
        result: result.as_ref().ok().cloned(),
    });
    result.map(|(meta, roster)| (meta, roster, false))
}

/// The last configuration pushed to the server, so an unchanged one is not
/// sent again before every sweep.
static PUSHED: std::sync::OnceLock<std::sync::Mutex<Option<(ServerConfig, Vec<String>)>>> =
    std::sync::OnceLock::new();

/// Pushes the configuration unless exactly this one was pushed already.
pub async fn push_config_once(
    http: &reqwest::Client,
    config: &ServerConfig,
    queue: &[String],
) -> Result<()> {
    {
        let guard = PUSHED
            .get_or_init(|| std::sync::Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !push_needed(guard.as_ref(), config, queue) {
            return Ok(());
        }
    }
    push_config(http, config, queue).await?;
    let mut guard = PUSHED
        .get_or_init(|| std::sync::Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some((config.clone(), queue.to_vec()));
    Ok(())
}

/// The server settings a fetch carries from `Settings`: where it lives,
/// whether requests proxy, which providers to prefer or skip, and the
/// per-provider values to push.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerConfig {
    pub enabled: bool,
    pub url: String,
    pub proxy: bool,
    pub proxy_template: String,
    pub flaresolverr_url: String,
    /// Preferred ordered queue; merged with the roster (see
    /// [`Self::merged_queue`]).
    pub providers: Vec<String>,
    /// Roster providers never queued.
    pub disabled: Vec<String>,
    /// Per-provider config values, by provider id then key.
    pub values: BTreeMap<String, BTreeMap<String, String>>,
}

impl ServerConfig {
    /// The URL for `path` on the server, through the proxy template when
    /// proxying is on and a template is set (`{url}` is replaced, or the
    /// target appended when the template has no placeholder).
    pub fn endpoint(&self, path: &str) -> String {
        let base = crate::settings::lyrics_server_base_url(&self.url);
        let target = format!("{base}{path}");
        if self.proxy && !self.proxy_template.trim().is_empty() {
            let template = self.proxy_template.trim();
            if template.contains("{url}") {
                template.replace("{url}", &target)
            } else {
                format!("{template}{target}")
            }
        } else {
            target
        }
    }

    /// The transport block sweeps and config pushes carry: the proxy
    /// template when proxying, the FlareSolverr URL when set. Absent keys
    /// keep the server's own defaults.
    pub fn transport(&self) -> serde_json::Value {
        let mut transport = serde_json::Map::new();
        if self.proxy && !self.proxy_template.trim().is_empty() {
            transport.insert(
                "proxyTemplate".to_string(),
                serde_json::Value::String(self.proxy_template.trim().to_string()),
            );
        }
        if !self.flaresolverr_url.trim().is_empty() {
            transport.insert(
                "flaresolverrUrl".to_string(),
                serde_json::Value::String(self.flaresolverr_url.trim().to_string()),
            );
        }
        serde_json::Value::Object(transport)
    }

    /// This provider's settings digest (`ProviderFields.js:95-106`):
    /// a stable hash of its user-editable values, credentials (`token`)
    /// excluded, so a token rotation never invalidates cached lyrics
    /// but a mode/language change does. Empty when nothing is set.
    pub fn settings_digest(&self, provider: &str) -> String {
        provider_settings_digest(&self.values, provider)
    }

    /// The sweep queue: preferred providers (that the roster has) in
    /// preference order, then the rest of the roster in roster order,
    /// minus the disabled. With no preference naming any roster provider,
    /// the queue is the roster order (minus disabled).
    pub fn merged_queue(&self, roster: &[RosterProvider]) -> Vec<String> {
        let known: Vec<&str> = roster.iter().map(|provider| provider.id.as_str()).collect();
        let mut queue: Vec<String> = Vec::new();
        for preferred in &self.providers {
            if known.contains(&preferred.as_str())
                && !self.disabled.contains(preferred)
                && !queue.contains(preferred)
            {
                queue.push(preferred.clone());
            }
        }
        for id in known {
            if !self.disabled.iter().any(|disabled| disabled == id)
                && !queue.iter().any(|queued| queued == id)
            {
                queue.push(id.to_string());
            }
        }
        queue
    }

    /// The sweep queue for `slot`: [`Self::merged_queue`] minus roster
    /// providers whose declared `modes` exclude the slot. With no slot, or
    /// a provider whose roster entry declares no modes, the queue is
    /// unchanged (`fetch.js:876-888` `_desiredQueue`).
    pub fn queue_for_slot(
        &self,
        roster: &[RosterProvider],
        slot: Option<crate::lyrics::LyricsMode>,
    ) -> Vec<String> {
        let queue = self.merged_queue(roster);
        let Some(slot) = slot else {
            return queue;
        };
        queue
            .into_iter()
            .filter(|id| {
                roster
                    .iter()
                    .find(|provider| &provider.id == id)
                    .is_none_or(|provider| provider.supports_mode(slot))
            })
            .collect()
    }
}

/// Stable digest of one provider's user-editable settings, credentials
/// excluded (`ProviderFields.js:95-106`): djb2 over sorted
/// `key=value;` chunks, base36, empty when no value is set. Computed
/// over Unicode scalar values rather than the reference's UTF-16 code
/// units; the digest is only ever compared against this client's own
/// stored entries.
pub fn provider_settings_digest(
    values: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    provider: &str,
) -> String {
    let Some(provider_values) = values.get(provider) else {
        return String::new();
    };
    let mut keys: Vec<&String> = provider_values
        .keys()
        .filter(|key| key.as_str() != "token")
        .collect();
    if keys.is_empty() {
        return String::new();
    }
    keys.sort();
    let mut hash: u32 = 5381;
    for key in keys {
        let chunk = format!("{key}={};", provider_values[key]);
        for character in chunk.chars() {
            hash = hash
                .wrapping_shl(5)
                .wrapping_add(hash)
                .wrapping_add(character as u32);
        }
    }
    // Base36, as the reference's `hash.toString(36)`.
    let mut digits = Vec::new();
    let mut remaining = hash;
    loop {
        let digit = (remaining % 36) as u8;
        digits.push(match digit {
            0..=9 => b'0' + digit,
            _ => b'a' + digit - 10,
        });
        remaining /= 36;
        if remaining == 0 {
            break;
        }
    }
    digits.reverse();
    String::from_utf8(digits).unwrap_or_default()
}

/// `/meta`: the server's versions and limits.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Meta {
    pub server_version: String,
    pub protocol_version: u32,
    pub config_hash: String,
}

/// One provider's declared config item on the roster surface.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RosterConfigItem {
    pub key: String,
    pub label: String,
    /// `select`, `secret`, `text` and friends, as declared.
    pub kind: String,
    pub required: bool,
    pub generated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// One roster provider: id, display name, description, transports, config
/// schema and the slots it supports. `modes` is the server's declared
/// subset of `karaoke`, `synced` and `unsynced` (`ProviderFields.js:120`);
/// an empty list means an older server that declared none, so the client
/// keeps its previous all-slots behaviour.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RosterProvider {
    pub id: String,
    pub display_name: String,
    pub desc: String,
    #[serde(default)]
    pub transport: Vec<String>,
    #[serde(default)]
    pub config: Vec<RosterConfigItem>,
    #[serde(default)]
    pub modes: Vec<String>,
}

impl RosterProvider {
    /// Whether this provider supports `mode`. When the roster declared
    /// `modes`, that list is authoritative over the client's static copy
    /// (`fetch.js:876-888`); without declared modes every slot is allowed.
    pub fn supports_mode(&self, mode: crate::lyrics::LyricsMode) -> bool {
        self.modes.is_empty()
            || self
                .modes
                .iter()
                .any(|declared| declared.eq_ignore_ascii_case(mode.name()))
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct ProvidersBody {
    #[serde(default)]
    providers: Vec<RosterProvider>,
}

/// `GET /meta`.
pub async fn fetch_meta(http: &reqwest::Client, config: &ServerConfig) -> Result<Meta> {
    let body: Meta = get_json(http, config, "/meta").await?;
    Ok(body)
}

/// `GET /providers`: the roster surface.
pub async fn fetch_roster(
    http: &reqwest::Client,
    config: &ServerConfig,
) -> Result<Vec<RosterProvider>> {
    let body: ProvidersBody = get_json(http, config, "/providers").await?;
    Ok(body.providers)
}

/// `POST /config`: store this client's provider values, queue preference
/// and transport on the server, so its cache invalidation sees changes.
pub async fn push_config(
    http: &reqwest::Client,
    config: &ServerConfig,
    queue: &[String],
) -> Result<()> {
    let values: serde_json::Value = serde_json::to_value(&config.values)?;
    let body = serde_json::json!({
        "clientId": CLIENT_ID,
        "values": values,
        "providers": queue,
        "transport": config.transport(),
    });
    let response = http
        .post(config.endpoint("/config"))
        .json(&body)
        .timeout(LOOKUP_TIMEOUT)
        .send()
        .await
        .context("cannot reach the lyric server")?;
    if !response.status().is_success() {
        anyhow::bail!("lyric server answered {}", response.status());
    }
    Ok(())
}

async fn get_json<T: serde::de::DeserializeOwned>(
    http: &reqwest::Client,
    config: &ServerConfig,
    path: &str,
) -> Result<T> {
    let response = http
        .get(config.endpoint(path))
        .timeout(LOOKUP_TIMEOUT)
        .send()
        .await
        .context("cannot reach the lyric server")?;
    if !response.status().is_success() {
        anyhow::bail!("lyric server answered {}", response.status());
    }
    Ok(response
        .json()
        .await
        .context("unexpected answer from the lyric server")?)
}

/// The track info a sweep carries: what the server providers read
/// (`uri`, `title`, `artist`, `album`, `duration` in milliseconds).
pub fn track_info(uri: &str, query: &Query) -> serde_json::Value {
    serde_json::json!({
        "uri": uri,
        "title": query.title,
        "artist": query.artist,
        "album": query.album,
        "duration": query.duration_ms,
    })
}

/// One sweep request body, as `POST /fetch` accepts it.
#[derive(Clone, Debug)]
pub struct SweepBody {
    pub uri: String,
    pub info: serde_json::Value,
    pub queue: Vec<String>,
    /// Lowercase provider ids the client already knows for this track and
    /// slot (stored results plus tried ledger). They stay in `queue` for
    /// the server cache, but a cached hit from one never stops a find-one
    /// (`ProviderServer.js:403-407`, `core/sweep.js`).
    pub known: Vec<String>,
    /// The wanted slot's wire name, or `None` for auto.
    pub slot: Option<String>,
    pub stop_on_hit: bool,
    pub prefetch: bool,
    pub budget_ms: u32,
    pub park_ms: u32,
    pub sweep_id: String,
}

impl SweepBody {
    /// The request JSON: config values and transport ride along from the
    /// server settings. The Spotify bearer, when the session minted one,
    /// travels as `auth.spotifyToken` (the server maps it onto the
    /// spotify provider's roster token credential); other provider
    /// credentials travel in the values. The token is never logged.
    pub fn request_json(
        &self,
        config: &ServerConfig,
        spotify_token: Option<&str>,
    ) -> serde_json::Value {
        let auth = match spotify_token {
            Some(token) if !token.is_empty() => serde_json::json!({ "spotifyToken": token }),
            _ => serde_json::json!({}),
        };
        // The session token always wins for spotify: a stored values
        // token (typed before this wiring existed) never competes with
        // it, matching the server's own auth-over-values mapping.
        let mut values = config.values.clone();
        if spotify_token.is_some_and(|token| !token.is_empty())
            && let Some(spotify) = values.get_mut("spotify")
        {
            spotify.remove("token");
        }
        serde_json::json!({
            "clientId": CLIENT_ID,
            "sweepId": self.sweep_id,
            "uri": self.uri,
            "info": self.info,
            "queue": self.queue,
            "known": self.known,
            "slot": self.slot,
            "stopOnHit": self.stop_on_hit,
            "prefetch": self.prefetch,
            "budgetMs": self.budget_ms,
            "parkMs": self.park_ms,
            "values": values,
            "auth": auth,
            "transport": config.transport(),
        })
    }
}

/// One frame of a sweep stream, translated from the wire's event types.
/// `Stored.payload` is `None` on a prefetch sweep (the server ships no
/// body then) and when the frame carried none.
#[derive(Clone, Debug, PartialEq)]
pub enum WireEvent {
    Try {
        id: String,
    },
    Stage {
        id: String,
        n: u32,
        total: u32,
        name: String,
    },
    Stored {
        id: String,
        slots: Vec<String>,
        cached: bool,
        payload: Option<serde_json::Value>,
    },
    Miss {
        id: String,
        reason: String,
    },
    Parked {
        id: String,
    },
    LateStored {
        id: String,
        slots: Vec<String>,
        payload: Option<serde_json::Value>,
    },
    LateDropped {
        id: String,
        reason: String,
    },
    Done {
        hits: Vec<String>,
        /// Whether any provider actually ran over the network (the rest
        /// answered from the server's caches).
        networked: bool,
    },
    /// A frame whose type this client does not know; carried past.
    Unknown(String),
}

impl WireEvent {
    /// The provider id this frame is about, if any.
    pub fn id(&self) -> Option<&str> {
        match self {
            WireEvent::Try { id }
            | WireEvent::Stage { id, .. }
            | WireEvent::Stored { id, .. }
            | WireEvent::Miss { id, .. }
            | WireEvent::Parked { id }
            | WireEvent::LateStored { id, .. }
            | WireEvent::LateDropped { id, .. } => Some(id),
            WireEvent::Done { .. } | WireEvent::Unknown(_) => None,
        }
    }

    /// Whether this frame is a provider outcome (not a bare `try`): the
    /// overlay never shows an outcome before its row exists.
    pub fn is_outcome(&self) -> bool {
        matches!(
            self,
            WireEvent::Stage { .. }
                | WireEvent::Stored { .. }
                | WireEvent::Miss { .. }
                | WireEvent::Parked { .. }
                | WireEvent::LateStored { .. }
                | WireEvent::LateDropped { .. }
        )
    }
}

/// The largest single SSE frame accepted from the lyric server. A frame is
/// one provider event; anything larger is a broken or hostile stream.
const MAX_FRAME_BYTES: usize = 1 << 20;
/// The most bytes a whole sweep stream may deliver.
const MAX_STREAM_BYTES: usize = 4 << 20;
/// A sweep never runs longer than this, however long the server trickles
/// keepalives: a parked provider needs PARK_MS, so the cap is generous but
/// finite.
const MAX_SWEEP: Duration = Duration::from_secs(180);

/// Incremental SSE frame splitter: bytes in, complete frame texts out.
/// Frames are split on a blank line in any line-ending style (LF, CRLF or
/// CR), and each frame is decoded once, so a multi-byte character split
/// across two TCP chunks is never mangled.
struct SseFramer {
    buffer: Vec<u8>,
    /// Largest frame accepted; an endless unterminated frame must not grow
    /// the buffer without bound.
    max_frame: usize,
}

impl Default for SseFramer {
    fn default() -> Self {
        Self {
            buffer: Vec::new(),
            max_frame: MAX_FRAME_BYTES,
        }
    }
}

impl SseFramer {
    fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(bytes);
        let mut frames = Vec::new();
        while let Some((end, separator)) = frame_boundary(&self.buffer) {
            let frame: Vec<u8> = self.buffer.drain(..end + separator).take(end).collect();
            if frame.len() <= self.max_frame {
                frames.push(String::from_utf8_lossy(&frame).into_owned());
            }
        }
        frames
    }

    /// The bytes of an unterminated frame held so far.
    fn buffered_bytes(&self) -> usize {
        self.buffer.len()
    }

    /// The trailing frame with no blank-line terminator, when one is left.
    fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buffer);
        (!rest.iter().all(u8::is_ascii_whitespace))
            .then(|| String::from_utf8_lossy(&rest).into_owned())
    }
}

/// Whether the sweep has run past its total deadline.
fn sweep_deadline_exceeded(elapsed: Duration) -> bool {
    elapsed >= MAX_SWEEP
}

/// Where the next frame ends and how long its blank-line separator is.
fn frame_boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut earliest: Option<(usize, usize)> = None;
    for separator in [&b"\r\n\r\n"[..], &b"\n\n"[..], &b"\r\r"[..]] {
        if let Some(at) = buffer
            .windows(separator.len())
            .position(|window| window == separator)
            && earliest.is_none_or(|(held, _)| at < held)
        {
            earliest = Some((at, separator.len()));
        }
    }
    earliest
}

/// Parses one SSE frame's `data:` lines into a wire event. Per the SSE
/// spec every `data:` line is joined with a newline; `None` for a frame
/// with no data or malformed JSON, which the caller skips.
pub fn parse_frame(frame: &str) -> Option<WireEvent> {
    let mut data = String::new();
    for row in frame.lines() {
        let row = row.trim_start();
        if let Some(rest) = row.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }
    if data.is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(data.trim()).ok()?;
    let text = |key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let number = |key: &str| value.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let slots = value
        .get("slots")
        .and_then(|slots| slots.as_array())
        .map(|slots| {
            slots
                .iter()
                .filter_map(|slot| slot.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let payload = value
        .get("payload")
        .filter(|payload| !payload.is_null())
        .cloned();
    Some(match text("type").as_str() {
        "try" => WireEvent::Try { id: text("id") },
        "stage" => WireEvent::Stage {
            id: text("id"),
            n: number("n"),
            total: number("total"),
            name: text("name"),
        },
        "stored" => WireEvent::Stored {
            id: text("id"),
            slots,
            // Current servers name provenance `origin` ("cache" or
            // "network"); older ones sent a `cached` flag. Either marks
            // a cache answer.
            cached: text("origin") == "cache"
                || value
                    .get("cached")
                    .and_then(|c| c.as_bool())
                    .unwrap_or(false),
            payload,
        },
        "miss" => WireEvent::Miss {
            id: text("id"),
            reason: text("reason"),
        },
        "parked" => WireEvent::Parked { id: text("id") },
        "late-stored" => WireEvent::LateStored {
            id: text("id"),
            slots,
            payload,
        },
        "late-dropped" => WireEvent::LateDropped {
            id: text("id"),
            reason: text("reason"),
        },
        "done" => WireEvent::Done {
            hits: value
                .get("hits")
                .and_then(|hits| hits.as_array())
                .map(|hits| {
                    hits.iter()
                        .filter_map(|hit| hit.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            networked: value
                .get("networked")
                .and_then(|flag| flag.as_bool())
                .unwrap_or(false),
        },
        other => WireEvent::Unknown(other.to_string()),
    })
}

/// How a sweep stream ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweepOutcome {
    /// Hits the server named at `done`.
    pub hits: Vec<String>,
    /// Whether the stream carried `done` at all.
    pub done_seen: bool,
}

/// Runs one sweep stream, calling `on_event` for every parseable frame in
/// order. Frames keep arriving after `done` (late outcomes ride the same
/// stream); the read ends at stream close. A chunk that stalls past
/// `chunk_timeout` fails the sweep, as does a non-success HTTP answer;
/// events already delivered stay delivered either way.
pub async fn sweep<F: FnMut(WireEvent)>(
    http: &reqwest::Client,
    config: &ServerConfig,
    body: &SweepBody,
    spotify_token: Option<&str>,
    chunk_timeout: Duration,
    mut on_event: F,
) -> Result<SweepOutcome> {
    let mut response = http
        .post(config.endpoint("/fetch"))
        .header("Accept", "text/event-stream")
        .json(&body.request_json(config, spotify_token))
        .send()
        .await
        .context("cannot reach the lyric server")?;
    if !response.status().is_success() {
        let status = response.status();
        let detail = response
            .json::<serde_json::Value>()
            .await
            .ok()
            .and_then(|value| {
                value
                    .get("error")
                    .and_then(|error| error.get("message"))
                    .and_then(|message| message.as_str())
                    .map(str::to_string)
            })
            .unwrap_or_default();
        anyhow::bail!(
            "lyric server answered {status}{}",
            if detail.is_empty() {
                String::new()
            } else {
                format!(" ({detail})")
            }
        );
    }
    let mut outcome = SweepOutcome {
        hits: Vec::new(),
        done_seen: false,
    };
    let mut buffer = SseFramer::default();
    let started = std::time::Instant::now();
    let mut received = 0usize;
    loop {
        if sweep_deadline_exceeded(started.elapsed()) {
            anyhow::bail!("lyric server sweep exceeded its deadline");
        }
        let chunk = match tokio::time::timeout(chunk_timeout, response.chunk()).await {
            Ok(Ok(Some(bytes))) => bytes,
            Ok(Ok(None)) => break,
            Ok(Err(error)) => {
                return Err(error).context("lyric server stream broke");
            }
            Err(_) => anyhow::bail!("lyric server stream stalled"),
        };
        received = received.saturating_add(chunk.len());
        if received > MAX_STREAM_BYTES {
            anyhow::bail!("lyric server stream too large");
        }
        let frames = buffer.push(&chunk);
        if buffer.buffered_bytes() > MAX_FRAME_BYTES {
            anyhow::bail!("lyric server sent an oversized frame");
        }
        for frame in frames {
            if let Some(event) = parse_frame(&frame) {
                if let WireEvent::Done { hits, .. } = &event {
                    outcome.done_seen = true;
                    outcome.hits = hits.clone();
                }
                on_event(event);
            }
            // A malformed frame parses to None and is skipped: one bad
            // frame must never kill ingest for the providers after it.
        }
    }
    // A final frame without its blank-line terminator still counts.
    if let Some(rest) = buffer.finish()
        && let Some(event) = parse_frame(&rest)
    {
        if let WireEvent::Done { hits, .. } = &event {
            outcome.done_seen = true;
            outcome.hits = hits.clone();
        }
        on_event(event);
    }
    Ok(outcome)
}

#[cfg_attr(not(feature = "full-tests"), allow(dead_code))]
#[cfg(test)]
mod tests {
    use super::*;

    /// CRLF streams frame, multi-line `data:` joins per the SSE spec, and a
    /// UTF-8 character split across two TCP chunks is decoded intact.
    #[test]
    fn crlf_frames_join_their_data_lines_and_survive_split_characters() {
        let body = "event: sweep\r\ndata: {\"type\":\"miss\",\r\ndata: \"id\":\"lrclib\",\"reason\":\"none\"}\r\n\r\n";
        let mut framer = SseFramer::default();
        let bytes = body.as_bytes();
        // Split inside the two-byte UTF-8 character of a second frame.
        let mut frames = framer.push(&bytes[..10]);
        assert!(frames.is_empty());
        frames.extend(framer.push(&bytes[10..]));
        assert_eq!(frames.len(), 1, "CRLF frame not split: {frames:?}");
        let event = parse_frame(&frames[0]).expect("joined frame parses");
        assert_eq!(event.id(), Some("lrclib"));
        assert!(matches!(event, WireEvent::Miss { .. }));

        // Same frame delivered in pieces, splitting a multi-byte character.
        let text = "event: sweep\ndata: {\"type\":\"stored\",\"id\":\"lrclib\",\"slots\":[\"synced\"],\"payload\":{\"synced\":[{\"text\":\"café\"}]}}\n\n";
        let bytes = text.as_bytes();
        let split = text.find('é').expect("accented character");
        let mut framer = SseFramer::default();
        let mut frames = framer.push(&bytes[..split + 1]);
        frames.extend(framer.push(&bytes[split + 1..]));
        assert_eq!(frames.len(), 1);
        assert!(frames[0].contains("café"), "character mangled: {frames:?}");
        assert!(parse_frame(&frames[0]).is_some());
    }

    /// The stream is bounded: an oversized frame is dropped and an
    /// unterminated frame is visible to the loop's size check, and the
    /// sweep has a total deadline beyond the per-chunk timeout.
    #[test]
    fn a_sweep_stream_is_bounded_in_size_and_time() {
        let mut framer = SseFramer::default();
        let huge = vec![b'x'; MAX_FRAME_BYTES + 10];
        assert!(framer.push(&huge).is_empty(), "oversized frame emitted");
        let mut framer = SseFramer::default();
        framer.push(&vec![b'y'; MAX_FRAME_BYTES + 1]);
        assert!(framer.buffered_bytes() > MAX_FRAME_BYTES);
        assert!(!sweep_deadline_exceeded(MAX_SWEEP - Duration::from_secs(1)));
        assert!(sweep_deadline_exceeded(MAX_SWEEP));
    }

    #[test]
    fn an_unterminated_frame_still_parses_at_close() {
        let mut framer = SseFramer::default();
        assert!(
            framer
                .push(b"data: {\"type\":\"done\",\"hits\":[]}")
                .is_empty()
        );
        let rest = framer.finish().expect("trailing frame");
        assert!(matches!(parse_frame(&rest), Some(WireEvent::Done { .. })));
        assert!(framer.finish().is_none());
    }

    /// The prep cache only reuses a fresh, same-configuration entry (and a
    /// recent failure fails fast), and the push cache only skips exactly
    /// what was pushed.
    #[test]
    fn prep_and_push_caches_only_skip_matching_work() {
        let config = ServerConfig::default();
        let other = ServerConfig {
            url: "https://elsewhere".to_string(),
            ..ServerConfig::default()
        };
        let fresh = PrepEntry {
            config: config.clone(),
            at: std::time::Instant::now(),
            result: Some((Meta::default(), Vec::new())),
        };
        assert_eq!(prep_state(&fresh, &config), PrepState::Fresh);
        assert_eq!(prep_state(&fresh, &other), PrepState::Stale);
        let failed = PrepEntry {
            config: config.clone(),
            at: std::time::Instant::now(),
            result: None,
        };
        assert_eq!(prep_state(&failed, &config), PrepState::Failed);
        let old = PrepEntry {
            config: config.clone(),
            at: std::time::Instant::now() - PREP_FRESH - Duration::from_secs(1),
            result: Some((Meta::default(), Vec::new())),
        };
        assert_eq!(prep_state(&old, &config), PrepState::Stale);
        let queue = vec!["a".to_string()];
        assert!(push_needed(None, &config, &queue));
        let last = (config.clone(), queue.clone());
        assert!(!push_needed(Some(&last), &config, &queue));
        assert!(push_needed(Some(&last), &other, &queue));
        assert!(push_needed(Some(&last), &config, &["b".to_string()]));
    }

    #[test]
    fn frames_parse_and_bad_ones_skip() {
        let stored = parse_frame(
            "event: sweep\ndata: {\"type\":\"stored\",\"id\":\"lrclib\",\"slots\":[\"synced\"],\"payload\":{\"synced\":[]}}\n\n",
        )
        .unwrap();
        assert_eq!(stored.id(), Some("lrclib"));
        assert!(stored.is_outcome());
        assert!(parse_frame("data: {not json}\n\n").is_none());
        assert!(parse_frame("event: sweep\n\n").is_none());
        let done = parse_frame("data: {\"type\":\"done\",\"hits\":[\"a\"]}\n\n").unwrap();
        assert_eq!(
            done,
            WireEvent::Done {
                hits: vec!["a".to_string()],
                networked: false,
            }
        );
        // Provenance: origin cache marks a cache answer; done carries
        // whether anything actually ran over the network.
        let cached = parse_frame(
            "data: {\"type\":\"stored\",\"id\":\"x\",\"origin\":\"cache\",\"payload\":{}}\n\n",
        )
        .unwrap();
        assert!(
            matches!(cached, WireEvent::Stored { cached: true, .. }),
            "{cached:?}"
        );
        let done = parse_frame(
            "data: {\"type\":\"done\",\"hits\":[],\"network\":[\"x\"],\"reused\":[],\"networked\":true}\n\n",
        )
        .unwrap();
        assert!(
            matches!(
                done,
                WireEvent::Done {
                    networked: true,
                    ..
                }
            ),
            "{done:?}"
        );
        let late =
            parse_frame("data: {\"type\":\"late-stored\",\"id\":\"x\",\"payload\":null}\n\n")
                .unwrap();
        assert_eq!(
            late,
            WireEvent::LateStored {
                id: "x".to_string(),
                slots: vec![],
                payload: None
            }
        );
    }

    /// The Spotify bearer rides in `auth.spotifyToken` when the session
    /// minted one, and the auth object stays empty without one.
    #[test]
    fn sweep_body_carries_the_spotify_token_in_auth_only_when_present() {
        let config = ServerConfig::default();
        let body = SweepBody {
            uri: "spotify:track:x".to_string(),
            info: serde_json::json!({}),
            queue: vec!["spotify".to_string()],
            known: Vec::new(),
            slot: None,
            stop_on_hit: true,
            prefetch: false,
            budget_ms: BUDGET_MS,
            park_ms: PARK_MS,
            sweep_id: "s1".to_string(),
        };
        let with = body.request_json(&config, Some("token-value"));
        assert_eq!(
            with["auth"],
            serde_json::json!({ "spotifyToken": "token-value" })
        );
        assert_eq!(
            body.request_json(&config, None)["auth"],
            serde_json::json!({})
        );
        assert_eq!(
            body.request_json(&config, Some(""))["auth"],
            serde_json::json!({})
        );
        // A stored spotify values token is stripped when the session
        // token rides along (session always wins), kept without one.
        let mut config = ServerConfig::default();
        config
            .values
            .entry("spotify".to_string())
            .or_default()
            .insert("token".to_string(), "stored".to_string());
        let with = body.request_json(&config, Some("session"));
        assert!(
            with["values"]["spotify"].get("token").is_none(),
            "stored token must not ride beside auth: {with}"
        );
        let without = body.request_json(&config, None);
        assert_eq!(without["values"]["spotify"]["token"], "stored");
    }

    #[test]
    fn queue_merges_preference_then_roster_minus_disabled() {
        let roster: Vec<RosterProvider> = ["a", "b", "c"]
            .iter()
            .map(|id| RosterProvider {
                id: id.to_string(),
                ..RosterProvider::default()
            })
            .collect();
        let mut config = ServerConfig::default();
        assert_eq!(config.merged_queue(&roster), ["a", "b", "c"]);
        config.providers = vec!["c".to_string(), "gone".to_string()];
        config.disabled = vec!["b".to_string()];
        assert_eq!(config.merged_queue(&roster), ["c", "a"]);
        config.providers = vec!["b".to_string()];
        assert_eq!(config.merged_queue(&roster), ["a", "c"]);
    }

    /// Roster-declared modes filter the queue per slot (providers without
    /// declared modes keep the old all-slots fallback), and the known list
    /// rides in the sweep body.
    #[test]
    fn roster_modes_filter_the_queue_and_known_rides_in_the_body() {
        use crate::lyrics::LyricsMode;
        let roster = vec![
            RosterProvider {
                id: "karaokeonly".to_string(),
                modes: vec!["karaoke".to_string()],
                ..RosterProvider::default()
            },
            RosterProvider {
                id: "legacy".to_string(),
                ..RosterProvider::default()
            },
            RosterProvider {
                id: "lrclib".to_string(),
                modes: vec!["synced".to_string(), "unsynced".to_string()],
                ..RosterProvider::default()
            },
        ];
        let config = ServerConfig::default();
        assert_eq!(
            config.queue_for_slot(&roster, Some(LyricsMode::Karaoke)),
            ["karaokeonly", "legacy"]
        );
        assert_eq!(
            config.queue_for_slot(&roster, Some(LyricsMode::Synced)),
            ["legacy", "lrclib"]
        );
        assert_eq!(
            config.queue_for_slot(&roster, None),
            ["karaokeonly", "legacy", "lrclib"]
        );
        let body = SweepBody {
            uri: "spotify:track:x".to_string(),
            info: serde_json::json!({}),
            queue: vec!["lrclib".to_string()],
            known: vec!["lrclib".to_string()],
            slot: Some("karaoke".to_string()),
            stop_on_hit: true,
            prefetch: false,
            budget_ms: BUDGET_MS,
            park_ms: PARK_MS,
            sweep_id: "s1".to_string(),
        };
        assert_eq!(
            body.request_json(&config, None)["known"],
            serde_json::json!(["lrclib"])
        );
    }

    #[test]
    fn endpoints_proxy_when_asked() {
        let mut config = ServerConfig {
            url: "http://127.0.0.1:7787/".to_string(),
            ..ServerConfig::default()
        };
        assert_eq!(config.endpoint("/meta"), "http://127.0.0.1:7787/meta");
        config.proxy = true;
        config.proxy_template = "https://proxy.example/{url}".to_string();
        assert_eq!(
            config.endpoint("/meta"),
            "https://proxy.example/http://127.0.0.1:7787/meta"
        );
        config.proxy_template = "https://proxy.example/?u=".to_string();
        assert_eq!(
            config.endpoint("/meta"),
            "https://proxy.example/?u=http://127.0.0.1:7787/meta"
        );
        config.proxy = false;
        assert_eq!(config.endpoint("/meta"), "http://127.0.0.1:7787/meta");
    }

    /// A fake lyric server answering one request with `answers` in turn.
    #[cfg(feature = "full-tests")]
    async fn fake_server(answers: Vec<String>) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut paths = Vec::new();
            for answer in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = [0u8; 8192];
                let len = socket.read(&mut bytes).await.unwrap();
                assert!(len > 0);
                paths.push(
                    String::from_utf8_lossy(&bytes[..len])
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or_default()
                        .to_string(),
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
            paths
        });
        (format!("http://{address}"), server)
    }

    #[cfg(feature = "full-tests")]
    fn json_answer(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn a_sweep_streams_past_a_malformed_frame_and_late_hits() {
        let stream = concat!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            "event: sweep\ndata: {\"type\":\"try\",\"id\":\"lrclib\"}\n\n",
            "event: sweep\ndata: {broken\n\n",
            "event: sweep\ndata: {\"type\":\"stored\",\"id\":\"lrclib\",\"slots\":[\"synced\"],\"payload\":{\"synced\":[{\"startTime\":1000,\"text\":\"hi\"}]}}\n\n",
            "event: sweep\ndata: {\"type\":\"done\",\"hits\":[\"lrclib\"]}\n\n",
            "event: sweep\ndata: {\"type\":\"parked\",\"id\":\"slow\"}\n\n",
            "event: sweep\ndata: {\"type\":\"late-stored\",\"id\":\"slow\",\"slots\":[\"karaoke\"],\"payload\":{\"karaoke\":[{\"startTime\":0,\"text\":[{\"word\":\"la\",\"time\":100}]}]}}\n\n",
        );
        let (base, server) = fake_server(vec![stream.to_string()]).await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let config = ServerConfig {
            enabled: true,
            url: base,
            ..ServerConfig::default()
        };
        let body = SweepBody {
            uri: "spotify:track:x".to_string(),
            info: track_info(
                "spotify:track:x",
                &Query {
                    artist: "A".to_string(),
                    title: "T".to_string(),
                    album: String::new(),
                    duration_ms: 1000,
                },
            ),
            queue: vec!["lrclib".to_string(), "slow".to_string()],
            known: Vec::new(),
            slot: None,
            stop_on_hit: true,
            prefetch: false,
            budget_ms: BUDGET_MS,
            park_ms: PARK_MS,
            sweep_id: "s1".to_string(),
        };
        let mut events = Vec::new();
        let outcome = sweep(
            &http,
            &config,
            &body,
            None,
            Duration::from_secs(5),
            |event| events.push(event),
        )
        .await
        .unwrap();
        assert!(outcome.done_seen);
        assert_eq!(outcome.hits, ["lrclib"]);
        assert_eq!(events.len(), 5);
        assert!(matches!(events[4], WireEvent::LateStored { .. }));
        assert_eq!(server.await.unwrap(), ["/fetch"]);
    }

    #[cfg(feature = "full-tests")]
    #[tokio::test]
    async fn meta_and_roster_read_the_server_surface() {
        let (base, server) = fake_server(vec![
            json_answer(r#"{"serverVersion":"1.0.0","protocolVersion":1,"configHash":"abc"}"#),
            json_answer(
                r#"{"providers":[{"id":"lrclib","displayName":"lrclib","desc":"d","transport":["DIRECT"],"config":[]}],"limits":{"perProvider":3}}"#,
            ),
        ])
        .await;
        let http = crate::http::plain_builder().no_proxy().build().unwrap();
        let config = ServerConfig {
            enabled: true,
            url: base,
            ..ServerConfig::default()
        };
        let meta = fetch_meta(&http, &config).await.unwrap();
        assert_eq!(meta.server_version, "1.0.0");
        let roster = fetch_roster(&http, &config).await.unwrap();
        assert_eq!(roster.len(), 1);
        assert_eq!(roster[0].transport, ["DIRECT"]);
        assert_eq!(server.await.unwrap(), ["/meta", "/providers"]);
    }
}
