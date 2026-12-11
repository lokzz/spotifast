<!-- TAG::AI generated code -->
# Lyrics overhaul — `final_v4` complete replacement plan

Status: **decided, not yet built.** Sequencing: starts after the glyph-fix commit
(`theme.rs` JetBrains cmap patch) lands on `modular`. Base for scoping: `3a228b5`.

This document is the durable plan. The brief carries only a pointer to it.

## 1. What is being built

A **complete replacement** of Spotifast's lyrics view with the design/code at
`C:\Users\user\Downloads\worklyrics\final_v4`, ported to Rust/egui. This is not a
reskin and not a port *of* the old page:

- **0 lines of the old lyrics view are kept.** `src/ui/lyrics.rs` body/rendering,
  its helpers (`above_sung_line`, `room_after_sung_line`, `drawn_from`, …) and the
  Aa behaviour are deleted and replaced, with tests updated per behaviour (never
  deleted merely to pass).
- No care is taken for Spotifast's original UI design in the replacement ("hence
  the fork"). Where the reference and the old page conflict, the reference wins,
  subject to the explicit decisions in §9.
- **No providers are implemented in Spotifast.** Lyric data comes only from the
  reference's `server_v1` (see §3), with a data-only fallback (§3.3).

## 2. Reference inventory (`final_v4`)

A Spicetify custom app ("Lyrics Plus"), vanilla JS + React via `Spicetify.React`,
no build step. Manifest order matters (`normalize.js` → `store.js` → `fetch.js`
→ `index.js`); entry `index.js` renders `LyricsContainer`. `style.css` is the
visual spec (layout tokens below).

Pages (`Pages.js`):

- **`SyncedLyricsPage` ("Compact synced")** — windowed, non-scrolling stack.
  Only `lines-before` (default 0) and `lines-after` (default 2) lines are real
  rows; the rest are invisible padding lines. Rows are positioned by transform
  so the active line is centred (`containerHeight/2 − activeCentre`), with
  `cubic-bezier(0,0,0.58,1)` transitions scaled by a per-track
  `--animation-tempo`. Active line `scale(1.1)`.
- **`SyncedExpandedLyricsPage`** — normal document flow; `scrollIntoView`
  (smooth, centre) when the active line is/comes into view. Past lines keep the
  active colour.
- **`UnsyncedLyricsPage`** — plain flow, hover underline, no seek.
- **`KaraokeLine`** — per-word gradient wipe (`background-clip:text`,
  background-position transition over each word's duration; RTL words reverse).
- **`IdlingIndicator`** — three dots for pauses, activating at progress
  0.05/0.33/0.66. Pause lines are consolidated by `processPauseLines`
  (keep/insert one row only for gaps ≥ 8 s).
- **Next-up cascade** — inside a lead window (default 1 s) the next line takes
  its own colour + `scale(1.05)`; "Next-up scroll" glides the stack 25 % of the
  row gap toward it. **Next-line timer** — one-decimal `ceil` countdown on the
  incoming line, `(2.4s)` pause-lead on the outgoing line, `0.0s` handoff on the
  active line.

Chrome and panels:

- **`TabBar`** (top bar): `karaoke/synced/unsynced` mode tabs filtered to what
  the current result offers; click = explicit mode for this track,
  double/right-click = persisted lock.
- **`ProvidersMenu`**: lists stored results for the track (provider name, K/S/U
  support), marks `(current)`, weaker-slot rows, "Find one more" / "Find all".
  In `final_v4` its purpose is **swapping between all results received from the
  server** — including late-arriving results. This menu is in scope as exactly
  that swapper over server_v1 sweeps (no local providers, no provider-supplied
  config UI beyond the server settings in §4).
- **`TranslationMenu`** ("Conversions"): translation provider/display
  (replace/below), language override, display-mode conversion
  (furigana/romaji/hiragana/katakana/romaja/cn/hk/tw/pinyin), convert toggle.
- **`AdjustmentsMenu`**: font size, track delay, track tempo override, compact
  toggle, show performers (performers display itself is OUT, §8).
- **`OverlayManager`**: fetch-progress blocks driven by sweep events (per-source
  rows tick/cross/pending, reveal animations). In scope, fed by server_v1 SSE
  events (§3.2).
- **`Settings.openConfig()`** modal: Options / Providers / Provider Server /
  Proxy Services / Debug sections. In scope only as decided in §4–§5: the
  reference settings set, the full Provider Server settings, and the
  translation/adjustment surfaces. The bottom-right cluster's **cache and
  load-from-file icons are deleted**; a **config-menu opener takes that spot**.
- **`PlaybarButton.js`** — equivalent behaviour already exists (player-bar mic
  + `L`, second press leaves fullscreen then Back). Keep the app's entry points;
  they open the new page.

Layout tokens: `--lyrics-font-size` default **32** (16–256 step 4, Ctrl+wheel
also adjusts), letter-spacing `-0.04em`, line-height font-size +4 px (compact)
or +12 px (expanded), large side margins, alignment setting
(left/center/right), `user-select:text`.

Full reference setting defaults are parameters of the port, not decoration:
next-up time 1 s (0–10 s, step 0.25), lines-before 0, lines-after 2, fade-blur
(OUT here, §8), pause threshold 8000 ms, global delay range −10000…10000 ms.

## 3. Data: `server_v1` is the only lyric source (plus data fallback)

### 3.1 Load-bearing fact

Spotifast today has **no Lyric Server**. Its chain is local file tags → Spotify
colour-lyrics (`/color-lyrics/v2/track/{id}`) → LRCLIB
(`https://lrclib.net/api`), model `Lyrics{lines: Vec<Line{at_ms, text}>, synced,
instrumental}` — no end times, no words, no performer, no copyright, no source
name, no translations. The reference's provider layer (18 providers locally)
is **not** ported. Instead:

### 3.2 `server_v1` client (the data layer)

Sibling folder `C:\Users\user\Downloads\worklyrics\server_v1\` (`serve.js`,
default `http://127.0.0.1:7787`, protocol in `protocol.js`,
`PROTOCOL_VERSION=1`). The server runs the providers; Spotifast is a client:

- `GET /meta`, `GET /providers` (roster), `POST /config`.
- One SSE `POST /fetch` per sweep streaming coordinator events
  (`try/stage/stored/miss/parked/late-stored/late-dropped/done`) with slot
  payloads. Reference client defaults: `budgetMs: 3000`, `parkMs: 30000`,
  stop-on-hit, prefetch of next queue track with `paint:false`.
- Result shape (`types.js`): `{karaoke: KaraokeLine[]|null, synced: LyricLine[]|null,
  unsynced: LyricLine[]|null, copyright, displayName?, translation?, translationAvailable?}`
  with `KaraokeLine{startTime,endTime?,text:KaraokeWord[],performer?}` and
  `KaraokeWord{word,time}` (duration ms). Normalise like `normalize.js`
  `ensureKaraoke/ensureSynced/ensureUnsynced` (arrays-or-null, invalid lines and
  negative stamps dropped).
- Bad frames are isolated: one malformed SSE frame must never kill ingest
  (`ProviderServer.js` `safeApply` rule).
- **Full server settings** are exposed, mirroring the reference's Provider
  Server section (enabled, URL, proxy toggle/template, roster merge) — not a
  hard-coded localhost.
- Events feed two consumers: the store (results per track, for the Providers
  menu swapper and late results) and the **overlay** (fetch-progress blocks).
- Prefetch: next queue track through the same fetch path with painting off.

Transport plugs into the existing backend contract so `app.rs` state handling
survives: carry the sweep inside `Command::Lyrics`/`Event::Lyrics`
(`src/backend.rs`), keep the stale-URI guard (`lyrics_uri` check). Test SSE
with the fake-`TcpListener` pattern already used in `src/lyrics.rs` tests.

### 3.3 Fallback (data only, never the old page)

If `server_v1` is unreachable/errors, the **data** falls back to today's chain
(local tags → Spotify colour-lyrics → LRCLIB) and is rendered **by the new
page** in whatever slots it can fill (synced/unsynced only; no karaoke,
translations, performers or copyright from this path). The old view is never
shown again. Fallback results are cached like server results but must not be
presented as server results in the Providers menu (no source row, or clearly a
local fallback row — builder's call, keep it honest).

Display derivation: `explicit (tab) > lock > auto (karaoke > synced >
unsynced)`, as in `coordinator.js deriveDisplayed`, but over the single
sweep's slots.

## 4. Model changes (`src/lyrics.rs`)

Extend the model with serde-defaulted fields (old cache files must stay
readable; current cache read already falls back to a miss on error):

- `Line.end_at_ms: Option<u32>`, `Line.performer` — **only if** needed by an
  in-scope feature. Performers display is OUT (§8), so performer may be stored
  but not rendered; karaoke needs word timings:
  `Word{text, duration_ms}` (or equivalent) on karaoke lines.
- Slot structure: one fetched result carries `karaoke/synced/unsynced` slots
  (arrays-or-null) instead of today's single list + `synced` bool. Preserve
  `synced` semantics for existing tests or migrate them deliberately.
- `source_name: Option<String>`, `copyright: Option<String>` — stored (server
  payloads carry them; Providers menu rows use source names). Credit footer
  rendering is OUT (§8).
- Translation lines per slot result (server-supplied), kept separate from the
  convert subsystem (§6), which derives its sub-lines at render time.
- Pause retention: empty/`♪` timed lines must survive `from_spotify` and LRC
  parsing (today `from_spotify` drops them) so pause dots work on the fallback
  path too. Expect cache-format tolerance work here.
- Cache: transparent disk cache as today (LRCLIB/Spotify 30 d, "none" 7 d),
  extended to store server slot payloads keyed the same way. No explicit
  cache button (OUT, §8); the reference's `serverVersion`-guarded cache key
  idea may be adopted for server results.

## 5. Page implementation (`src/ui/lyrics.rs` rewrite)

Delete the old renderer; build the new one keeping only the app-level seams
(`page()`/`fullscreen()` signatures, the `Action` vocabulary in `src/model.rs`:
`Seek`, `FollowLyrics`, `PauseLyricsFollow`, `RetryLyrics`, `LyricsLineShown` —
plus new `SetLyrics*` actions for the reference settings).

Hard egui constraint (issue #954): arbitrary per-frame font sizes blow the
font atlas. Keep the two-size atlas-safe growth trick from the old page
(its *technique*, not its design): active-line growth is drawn from two
pre-scaled galleys. Reference `scale(1.1)` / next-up `scale(1.05)` map onto
that. All transition durations go through `motion::seconds` so reduced-motion
still zeroes them.

Renderers:

- **Compact:** compute the visible window (`window_slice`, pause-aware),
  row rects from the `--offset` maths (active centred + next-up 25 % glide),
  padding rows invisible and non-interactive. Click-seek works on real rows.
  Timer text sits at the row's right margin (page padding may need revisiting
  in `src/ui/mod.rs` for `Page::Lyrics`).
- **Expanded:** document flow adapted from the reference: centre-follow
  (`scrollIntoView` gating ≈ today's `LyricsLineShown` dedupe, but always-
  follow and centred per §9), next-up colour-only, past lines keep active
  colour.
- **Unsynced:** plain flow, hover underline; no seek. (Reference renders every
  line "active"; keep current fraction-follow? — reference behaviour won in
  §9, so follow the reference unless the port proves it fights the layout.)
- **Karaoke:** rendered **only when karaoke mode is selected** (tab/lock/auto
  derivation picks the karaoke slot). Word wipe approximated with per-word
  colour/blend by word progress (egui has no `background-clip:text`); word
  active when `position >= accumulatedStart`; finished-but-focused lines stay
  lit, truly past lines go quiet. RTL words reverse direction via
  `crate::bidi` care (bidi runs are whole-line today).
- **Cadence:** next-up cascade + glide, next-line timer + `(pause)` lead +
  `0.0s` handoff, pause dots (`IdlingIndicator`, ≥8 s). Needs ~50–100 ms
  repaint while the page is open and playing synced (today: repaint only at
  the next line boundary). Watch battery/perf; reduced-motion covers fades.
- **Tabs + lock:** karaoke/synced/unsynced tabs filtered to offered slots;
  click = explicit for this track, double/right-click = persisted lock.
- **Translation + sub-lines:** whole reference system stays — converted/
  translated text as a smaller stacked row (`0.75em`, opacity 0.85) under the
  original and/or a below-row, per Translation Display (replace/below), plus
  `stackedConvertOf` composition. Convert toggle and language override and
  display-mode (furigana/romaji/hiragana/katakana/romaja/cn/hk/tw/pinyin)
  included (§6).
- **Overlay:** fetch-progress blocks from sweep events (in scope, §9). Cached
  results reveal with the reference's staggered row spawn; live sweeps tick
  per source. This replaces the old plain loading row when a sweep is running.
- **Providers menu:** swapper over stored results for the track (from §3.2
  store), `(current)` marker, K/S/U grid, "Find one more" / "Find all"
  (new sweeps, incl. late results arriving into the store while the page is
  open — the menu and page must reflect a late result without a refetch).
- **Config opener:** bottom-right cluster keeps [≡]/gear-style config access
  (translation ⇄, adjustments sliders, debug bug *only if* its setting is on,
  tempo controls) but **cache/load icons are deleted** and the config opener
  sits in their spot. Settings modal follows §7.
- **Entry points:** `L` and the player-bar mic keep `ToggleLyrics` semantics
  (open; second press leaves fullscreen first, then Back/Home). Click line →
  `Seek(startTime)` + follow. Right-click copy-LRC is OUT (§8).

Pure helpers to port as testable Rust (in `src/lyrics.rs` or a new
`src/lyrics_view.rs` beside it): `active_line_index` with pause-preference,
`process_pause_lines` (≥8 s consolidation + gap insertion from end times),
`next_up_armed`, `timer_text` (ceil to 0.1 s, clamp, `(pause)` formatting),
`window_slice`, `compact_offset` (centre + 25 % glide arithmetic). Mirror the
reference's `test/pages-nextup.test.js` cases.

Fullscreen (decided grey zone, §9): **keep the current fullscreen shell**
(cover-beside ≥900 px, centred-cover states, optional queue column, MilkDrop
backdrop, `F`/`Esc`/header icon) and **feed it the new page's state and cache**
only. Do not port the reference F12 edge-to-edge fullscreen; do not cross-wire
deeply. The fullscreen body renders the new model (slots/words as available);
instrumental/error-under-cover states stay.

## 6. Convert subsystem (native Rust only)

Port the `Translator` convert set — furigana/romaji/hiragana/katakana/romaja/
cn/hk/tw/pinyin display modes, language override, Japanese/Hans detection
thresholds — **in native Rust using existing libraries** (search crates.io /
vendored data first; do not hand-roll kuromoji/OpenCC/pinyin tables).
**Never fall back to JS.** If some piece has no viable native route, stop and
ask the user before substituting anything. New dependencies need the reason
stated in `Cargo.toml` (AGENTS.md). Convert derives sub-lines at render time;
it is never stored as lyric text. Server-supplied translations (§5) display
through the same sub-line machinery without conversion.

## 7. Settings (`src/settings.rs`, `src/model.rs`, `src/app.rs`)

Reference set, as reference (decision §9). Old Aa controls
(`lyrics_text_scale`, `lyrics_line_spacing`, `lyrics_anchor`) are **deleted
with the old view** (fields kept serde-default/deprecated only so old settings
files stay readable, per the `lyrics_width` precedent).

New/adopted persisted settings, following the existing clamp style
(`#[serde(default)]`, total clamps incl. NaN→default, `settings_dirty`):
font size (default 32, 16–256 step 4, Ctrl+wheel writes it), lines-before 0 /
lines-after 2 (0–4), alignment, next-up time 1.0 s (0–10 step 0.25) + next-up
colour behaviour, next-line timer on, global delay (−10000…10000 step 250),
per-track delay (storage: dedicated map/file, not `Settings` — unbounded
growth), track tempo override (pinnable, §8/BPM), compact toggle,
mode lock (`lock-mode` analogue), and the **full Provider Server settings**
(enabled, URL, proxy on/off + template, roster merge). Colour settings from
the reference are OUT (§8) — colours map to Spotifast `Palette`
(active → accent, inactive → quiet, next-up → its own palette-derived tone);
backgrounds stay the app's themes + blurred-cover backdrop. Unused reference
settings (proxy services beyond the server proxy toggle, debug verbosity)
only if the corresponding surface is ported.

Strings go through `gettext` like the rest of the app (reference strings are
hard-coded English; do not copy that).

## 8. Explicitly OUT

- Implementing any provider in Spotifast (they run in `server_v1`).
- Credit footer, performer display, SearchBar, right-click copy-LRC,
  load-lyrics-from-file, explicit cache button/icons, fade-out blur
  (unticked extras), FAD mode, reference F12 fullscreen.
- Colourful-background extraction, custom colour settings, noise overlay
  (not selected; themes + blurred cover remain).
- JS anything for convert (see §6 stop-and-ask rule).
- The old view in any form, including as a fallback UI.

## 9. Decision log (user, two question rounds)

1. Data: `server_v1` + fallback — clarified: fallback is **data-only**, never
   the old page.
2. Layouts: both compact + expanded with toggle.
3. Anchor/scroll: **reference behaviour** (centred, always-follow; old anchor
   setting and manual-pause-follow deleted with the old view).
4. Settings: **reference set, as reference** (old Aa deleted).
5. Fullscreen: grey zone resolved — keep current fullscreen shell, steal new
   state + cache; no F12 port; minimal cross-wiring.
6. Cadence: pause dots, next-up cascade, next-line timer, karaoke wipe —
   karaoke rendered only when karaoke mode is selected (mode tabs).
7. Extras: mode tabs + lock, translation display, convert subsystem, whole
   sub-line system, overlay system, Providers menu (swap stored server
   results / search-more / late results). Delete cache/load icons; config
   opener in their spot. Only ticked extras otherwise — unticked stay out (§8).
8. Subsystems: BPM tempo **with override button** kept. (Convert is in per
   item 7; colourful background not selected.)
9. Completeness: only ticked (+ overlay, convert, Providers menu per above).
10. Server config: **full server settings**.
11. Convert route: **native Rust libraries**, search for libraries rather
    than custom-making; **never JS — if needed, wait for the user's decision**.
12. Fullscreen confirmed: steal state + cache.

## 10. Phased plan (file level)

0. **Glyph commit lands first** (theme.rs). Lyrics work must not touch theme
   files before that commit exists.
1. **Model + pure maths** (no UI change): slot model, words, pause retention,
   cache tolerance, `lyrics_view` helpers (§5) with unit tests ported from the
   reference's node tests (`pages-nextup`, `normalize`, pause/timer cases).
2. **Backend:** `server_v1` SSE client inside `Command::Lyrics`/`Event::Lyrics`
   (`src/backend.rs`), roster/meta/config calls, event translation to store +
   overlay feeds, fallback chain (§3.3), fake-server SSE tests incl. one
   malformed frame and stale-URI rejection.
3. **Renderer:** rewrite `src/ui/lyrics.rs` (§5): compact + expanded +
   unsynced + karaoke-in-mode, cadence features, tabs/lock, translation/
   sub-lines, overlay, Providers menu, config cluster without cache/load
   icons. Keep `motion::seconds` gating and the atlas-safe growth technique.
   `src/ui/mod.rs` only if compact needs edge-to-edge width.
4. **Settings/actions/keys:** §7 fields + clamps + `SetLyrics*` actions in
   `src/model.rs`/`src/app.rs`; Ctrl+wheel font size on the page; keep
   `L`/`F`/`Esc`. Fullscreen body fed from new state/cache (§5).
5. **Deletions & docs:** delete superseded old-view code and its tests
   (replace with new behaviour tests), update `README`/docs if
   behaviour/network changed, `FORK.md` entry. `src/ui/player_bar.rs`
   unchanged (mic already correct).

## 11. Verification (no screenshots)

The user bans visual demo tests / `--demo-shot` captures until further
notice. Verify with: pure-math unit tests (§5 helpers); `src/lyrics.rs` tests
(pause retention, payload validators dropping bad stamps/empty slots, cache
round-trip incl. an old-format fixture); settings clamp/default/NaN/serde
tests; egui `run_ui`-style tests (click-seek cursor gating, karaoke word
colouring by progress, compact row rects non-overlapping, timer/tab presence
by mode); fake-SSE backend tests (§10 phase 2); `app.rs` action-level tests
(ToggleLyrics/Follow/Seek/Lock). Targeted module tests + `pet.ps1 test` per
batch; one commit per item, each ending in a compiling build.

## 12. Risks / hard constraints

- Atlas growth (issue #954): per-frame arbitrary sizes are forbidden; karaoke
  word colouring must use a bounded set of pre-rendered sizes.
- ~50–100 ms repaint cadence while lyrics are open: keep the loop cheap
  (no per-frame allocations of line lists; precompute view slices).
- Bidi + karaoke words: whole-line bidi today; per-word progress must not
  scramble RTL run order.
- Cache migration: pause-line retention changes parsed output for the same
  source payloads; old disk caches may already lack those lines (acceptable:
  they re-fetch or fall back).
- `server_v1` availability: localhost server is the user's own component;
  the app must degrade to the data fallback (§3.3), never to blank/error-only.
- AGENTS.md: settings need maintainer-style justification (this is a personal
  fork — §9 is that justification, recorded here); no new crates without a
  reason in `Cargo.toml` (convert libraries, §6, especially).
