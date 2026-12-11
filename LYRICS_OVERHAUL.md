<!-- TAG::AI generated code -->
# Lyrics overhaul — `final_v4` complete replacement plan

Status: **built** (phases 1–4 landed on `modular` after the glyph-fix commit
`5c05023`: model and pure maths, the `server_v1` SSE backend, the view and
native convert subsystem, tempo and persisted per-track delays; docs updated
with them). Base for scoping was `3a228b5`. The §9 decision log carries the
lead amendments made during the build (items 13–19).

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
  they open the new view.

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
view** in whatever slots it can fill (synced/unsynced only; no karaoke,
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

Delete the old rendering; build the new view (the one `Page::Lyrics` view)
keeping only the app-level seams
(`page()`/`fullscreen()` signatures, the `Action` vocabulary in `src/model.rs`:
`Seek`, `FollowLyrics`, `PauseLyricsFollow`, `RetryLyrics`, `LyricsLineShown` —
plus new `SetLyrics*` actions for the reference settings).

Hard egui constraint (issue #954): arbitrary per-frame font sizes blow the
font atlas. Keep the two-size atlas-safe growth trick from the old page
(its *technique*, not its design): active-line growth is drawn from two
pre-scaled galleys. Reference `scale(1.1)` / next-up `scale(1.05)` map onto
that. All transition durations go through `motion::seconds` so reduced-motion
still zeroes them.

View structure — **one view; the Karaoke/Synced/Unsynced tabs are the
primary selection (which data is shown); the timed tabs' rendering has
two behaviours switched by one setting** (§13A). Our plain names for the
two behaviours, by what they do: **Centred stack** (v4's
`synced-compact` on — windowed, active centred, no scrolling) and
**Scrolling list** (setting off — document flow, centred follow). The
v4 label "Compact" is a misnomer (confirm/deny in §13A) and is not
inherited.

- **Synced behaviour — Centred stack (timed tabs: Karaoke, Synced):** compute the visible window (`window_slice`, pause-aware),
  row rects from the `--offset` maths (active centred + next-up 25 % glide),
  padding rows invisible and non-interactive. Click-seek works on real rows.
  Timer text sits at the row's right margin (view padding may need revisiting
  in `src/ui/mod.rs` for `Page::Lyrics`).
- **Synced behaviour — Scrolling list (timed tabs, setting off; also the
  untimed tab's only rendering):** document flow adapted from the reference: centre-follow
  (`scrollIntoView` gating ≈ today's `LyricsLineShown` dedupe, but always-
  follow and centred per §9), next-up colour-only, past lines keep active
  colour.
- **Unsynced tab (untimed data):** Scrolling-list flow, hover underline; no seek. (Reference renders every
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
  repaint while the view is open and playing synced (today: repaint only at
  the next line boundary). Watch battery/perf; reduced-motion covers fades.
- **Tabs + lock (the primary mode selection):** Karaoke/Synced/Unsynced
  tabs filtered to offered data; the Unsynced tab's rendering is always
  Scrolling list and is untouched by the Centred-stack setting; click =
  explicit for this track, double/right-click = persisted lock (global,
  §13A).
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
  (new sweeps, incl. late results arriving into the store while the view is
  open — the menu and view must reflect a late result without a refetch).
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
`window_slice`, `centred_stack_offset` (centre + 25 % glide arithmetic). Mirror the
reference's `test/pages-nextup.test.js` cases.

Fullscreen (decided grey zone, §9): **keep the current fullscreen shell**
(cover-beside ≥900 px, centred-cover states, optional queue column, MilkDrop
backdrop, `F`/`Esc`/header icon) and **feed it the new view's state and cache**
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
growth), track tempo override (pinnable, §8/BPM), Centred-stack/Scrolling-list toggle (v4 `synced-compact` analogue, §13A),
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
2. Layouts: both timed behaviours with toggle (corrected naming §13A:
   Centred stack / Scrolling list; v4's "Compact" not inherited).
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
13. (Lead amendment, build phase) Offered tabs: **always all three**
    (Karaoke/Synced/Unsynced), even with no data; a missing slot shows the
    reference's unavailable face. This supersedes §13A's DECISION note.
14. (Lead amendment) Karaoke sub-rows: a below-row **is allowed** on karaoke
    lines, its material taken from the synced slot's converted text
    (converted locally), never brightness-animated. This supersedes the
    §13B DECISION note's no-sub-rows suggestion.
15. (Lead amendment, user mockup answer **B**) Centred-stack sub-row
    heights: **accounted spacing** — rows grow with their sub-lines, no
    overlap with neighbours. This settles §13B's DECISION note; the
    reference's fixed-spacing overlap is not ported.
16. (Lead amendment) Server translations: embedded translations in replies
    (the NetEase shape) display; advertised-but-not-embedded languages
    (Musixmatch) leave that codepath blank until `server_v1` gains a route.
    Nothing under `server_v1` is modified by this work.
17. (Lead amendment) Fallback overlay: a fallback fetch synthesises a
    one-source overlay session through the overlay manager. This settles
    §13D's DECISION note.
18. (Lead amendment) The fallback's Providers-menu row reads
    `Fallback (<Source>)` with the real leg's source (e.g. LRCLIB).
19. (Lead amendment) Instrumental: the result-level flag is preserved
    (fallback legs set it; server results leave it unset, so an all-empty
    server payload reads "No lyrics"). An all-empty server payload is a
    miss, never a stored success. This settles §13G's DECISION note.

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
3. **View:** rewrite `src/ui/lyrics.rs` (§5): tab renderings (Centred stack / Scrolling list for timed tabs) +
   unsynced + karaoke-in-mode, cadence features, tabs/lock, translation/
   sub-lines, overlay, Providers menu, config cluster without cache/load
   icons. Keep `motion::seconds` gating and the atlas-safe growth technique.
   `src/ui/mod.rs` only if Centred stack needs edge-to-edge width.
4. **Settings/actions/keys:** §7 fields + clamps + `SetLyrics*` actions in
   `src/model.rs`/`src/app.rs`; Ctrl+wheel font size in the view; keep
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
colouring by progress, Centred-stack row rects non-overlapping, timer/tab presence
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

## 13. Deep-dive addendum

Implementable rules extracted from the reference code. Paths: `REF =
C:\Users\user\Downloads\worklyrics\final_v4`, `SERVER =
C:\Users\user\Downloads\worklyrics\server_v1`, repo = this tree. Reference
component names (`SyncedLyricsPage` etc.) appear only as citations. Our
model throughout: **one view** (`Page::Lyrics`); the **Karaoke / Synced /
Unsynced tabs are the primary mode selection** (which data is shown);
the timed tabs (Karaoke, Synced) render in one of two behaviours switched
by a single setting — our plain names are **Centred stack** (v4
`synced-compact` on) and **Scrolling list** (setting off), (§13A). Rules
marked **DECISION** are not settled by the reference code and must not
be guessed by the builder.

### 13A. Mode tabs & karaoke selection

Exact tab → renderer mapping in the reference (tabs are the primary
selection; slot constants `KARAOKE=0, SYNCED=1, UNSYNCED=2`,
`REF/index.js:148-150`; `CONFIG.modes = ["karaoke","synced","unsynced"]`,
`:344`; renderer choice is one conditional per timed tab,
`:2057-2085`):

| Tab (data) | `synced-compact` ON (our name: **Centred stack**) | `synced-compact` OFF (our name: **Scrolling list**) |
|---|---|---|
| Karaoke | `SyncedLyricsPage isKara=true` (`REF/index.js:2057-2066`) | `SyncedExpandedLyricsPage isKara=true` (same lines) |
| Synced | `SyncedLyricsPage` (`REF/index.js:2067-2075`) | `SyncedExpandedLyricsPage` (same lines) |
| Unsynced | `UnsyncedLyricsPage` — setting never consulted (`REF/index.js:2076-2084`) | `UnsyncedLyricsPage` (identical) |

Does the setting affect the Karaoke tab? **Yes — in effect, though it
belongs to Synced by name.** The Karaoke branch tests the same
`CONFIG.visual["synced-compact"]` conditional as the Synced branch
(`REF/index.js:2058` vs `:2068`), and both timed renderers host
`KaraokeLine` (`REF/Pages.js:582` Centred stack, `:986` Scrolling list),
so the Karaoke tab gets word wipe in **both** behaviours — windowed
centred stack with words, or scrolling list with words. Secondary
effects ride along: next-up glide and next-line timer exist only in
Centred stack (Scrolling list is colour-only next-up), and the
performer-dedupe flag is the setting itself in both timed renderers
(`renderPerformer(.., CONFIG.visual["synced-compact"])`,
`REF/Pages.js:581,985` with the dedupe rule at `:170-173`; the Unsynced
renderer hardcodes `false`, `:1072`). The setting's only reads in the
whole reference are its definition (`REF/index.js:212`), the two
renderer conditionals (`:2058,2068`), that performer argument, and its
Adjustments toggle — shown only for `SYNCED || KARAOKE`
(`REF/OptionsMenu.js:605-610`, label "Compact"). It has **no effect
whatsoever on the Unsynced tab**: no conditional, no gated feature.

What the setting actually does (verified behaviourally), and the
misnomer: ON (**Centred stack**) renders only a window of lines —
`lines-before` (default 0) real rows before and `lines-after` (default
2) after the active line, pause rows not counted (`REF/Pages.js:331-356`);
rows outside are `paddingLine`s at `opacity:0; pointer-events:none`
(`:526-530`, `REF/style.css:260-263`); rows are placed purely by
transform `translateY(position-index × line-height + offset) scale(…)`
with the active centred (`REF/Pages.js:411-455`,
`REF/style.css:130-143`), inside an `overflow:hidden; height:0`
container — there is **no scrolling at all**. OFF (**Scrolling list**)
renders every line in document flow and `scrollIntoView`s the active
line to centre when it is in view (`REF/Pages.js:875-894`). Density is
*not* what changes: font-size is the same CSS variable in both
(`REF/style.css:294-306` — only line-height differs, `+4px` stack vs
`+12px` flow leading), side margins are identical (`:272-292`), and no
rule shrinks text. "Compact" therefore does **not** mean denser text in
the code: it means fewer rows on screen and no scroll. The misnomer is
confirmed from code, not vibes. (Default is ON: `getConfig` defaults
true, `REF/index.js:121-124,212`, persisted at
`lyrics-plus:visual:synced-compact`.)

**Simplified mapping the builder implements (corrected model):** one
view (`Page::Lyrics`); tabs select Karaoke / Synced / Unsynced data —
that selection is primary. Synced-tab and Karaoke-tab rendering each
have two behaviours switched by the one setting (our names: **Centred
stack** when on, **Scrolling list** when off; suggested setting name
`synced_centred_stack: bool`, default `true` to match the reference
default). Karaoke word wipe renders inside either behaviour, only on
the Karaoke tab (user rule). The Unsynced tab always renders as a
scrolling list of untimed lines, whatever the setting. The setting
never changes which data a tab shows; the tabs never change the
setting.

Tab availability in the reference is **capability-based, not
result-based**: `availableModes = CONFIG.modes.filter((_,id) =>
Object.values(CONFIG.providers).some(p => p.on && p.modes.includes(id)))`
(`REF/index.js:1967-1970`, recomputed in `updateVisualOnConfigChange`,
called on mount/config change, e.g. `REF/index.js:1823,1828`). Provider
capability table is `CONFIG.providers[id].modes` (e.g. lrclib
`[SYNCED, UNSYNCED]` `REF/index.js:234`; spotify default-off
`[SYNCED, UNSYNCED]` `:253`; musixmatch `[KARAOKE, SYNCED, UNSYNCED]`
`:247`). Tabs render from `links: this.availableModes`,
`activeLink: CONFIG.modes[mode]`, `lockLink: CONFIG.modes[this.state.lockMode]`
(`REF/index.js:2317-2320`). **DECISION:** `server_v1`'s roster declares no
per-provider slots (`SERVER/roster.js` `PROVIDER(id, displayName, desc,
transport, config)` surface has no modes field), so pre-sweep capability
tabs cannot be derived from the roster. Builder rule until decided: a
data-slot tab is shown iff some stored result for the current uri (or the
fallback result) fills that slot; a lock pointing at an unfilled slot
still applies (fetch targets it, view shows unavailable — below).

Precedence, exactly as implemented (three independent implementations
that must agree):

1. Container: `currentDisplayMode()` = `explicitMode != -1 ? explicit :
   lockMode != -1 ? lock : state.karaoke ? KARAOKE : state.synced ?
   SYNCED : state.unsynced ? UNSYNCED : -1` (`REF/index.js:796-803`);
   `render()` repeats it (`:2019-2032`).
2. Sweep tail: request `mode` argument wins if `!= -1`, else
   explicit > lock > auto over the *fresh* result's slots
   (`REF/index.js:1253-1269`).
3. Derivation: `deriveDisplayed`: `want = explicit ?? lock`; slots tried
   are `[want]` or `[karaoke, synced, unsynced]` in that order; best
   provider per slot by configured order rank (`REF/coordinator.js:27-42`);
   live equivalent `_pick` is slot-aware about the currently displayed
   provider (`REF/fetch.js:867-898`, esp. `:877-887`).

Scope/lifetime of the three inputs:

- **Lock is global and persisted**: key `"lyrics-plus:lock-mode"`, default
  `"-1"` (`REF/index.js:345`); startup clamp: anything that is not `-1`
  or a valid `CONFIG.modes` index resets to `-1` and rewrites the key
  (`:393-399`); initial `lockMode: CONFIG.locked` (`:535`). It survives
  track changes and restarts. Locked tab shows a `• ` prefix
  (`REF/TabBar.js:121-124`).
- **Explicit is per-track-episode**: `explicitMode` starts `-1`
  (`REF/index.js:534`) and is reset to `lockMode` on every track change
  (`:1772`) and on mount (`:1816`) — an explicit tab choice does **not**
  survive a track change by itself.
- **Remembered tab per track** is a separate, in-memory-only mechanism:
  clicking a tab writes `rec.ui.mode = mode` (`REF/index.js:2328-2329`,
  `ui` namespace `REF/store.js:60`); it is restored only on a *cached*
  revisit (`if (cached && rec?.ui?.mode != null) explicitMode =
  rec.ui.mode`, `REF/index.js:1214-1216`). It dies with store eviction.
- **Auto** has no persistence at all: it is re-derived from whatever
  slots the displayed result fills (karaoke first).

Clicks (`REF/TabBar.js:2-36`): click = `switchTo(key)`; double-click and
right-click = `lockIn(key)` (`onDoubleClick`/`onContextMenu →
this.onLock`). Overflow "More" item: double/right-click locks the
*active* item (`REF/TabBar.js:39-63`). Switch callback
(`REF/index.js:2321-2337`): no-op if `mode === currentDisplayMode()`;
otherwise writes `rec.ui.mode`, sets `explicitMode`, and fetches with
`reason:"modeSwitch"` — **unless** the displayed provider is `"local"`
(slot already stored, display-only). Lock callback (`:2339-2357`):
locking the already-locked mode unlocks (`mode = -1`); sets
`explicitMode = lockMode = mode`; persists
`localStorage.setItem("lyrics-plus:lock-mode", mode)`; fetches only if
the shown mode actually changes (`alreadyShown` guard, `:2348-2354`).

Fetch/render effects of switching: fetch slot = `SLOTS[mode]` or null for
auto (`REF/fetch.js:577`); the sweep queue is filtered to providers
capable of that slot (`enabledOrderForMode`, `REF/registry.js:108-111`);
stop-on-hit tests the wanted slot only (`REF/coordinator.js:322-325`,
`SERVER/protocol.js stopsSweep`). Joining a live session with a new
explicit slot is authoritative: while fetching it becomes `_pendingSlot`
and runs `more({slot, reason:"mode"})` after the sweep; if a stored
result already fills it, display switches immediately
(`REF/fetch.js:124-136,232-236`). Prefetch always uses `explicitMode`
only (`REF/index.js:1798-1805`), never the auto-derived mode.

What "karaoke selected" means, precisely:

- Word wipe renders **iff** resolved mode is `KARAOKE` **and** the
  karaoke slot is non-null: `mode === KARAOKE && this.state.karaoke`
  (`REF/index.js:2057-2058`), passed as `isKara:true` to both timed
  layouts, where `KaraokeLine` replaces plain text (`REF/Pages.js:582`,
  `:986`). Word timing: accumulate `startTime + Σ word.time` (durations,
  not offsets); word active at `position >= accumulated`
  (`REF/Pages.js:230-249`).
- Karaoke slot null/missing while karaoke is explicit/locked: **no
  fallback to synced in the renderer** — `activeItem` stays undefined
  and the unavailable face renders (`REF/index.js:2088-2102`). The fetch
  layer treats "stored record, queue drained, wanted slot unfilled" as a
  cache hit with no display (`REF/fetch.js:589-603` — its comment names
  exactly this karaoke-on-synced-only case). Auto never selects karaoke
  unless the slot is truthy (`REF/index.js:1261-1262`), and ingest
  nulls empty slots, so empty-array ≠ selected (`REF/store.js:179-181`,
  `REF/normalize.js:249-282,283-304`).
- Karaoke mode also hides the translation button (only SYNCED/UNSYNCED
  show it, `REF/index.js:2055`) and conversion never runs on karaoke
  lines (§13B).

Overflow: `TabBar` measures child widths against the Spotify top-bar
resize host (`REF/TabBar.js:65-98` ResizeObserver); children are measured
after skipping the empty first `<li>` (`:136-144`); items that exceed
`availableSpace − (largest child width, reserved for "More")` are hidden
in order (`:162-176`) and reappear in the `TabBarMore` dropdown
(`:203-209`). Builder rule: same measure-and-collapse behaviour in the
view header; with three short labels it triggers only in narrow widths.

### 13B. Sub-line system

Composition happens in `lyricsSource(state, mode)` before any renderer
(`REF/index.js:1351-1447`). Inputs per line: original slot line
(`lyricsState[CONFIG.modes[mode]]`, `:1355`); ALT provider-translation
lines from the controller cache (`fetch.translationLines(uri, sourceKey,
language) ?? lyricsState[sourceKey]`, `:1381-1384`, non-empty check
`:1385`); converted lines `lyricsState[targetConvert]` only when the
Convert toggle is on (`:1386-1388`). Exact branch order (`:1393-1414`):

1. Convert on + hasConvert + target is `pinyin` + **no** ALT: original
   lines kept as-is, each gains `convertedText = converted[i].text`
   (string-coerced, null-guarded) — pinyin is an attachment, never a
   replacement (`:1394-1399`).
2. Convert on + ALT + hasConvert (**stacked**): base lines are the ALT
   lines; `convertedText` attached by index unless null or trim-equal
   to the ALT line's main text (`line.originalText ?? line.text`,
   `:1400-1409`).
3. Convert on (otherwise): `currentLyrics = hasConvert ? converted :
   (translated ?? lyrics)` (`:1410-1411`) — conversion **replaces** the
   main text; its lines carry `originalText` (see below).
4. Convert off: `currentLyrics = translated ?? lyrics` (`:1412-1413`) —
   ALT **replaces** main text when a translation source is selected and
   cached.

Renderer row construction (identical logic in all three reference
renderers; Centred stack = v4 `SyncedLyricsPage`
`REF/Pages.js:531-548,619-645`, Scrolling list = v4
`SyncedExpandedLyricsPage` `:938-955,988-1012`, untimed
`:1036-1060,1086-1099`):

- `stackedText = stackedConvertOf(convertedText, isKara)` =
  `convertedText` iff not karaoke, else null (`REF/Pages.js:179-180`).
- Main text: `stackedText != null ? (originalText ?? text) :
  (originalText && showTranslatedBelow ? originalText : text)` (`:537`).
- Below-row predicate: `belowMode = displayMode==="below" &&
  originalText && stripWhitespace(originalText) !==
  stripWhitespace(text)` (`:540-548`; non-string text compares as `""`).
- Rows in order inside the line's row element: (performer span, main
  `<p>`), stacked `<p>` with `fontSize:"0.75em", opacity:0.85` (`:619-629`),
  below `<p>` with `opacity:0.5` rendering `text`, shown iff
  `(belowMode || stackedText != null)` (`:630-645`). So the full
  original+converted+ALT case is **3 text rows**: original (main),
  converted (0.75 em / 0.85), ALT-translation (1 em / 0.5). Replace mode
  with conversion: 1 row (converted). Below mode with conversion: 2 rows
  (original main, converted at 0.5). ALT only + below: 2 rows (original,
  ALT at 0.5). ALT only + replace: 1 row (ALT).

Karaoke lines: converted sub-rows **never** render
(`stackedConvertOf` nulls them for `isKara`). The ALT below-row predicate
is not gated on `isKara` in the reference code (`:548,630` run for karaoke
too, with `text` being the word array) — **DECISION:** builder implements
no sub-rows at all on karaoke lines (word wipe only), which deviates from
that corner of the reference; confirm before deviating.

Row-height accounting: **the reference does not account for sub-rows in
Centred stack.** Its row spacing is a fixed transform:
`--lyrics-line-height: calc(4px + var(--lyrics-font-size))`
(`REF/style.css:131`), `translateY(position-index *
--lyrics-line-height + --offset)` (`:138`), container `height:0`
(`:130-135`); sub-rows only grow the row div's own height (the single
exception is the active-centre offset, measured from the live row:
`REF/Pages.js:419-423`). Taller rows therefore overlap neighbours in
Centred stack. Scrolling-list / untimed flow naturally pushes lines down
(`line-height: calc(12px + var(--lyrics-font-size))`,
`REF/style.css:298`; row `margin-bottom: calc(-0.7em +
var(--lyrics-font-size))`, `:156`). **DECISION:** port the overlap
verbatim, or account sub-row heights in the Centred-stack window maths
(recommended for egui, where rows are laid out, not transformed) — this
is a visual-behaviour choice only the user can waive.

Click behaviour: the whole row div (main + sub-rows, DOM bubbling, no
`stopPropagation` on sub-rows) carries `onClick → seek(startTime)` when
`startTime` is truthy (Centred stack `REF/Pages.js:563-567`, Scrolling
list `:967-971`). Padding rows are `pointer-events:none`
(`REF/style.css:260-263`). The untimed renderer has no click handler at
all (`REF/Pages.js:1026-1061`). Builder rule: in the new view, a timed
row's full rect (including sub-rows) seeks; untimed rows never seek.

What feeds conversion: **original slot lines only** — never ALT lines,
never karaoke. `ensureConversion` picks lines via
`_conversionLines = slot ?? synced ?? unsynced ?? karaoke` (non-empty
only, `REF/index.js:880-883`), refuses unless every line's `text` is a
string (`:910` — karaoke word-arrays bail), and runs the translator over
`line.text` (`:1486,1490,1495,1513,1531`). Output lines are rebuilt by
`Utils.processTranslatedLyrics`: `{...line, startTime: lyric.startTime
|| 0, text: rubyTextToReact(converted[i]), originalText: lyric.text}`
(`REF/Utils.js:194-201`). Note `text` for furigana is a React ruby tree,
not a string (`REF/Utils.js:206-220`) — the Rust model needs segmented
rich text for converted lines, and `belowTxt` comparison already
special-cases object text (`REF/Pages.js:541-546`). Conversion results
cache per `` `${displayedId}:${slot}:${target}` `` key in
`rec.ui.conversions`, single-flight per key, failures (`undefined`)
never cached (`REF/index.js:870-875,889-936`). Re-established on every
paint/switch/pick, not only on fetch (`:999,1314,1346,1444`); turning
Convert off clears all cached conversions for the uri (`:1434-1437`).

### 13C. Translation menu & convert triggers

All translation settings are **global**, stored in localStorage under
`lyrics-plus:visual:*` (defaults in `CONFIG`, `REF/index.js:199-208`;
booleans via `getConfig(key, default)` storing `"true"`/`"false"`,
`:121-124`; thresholds `parseInt`'d at load, `:403-404`):

| Setting (config key) | localStorage key | Default |
|---|---|---|
| `translate:translated-lyrics-source` | `lyrics-plus:visual:translate:translated-lyrics-source` | `"none"` |
| `translate:display-mode` | `…:visual:translate:display-mode` | `"replace"` (options `replace`/`below`) |
| `translate:detect-language-override` | `…:visual:translate:detect-language-override` | `"off"` (options `off`, `zh-hans`, `zh-hant`, `ja`, `ko`) |
| `translation-mode:japanese` | `…:visual:translation-mode:japanese` | `"furigana"` |
| `translation-mode:korean` | `…:visual:translation-mode:korean` | `"romaja"` |
| `translation-mode:chinese` | `…:visual:translation-mode:chinese` | `"cn"` |
| `translate` (Convert toggle) | `lyrics-plus:visual:translate` | `false` |
| `ja-detect-threshold` | `…:visual:ja-detect-threshold` | `"40"` (0–100 step 5) |
| `hans-detect-threshold` | `…:visual:hans-detect-threshold` | `"40"` (0–100 step 5) |
| `musixmatch-translation-language` | `…:visual:musixmatch-translation-language` | `"none"` |

(`REF/index.js:199-208,466`; ranges `REF/Settings.js:1219-1232` via
`thresholdSizeLimit {min:0,max:100,step:5}` `REF/index.js:466`.) Every
menu change persists immediately: `CONFIG.visual[name] = value;
localStorage.setItem("lyrics-plus:visual:"+name, value);
lyricContainerUpdate()` (`REF/OptionsMenu.js:511-531`), with an extra
mirror of the musixmatch language into its own key (`:516-525`).

Menu construction (`REF/OptionsMenu.js:327-467`): the button only
appears when `showTranslationButton` — `(friendlyLanguage ||
hasTranslation.musixmatch || hasTranslation.netease) && (mode ===
SYNCED || mode === UNSYNCED)` (`REF/index.js:2054-2055`); karaoke mode
never shows it. "Translation Provider" options: `none` always; one per
advertised musixmatch language, key
`` `musixmatchTranslation:${lang}` `` (prefix const
`MUSIXMATCH_TRANSLATION_PREFIX_DEFAULT = "musixmatchTranslation:"`,
`REF/index.js:134-146`), label `"<Language> (Musixmatch)"`, synthetic
`"en?"` labelled `"Eng (fetch) (Musixmatch)"`; plus `neteaseTranslation`
("Chinese (Netease)") iff a netease translation source exists
(`REF/OptionsMenu.js:363-395`). Language lists come from
`fetch.translations(uri)` at render (`REF/index.js:2043-2051`), derived
with **no network** (`REF/fetch.js:997-1030`): source mapping
musixmatch→`musixmatchTranslation`, netease/netease163→
`neteaseTranslation` (`:941-946`); languages = embedded
`extra.translation.language` (cached=true) + advertised
`extra.translationAvailable` (each with its own `cached` flag), deduped,
displayed provider first (`:1005-1029`). `resolveTranslationSource`
splits `musixmatchTranslation:<lang>` into `{key, language}`, everything
else `{key: source, language: null}` (`REF/index.js:468-479`).

Server-payload reality (builder-critical): sweep results carry
translations only as **embedded extras**. NetEase (both impls) embeds
`translation: {language: null, lines}` aligned by `startTime` with
`originalText` set, plus legacy `neteaseTranslation` =
the same lines (`SERVER/impl/netease.js:301-337`). Musixmatch embeds
`translation: null` and advertises `translationAvailable` (+ legacy
`musixmatchAvailableTranslations`, `musixmatchTrackId`), including the
synthetic `"en?"` when no English status exists and title/artist are
non-ASCII (`SERVER/impl/musixmatch.js:520-570`). On-demand pull in the
reference client is `session.translate()` → registry
`entry.fetchTranslation(info, {language, trackId, base: res.synced ??
res.unsynced})`, cached per `(uri, providerId, language)`, `"en?"`
effective language `"en"`, failures **not** cached
(`REF/fetch.js:1032-1095`); musixmatch is the only entry with a fetcher
(`REF/registry.js:19-20`). `server_v1`'s musixmatch impl also exports
`fetchTranslation` (`SERVER/impl/musixmatch.js:576-593`) but `serve.js`
exposes only `/providers /meta /config /fetch` (`SERVER/serve.js:25-29`)
— **no wire route for it**. **DECISION:** with providers unimplemented in
Spotifast, an advertised-but-not-embedded language can be listed (with
`cached:false`) but pulling it returns null (reference behaviour:
`no-fetcher` event + "Failed to fetch translation…" toast,
`REF/fetch.js:1062-1065`, `REF/index.js:719-792`; a failed `"en?"` is
removed from the advertised list and the selection cleared,
`REF/fetch.js:1082,1086`), unless the user adds a translation endpoint
to `server_v1`. Embedded translations need no endpoint:
`_captureTranslations` copies `extra.translation.lines` into the cache
on `stored`/`late-stored` (`REF/fetch.js:988-995,677-692`; cache bound
`translationLimit = 100`, LRU, `:527,952-961`).

Language detection & override precedence: `provideLanguageCode` =
override (anything ≠ `"off"`) > `state.language` (detected at paint) >
`Utils.detectLanguage(lines)` (`REF/index.js:1449-1459`);
`friendlyLanguageOf` = `Intl.DisplayNames(["en"]).of(lang.split("-")[0])
?.toLowerCase()` (`:8-16`), and the display-mode setting is keyed by
that friendly name: `` `translation-mode:${friendlyLanguage}` ``
(japanese/korean/chinese, `:1386,1421-1430`). `ensureConversion` uses the
same override-first rule (`:895-897`). Detection itself
(`REF/Utils.js:113-192`): uses `originalText` when the first line has
one (`:130-133`); memoised per lyrics array keyed by both thresholds
(`:117-122`); **coverage gate first** — CJK-bearing lines must be ≥
`MAIN_LANGUAGE_LINE_SHARE = 0.5` (`REF/Utils.js:5`) of all lines or the
result is `undefined`, no language (`:165-172`); any Hangul → `"ko"`
(`:184-186`); Japanese iff `((kana% − hanzi%) + 1)/2 × 100 >=
jaThreshold` → `"ja"` (`:188-190`); else Chinese iff
`((simp% − trad%) + 1)/2 × 100 >= hansThreshold` → `"zh-hans"`, else
`"zh-hant"` (`:192`). Display-mode option lists by friendly language:
japanese → furigana/romaji/hiragana/katakana; korean → romaja; chinese →
cn/hk/tw/pinyin (`REF/OptionsMenu.js:397-422`). Conversion targets map
in `translateLyrics` (`REF/index.js:1475-1535`): ja
`{romaji→romaji/spaced, furigana→hiragana/furigana, hiragana→
hiragana/normal, katakana→katakana/normal}`, ko→romaja, zh-hans
`{cn,tw,hk}` (cn→same-language bail), zh-hant `{cn,hk,tw}` from `"t"`,
pinyin only for zh-hans/zh-hant; unknown target/language returns the
original lines unconverted (`:1483,1504,1522,1533-1535`). Convert scope
is the single global toggle; per-track state is only the conversion
cache (above) — contrast per-track **delay**, persisted per uri under
`lyrics-delay:<uri>` (`REF/index.js:1548-1551`, written
`REF/OptionsMenu.js:621`), which is the model to copy if per-track
storage is needed elsewhere. The musixmatch selection is additionally
self-cleaning: if the selected language is not in the current result's
advertised list, both the source key and the language key reset to
`"none"` at paint (`REF/index.js:1237-1250`).

### 13D. Overlay system

Pure consumer: `OverlayManager` subscribes to the fetch event bus and
spawns exactly one control per session — `session-started` → live
control, `cache-hit` → cached control; it never reads the store
(`REF/OverlayManager.js:1-13,537-545`). Wiring: mount = lyrics container,
`yellowSlots` = SYNCED→`{U}`, KARAOKE→`{S,U}`, else `{}`; `boxLeadMs`
from `overlay-lead-ms`; subscribed **before** the first request so a
cached mount still gets its block (`REF/index.js:1694-1714,1812-1814`).
Wrapper: absolute `top:64px;left:20px;z-index:9999`, flex column,
14 px monospace, `pointer-events:none` (`REF/OverlayManager.js:1320-1335`);
blocks append in creation order and survive track changes (outgoing
block finishes its own sequence; nothing is globally cleared,
`REF/index.js:1773-1775`).

Event → row mapping (`OverlayControl._onEvent`, `REF/OverlayManager.js:239-288`):

| Event | Effect |
|---|---|
| `try {id,name}` | create row `searching`, stage `1/1 "search"` (`:148-163`) |
| `stage {id,n,max,name}` | row stage fields (`:245-246`) |
| `stored` / `late-stored {id,slots}` | row `found` + slot letters (`:248-251`) |
| `miss` / `late-dropped {id}` | row `miss` **only if still searching**; sets `hadMiss` (`:253-259`) |
| `parked {id}` | **no handler** — row stays `searching` (hourglass) |
| `display {displayedId}` | underline the picked row (`:261-263,986-991`) |
| `reason-changed` | header reason history struck through (`:264-267,199-205`) |
| `superseded` | `cancelled=true`, header colour `#e55`, "cancelled!" header/footer (`:268-275`) |
| `settled {found, results}` | reconcile: any row still searching → `found` if id ∈ `results` else `miss`; then `end(found)` (`:277-302`) |

Row rendering: icon by status (found tick `#4caf50`, miss cross
`#f44336`, searching hourglass `#ff9800`, `:15-19`); row colours
`found #ccc / miss #888 / searching #aaa` (`:20`); slot letters green
`SLOT_GREEN = "#1db954"`, yellow `SLOT_YELLOW = "#ffcc00"` iff in
`yellowSlots()` (`:22-23,976-985`); searching suffix
`Searching…` / `Grabbing…` with `[n/total]` when `stageTotal > 1` and
animated dots cycling every 500 ms (`:980-985,1245-1247`); header colour
`DONE_COLOR = "#ddd"` (`:24,118`). Live header line 1 counts
`[rowsSoFar/total]` while fetching (`:953-955`); footer after settle:
`"> Finished! [found/total]"` (`:222-225`).

Reveal curves (exact): in-curve `LINE_REVEAL = {durationMs:1500,
inShare:20, handoff:70, inStrength:1.5, outStrength:0.75}`; out-curve
`DELETION_REVEAL = {durationMs:1500, inShare:20, handoff:80,
inStrength:1, outStrength:1.5}` (`REF/OverlayManager.js:30-43`).
`overlayLineReveal`: first `inShare%` of the duration eases in-expo
(blended `(1−s)·x + s·expo(x)`) up to `handoff%`, the remainder eases
out-expo to 100 % (`:53-80`). Deletion plays it in reverse
(`translateY(−p·100%)`, opacity `1−p`, `:1085-1108`). Cached blocks cap
both curves at `CACHED_ANIM_MS = 300` (`:47,669-680`).

Live lifecycle timings (all ms): settle → header/footer, **hold 1250**
(`done` phase, `:226-228`); then red rows removed bottom-up **every
150**, in parallel, exempt from the animation slot (`:437-447`); then
green/header sequence is **serialized FIFO** — one live overlay at a
time, non-first live blocks wait an extra 250 ms before queueing
(`:352-368,508-511,621-656`); if any miss occurred, **pause 1250** before
hits (`pause-before-hits`, `:381-382`), else first hit goes immediately;
hits removed bottom-up **every 200** (`:453-466`); header stage holds
**1750** after last hit (or from slot grant if no hits, `:389,463-465`);
footer removed, then both header lines together, **250** per step
(`_tickHeaderRemoval`, `:322-338`); the block's 1.5 em margin then
collapses over the deletion curve (`:1267-1296`). Cached lifecycle:
**500 ms** before first row, rows spawn **every 100** (`:110-112,404-408`;
payload rows = found results then tried-misses, deduped, from
`REF/fetch.js:906-928`); spawn exhausted → **cached-wait 3000** on green
(`:409-414`); despawn pops bottom-up every **100** if the block has red
rows else **250** (`:314-318,415-423`); then removing-header hold
**750** (`:428`). TTL: any control older than `OVERLAY_TTL_MS = 5*60*1000`
is dropped outright (`:21,397-402`). `overlay-no-remove` (debug) freezes
the removal sequence at `done`/`cached-despawn` until TTL
(`:416-419,438-441`, wiring `REF/index.js:1706`).

`overlay-lead-ms` (default 300, range 0–2000,
`REF/index.js:227`) feeds only the header **box** animation, which is
compiled off: `ENABLE_HEADER_BOX = false` (`REF/OverlayManager.js:48`),
and `_showBox` returns false immediately when disabled (`:743-744`), so
the lead (applied only in `_create` after a successful `_showBox`,
`:847-850`) is **inert in the reference as shipped**. The Settings row is
likewise gated on `ENABLE_HEADER_BOX` (`REF/Settings.js` "Overlay lead"
`when: () => OverlayManager.ENABLE_HEADER_BOX`). Builder: port the
setting only if the box is ported; otherwise omit or hardcode.

Concurrent sessions: controls are keyed by `sessionId` in one Map
(`REF/OverlayManager.js:505,537-545`), so a prefetch session and the live
track's session are separate stacked blocks. The manager ignores the
`paint` flag — a `paint:false` prefetch **does** spawn a block
(`session-started` emitted for every `_start`, `REF/fetch.js:171-189`;
its rows turn found/miss from sweep events but, server-side, prefetch
sweeps are body-less: `payload: null` on stored/late-stored,
`SERVER/core/sweep.js:164-172,259-265`; client-side prefetch frames
ingest nothing, `REF/ProviderServer.js` sweep `prefetch` branch). On
promotion (`_join`, `REF/fetch.js:115-123`) the same block's reason
relabels via `reason-changed` and a body sweep follows
(`REF/fetch.js:195-222`). Green/header animation slots are FIFO across
live blocks; red-row removal and cached blocks bypass the slot entirely
(`REF/OverlayManager.js:119-125,444-445`).

`server_v1` SSE mapping (what feeds the above): the server emits `try`
before **every** outcome including unknown-provider and missing-config
misses (`SERVER/core/sweep.js:145-160`), `stage` from provider steps
(`:187-189`), `stored {slots, cached?, payload}` (`:164-172,292-298`),
`miss {reason}` (`:152,158,196,281,286`), `parked` on budget expiry
(`:214-275`), `late-stored`/`late-dropped` after `done` on the same
stream (`:305-318`), reasons `"unknown provider"`,
`` `needs config: ${key}` ``, `"no-content"`, `"parked-timeout"`,
`"threw"`. The reference client synthesises a `try` before any outcome
that lacks one, marks tried only for non-prefetch sweeps, ingests
`stored`/`late-stored` payloads, resolves the sweep at `done`, and on
transport failure emits `miss` for **every queued id** plus sets the
persistent down-strip (`REF/ProviderServer.js:261-431`, esp.
`:276-294,313,411-424`). Frames then enter the same coordinator event
vocabulary the overlay consumes (`REF/fetch.js:661-711`).

Fallback implication: the overlay spawns **only** on
`session-started`/`cache-hit` (`REF/OverlayManager.js:539-542`). Today's
Spotifast fallback chain (local tags → Spotify → LRCLIB) has no sweep
and emits neither, so under reference logic a fallback fetch shows **no
overlay block at all** — just the view's loading state. (In `final_v4`
itself the local chain is a registry provider inside the coordinator, so
it always has events; the event-less fallback is our plan's invention.)
**DECISION:** synthesise a one-source session for fallback
(`session-started{queueSize:1}` → `stored|miss` → `settled`, source id
labelled as fallback) through the same manager, or suppress the overlay
on fallback. Do not invent per-source rows for Spotify/LRCLIB — the
reference has no such granularity below one provider.

### 13E. Providers menu & store semantics

Store (`REF/store.js`): `ingest(uri, providerId, raw, opts)` is the only
write path for results (`:147-203`): id lowercased; **unknown/evicted
uri rejected, never recreated** (`:151-155`); pending entry cleared only
on generation **and** park-nonce match (`:161-165`); slots normalised
through `ensureKaraoke/ensureSynced/ensureUnsynced` (`:179-181`, arrays-
or-null, invalid lines dropped — `REF/normalize.js:249-324`); extras
allowlisted to `musixmatchTranslation, musixmatchAvailableTranslations,
musixmatchTrackId, musixmatchTranslationLanguage, neteaseTranslation,
translation, translationAvailable` (`:32-41`); `displayName =
opts.displayName ?? raw.displayName ?? raw.provider ?? id` (`:178`);
a result with no content in any slot is rejected and deleted
(`:186-200` — note `emptyAt` is cleared at `:187` *before* that check);
filling a slot retires its miss stamps (`:190-192`); recency touched
(`:193`). `setDisplayed` refuses unknown ids (`:247-260`); display
switching never ingests.

Cache-hit rules (`REF/fetch.js`): `_hit(uri, slot)` = any stored result
fills the wanted slot (or any slot when auto) (`:858-865`).
`request()` (`:575-617`): join live session → seed from persisted cache
→ hit ⇒ cache session (pick per `_pick`, `setDisplayed`) → **drained**
(no hit but queue empty because ledger/results already cover it) ⇒ also
a cache session (`:589-603`) → negative-cache hit ⇒ cache session with
`emptyCache:true`, `done` resolves null (`:604-609`) → else live sweep.
Result-based queue (`_queue`, `:840-849`): providers with any stored
result are conclusive for **every** slot and never re-queued;
`untried` (`REF/store.js:227-244`) additionally re-offers a provider
only when its miss stamp for that slot is older than `missTtlMs`
(default `DEFAULT_MISS_TTL_MS = 10*60*1000`, `REF/fetch.js:16`).
`markTried` stamps **every** dispatch (hit or miss) provisionally
(`REF/coordinator.js:188`; missing fetcher `:184`; server client marks on
non-prefetch `try`, `REF/ProviderServer.js:313`). Negative cache:
`markEmpty` only when zero results (`REF/store.js:206-210`), set by
`_markEmptyIfZero` only when a non-empty queue just completed
(`REF/fetch.js:340-344`); believed while `Date.now() − emptyAt <=
emptyTtlMs`, default **30000** (`REF/fetch.js:527,852-856`); any ingest
clears it.

Persisted lyric cache (`REF/LyricCache.js`): key
`"lyrics-plus:lyric-cache"`, `VERSION = 1`, `MAX_ENTRIES = 50`,
`MAX_BYTES = 1024*1024` (`:13-16`); entry `{provider, result, savedAt,
serverVersion, settings}` (`:101-111`); written **only for the provider
actually displayed** when its track changes (`saveFromStore` requires
`displayedId`, `:93-114`; call site `REF/index.js:1765-1768` — prefetched
tracks never write); `peek` drops the entry when both serverVersions are
present and differ (`:122-126`) or when the provider settings digest
changed (`:129-133`); `ProviderServer.refresh` additionally calls
`LyricCache.clear()` on any `serverVersion` change
(`REF/ProviderServer.js:118-135`). Seeding happens in `request()` only
when the live record is empty (`REF/fetch.js:731-745`,
`REF/LyricCache.js:141-151`). Roster removal drops that provider's
cached entries (`REF/LyricCache.js:154-164`, call site
`REF/index.js:1743-1749`).

Store lifetime: one store + controller are shared across container
remounts (`sharedLyricStore`/`sharedFetchController`,
`REF/index.js:484-489,568-579`) — tabbing away and back is a cache hit,
not a sweep. In-memory LRU `maxTracks = 20`, oldest evicted on insert
(`REF/store.js:64,83-91`); generations are monotonic across bumps and
`clear()` (`:70-73,302-305`); a bump abandons the queue/display rights
but parked flights still ingest later (`:106-119,138-142`).

Providers menu (`REF/OptionsMenu.js:124-325`, rows derived at render in
`REF/index.js:2163-2238`): displayed result first, labelled
`` `${displayName} (current)` ``, then every other result holding the
current slot, in configured provider order (`:2181-2189`). Picking calls
`session.select(id)` — display-only, no network, emits `display`
(`REF/fetch.js:503-513`; container glue `REF/index.js:850-865` +
`paintFromStore`). Support grid: per selected provider, three cells
Karaoke/Synced/Unsynced — supported comes from the provider capability
table, has-content from stored slots; glyph ✓ green (supported+has),
✗ red (supported, empty), – gray (unsupported) (`REF/OptionsMenu.js:143-163`).
Weaker-slot footers (`slotFooterRows`, `:104-122`): providers holding a
weaker slot than the current tab (K→S,U; S→U; U→none) that are enabled
and unlisted render as disabled options `` `[K] n provider(s)` ``.
While searching or parked tasks pend, rows are replaced by
`Looking in <name>…` / `Loading <pendingLate…>`; otherwise **"Find one
more"** / **"Find all"** buttons show (`:246-276`); `pendingLate` =
display names of `rec.pending` keys (`REF/index.js:2212-2215`).

"Find one/more" parameters: `continueSearch(findAll)`
(`REF/index.js:809-848`) guards re-entry with both state and a
synchronous `_continueBusy` flag, takes `sessionFor(uri, info, mode)`
(join live or passive, `REF/fetch.js:625-641`), then
`session.more({all, slot})` (`REF/fetch.js:389-470`): queue =
result-based `_queue` for the slot; **`stopOnHit: !all`** (`:445`) —
find-one stops at the first new hit *filling the wanted slot*, find-all
drains; a standalone (passive/settled) find-more with a non-empty queue
owns one overlay block (`kind:"more"`) held open while parked providers
run (`:410-430,472-499`); empty queue ⇒ toast "No more providers to
try", no block. Budget/park are the sweep defaults everywhere:
`timeoutMs = 3000` (`DEFAULT_TIMEOUT_MS`, `REF/fetch.js:17`; coordinator
races each flight against it and parks on expiry,
`REF/coordinator.js:16,201-224`), `pendingCapMs = 30000` (parked-row cap
timer drops the row as `late-dropped`, late data still ingests after,
`:236-274`). Server mode sends the same numbers as `budgetMs`/`parkMs`
(`REF/fetch.js:796-813`); the server additionally caps client-supplied
values at budget ≤ 30000, park ≤ 120000 (`SERVER/core/sweep.js:113-116`)
and protocol defaults are `BUDGET_MS = 3000`, `PARK_MS = 30000`
(`SERVER/protocol.js`). Initial sweeps always `stopOnHit: true`
(`REF/fetch.js:198-205`).

Late results while viewing: a `late-stored` event ingests (data is data,
generation-independent) and captures translations, but the **page
repaints only under adoption rules** (`REF/index.js:1102-1136`): adopt
iff the uri is current **and** (`!rec.displayedId` OR the whole screen
is empty OR the current tab's slot is empty and the late result fills
it); adoption = `setDisplayed` + `paintFromStore`, deletes that
provider's cached conversions (keys prefixed `` `${id}:` ``), toasts
`"Lyrics found from: <name>"`; a failed paint restores the previous
displayed id. Otherwise: screen and `displayedId` unchanged, toast
`"Lyrics arrived late from: <name>"`. Ordinary mid-sweep `stored` only
bumps a coalesced re-render (`storeVersion`, `REF/index.js:1054-1080,
1092-1098`) — the Providers menu gains the row live because its choices
re-derive from the store every render (`:2163-2189`); `display` events
outside the awaiting sweep repaint immediately (`:1137-1143`).
`paintFromStore` (`:941-1001`) carries copyright forward when the new
result has none and carries `performer` tags across same-track switches
whose countable texts match 1:1 in order (2-char typo tolerance ≥5 chars,
`:44-109`) — the latter is inert unless performers are rendered (§8 OUT).

### 13F. Tempo

Source: `fetchTempo(uri)` runs on every fetch for the track
(`REF/index.js:1159-1160`). Endpoint:
`` `https://spclient.wg.spotify.com/audio-attributes/v1/audio-features/${uri.split(":")[2]}?format=json` ``
(`:686-688`). Mapping, exactly (`:699-713`): `tempo = audio.tempo || 105`,
clamped to `[60, 150]`; `period = 0.4 − ((tempo − 60) / 90) × 0.4`,
rounded to 2 dp, formatted `` `${period.toFixed(2)}s` `` — i.e. 60 BPM →
`0.40s`, 105 → `0.20s`, 150 → `0.00s`. Per-uri cache: the shared
`trackVisualCache` Map, `TRACK_VISUAL_CACHE_MAX = 128`, LRU by
insertion order, entries merged by patch (`:18-39`); a measured tempo is
cached (`visualCacheSet`, `:714`), a race guard drops results for a
track that is no longer current (`:715`).

Override ("Track tempo", Adjustments menu): keys
`lyrics-plus:visual:tempo-override` (bool, default `false`) and
`lyrics-plus:visual:tempo-value` (default `0.25`, clamped `0…0.4` at
read, `REF/index.js:215-219`). The stepper (`REF/Settings.js:514-617`):
`TEMPO_MIN=0, TEMPO_MAX=0.4, TEMPO_STEP=0.05`; adjust buttons disabled
while override is off; toggling/adjusting persists both keys immediately
and re-applies (`applyTempoOverride → fetchTempo(currentUri)`,
`REF/index.js:1844-1846`). While override is on, `fetchTempo` pins
`Number(tempo-value)` (non-finite → `0.25`) and never hits the endpoint
(`:669-676`); turning it off re-measures the live track. The override
value is **global** (one pin for all tracks), unlike the measured cache
which is per-uri.

What it scales: exactly one CSS rule —
`.SyncedLyrics .LyricsLine { transition-duration:
calc(var(--animation-index) * var(--animation-tempo) + 0.1s);
transition-property: transform, color, opacity; }`
(`REF/style.css:137-143`), Centred stack only (v4 `SyncedLyricsPage`
rule), where
`--animation-index = (animationIndex < 0 ? 0 : animationIndex) + 1`
(`REF/Pages.js:556-558`) — so duration = `((max(index,0)+1) × tempo) +
0.1s` per row. `--animation-tempo` is set on the container in both
timed behaviours (`REF/index.js:1987,2015`) but no Scrolling-list /
Unsynced rule reads it
it: their line transition is a fixed `color 0.25s`
(`REF/style.css:153-156`), and karaoke word wipes use
`--word-duration + 0.05s`, not tempo (`:396-412`). Failure fallback:
request error logs `[lyrics-plus:tempo] unavailable:` (`:689-691`);
no audio payload ⇒ tempo resets to `"0.25s"` for the current track and
is **not** cached (`:692-698`) — a failed track never inherits the
previous track's period. Builder mapping: egui durations go through
`motion::seconds` (§5), so tempo scales the *requested* Centred-stack row
transition duration per row as above; reduced-motion zeroes it
regardless of tempo (reference has no reduced-motion concept — this is
our §5 constraint, not reference behaviour).

### 13G. Fullscreen: steal state + cache (minimal cross-wiring)

Current shell (all in `src/ui/lyrics.rs` unless noted) and what survives
**verbatim** under the plan's grey-zone decision (§5, §9.5/9.12):

- Routing: `src/ui/mod.rs:97-98` — `if app.lyrics_fullscreen.is_some() {
  lyrics::fullscreen(app, ui) }`, with the MilkDrop immersive branch
  above it (`:74-83`, `lyrics::immersive`/`immersive_click`) untouched.
- Shell: `fullscreen()` (`src/ui/lyrics.rs:153-176`) — dark
  `CentralPanel`, `background()` first, `top = titlebar_inset + 24.0`;
  ≥ `COVER_BESIDE_MIN_WIDTH = 900.0` (`:183`) → `with_cover`, else centred
  column of `fullscreen_content_width` = `(w × 0.72).clamp(400, 960)
  .min(w − 48)` (`:389-392`) with `header` + `track_heading` (52 px cover,
  `:735-769`) + `fullscreen_contents`.
- `with_cover` (`:188-335`): outer rect inset 48 sides / −40 bottom,
  header across the top, content from `header.bottom + 24`; gap `64.0`;
  optional queue column (right, `settings.queue_width` clamped to
  `queue::FULLSCREEN_COLUMN_MIN/MAX`, `super::queue::fullscreen_column`)
  in **both** arrangements; cover-beside math (side
  `(room×0.42).min(h−90).clamp(160,520)` with queue, `(w×0.38).min(h−90)
  .clamp(200,520)` without; lyrics width ≤ `LYRICS_BESIDE_WIDTH = 640`)
  and the no-words centred cover (`side.clamp(160|200, 560)`) with its
  inline Instrumental / No lyrics / Failed+Retry / Loading text
  (`:281-333`) — the state-match arms are the one part that must be
  re-pointed at the slot model (below).
- `big_cover` (`:339-387`): shadow (offset `[0,18]`, blur 48, alpha 140),
  radius `10.0`, `widgets::playing_cover(.., backend.art(),
  "fullscreen-lyrics", art_url.or(art_small))`, title 22 semibold white /
  subtitle 14 gray-225 under it.
- `background` (`:496-523`): MilkDrop backdrop first (feature-gated),
  else blurred art via `app.lyrics_backdrop.texture(ctx, backend.art(),
  art)` with `preferred_backdrop_art(small, large) = small.or(large)`
  (`:394-396`), one-layer tint/veil from `backdrop_layers`
  (`BACKDROP_ART = 180`, `BACKDROP_LIGHT = [135/255, 135/255 × 160/255]`,
  `:528,531,542-552`), `shaded_image` + `cover_uv` (`:555-583`).

State and cache the new view must share (the "steal"): **one** lyrics
state on `App`, read by both the normal view and fullscreen — today
`app.lyrics: Loadable<Option<Lyrics>>` (`src/app.rs:779`) with
`fullscreen_contents` funnelling into the same `body(.., palette,
viewport, salt)` as the page (`src/ui/lyrics.rs:771-780,784-790`; salts
`"page-lyrics-scroll"` / `"fullscreen-lyrics-scroll"` key the scroll
area and per-line animation ids). Entry/exit is `app.rs` business, not
the view's: `SetLyricsFullscreen` (`src/app.rs:14333-14358`) records the
pre-entry viewport fullscreen bool in `lyrics_fullscreen: Option<bool>`
(`:766`, restoring via `lyrics_fullscreen_restoring` `:768`), clears
Windows maximized (`lyrics_restore_maximized` `:769,14345-14349`),
preserves `show_queue_panel`, closes friends, resets
`lyrics_following = true` / `lyrics_line_shown = None`
(`:782,786` — both become vestigial under §9.3 always-follow; keep the
fields or delete them with their `app.rs` writes, builder's call, cf.
the `lyrics_width` deprecation precedent), calls the shared
`request_lyrics()` (`:4820-4856`, uri-guarded so page↔fullscreen never
refetches), and sends `ViewportCommand::Fullscreen(true)`; leaving goes
through `leave_lyrics_fullscreen` (`:13263-13279`, restores fullscreen/
maximized, `lyrics_line_shown = None`) and `leave_lyrics_fullscreen_to_page`
(`:13284-13293`, opens `Page::Lyrics` unless a skin trip). Session
restore across restarts: `session_lyrics_fullscreen_from`
(`src/app.rs:820`). Backdrop caches are app-owned and view-independent:
`lyrics_backdrop: images::LyricsBackdrop` (`:770`) and the lyrics disk
cache reached via `backend` `Command::Lyrics` (today `spotify-v2-{id}.json`
etc.; server results must land in the same `App`-level store, §3.2, so
toggling fullscreen mid-sweep neither refetches nor loses late
results). MilkDrop-behind state: `settings.lyrics_milkdrop` +
`milkdrop_backdrop` (`src/app.rs:833-837,5334`) — note the field comment
(`:833-836`): nothing turns it on by itself any more; the toggle action
is `ToggleLyricsMilkdrop` (`:15019-15025`).

Rendering adaptation the fullscreen body needs: `fullscreen_contents`
must call the **new view renderer** with `(dark palette, viewport rect,
salt)` — the same seam `body` has today — where the renderer resolves
(tab, Centred-stack/Scrolling-list behaviour) per §13A *inside* that
rect (Centred stack ignores the scroll area entirely; Scrolling list
uses its own scroll with the fullscreen salt).
Two current predicates inside the shell change meaning under the slot
model and must be re-pointed, not deleted: (1) `with_cover`'s
`words = Loaded(Some(lyrics)) if !lyrics.instrumental` (`:202`) becomes
"the §13A-resolved displayed slot is non-empty"; (2) the no-words state
match (`:281-303`) maps slot-model emptiness onto the existing
Instrumental / No lyrics / Failed+Retry arms. **DECISION:** the slot
model has no `instrumental` flag (server payloads are slots-or-null;
only the fallback LRCLIB record carries `instrumental`,
`src/lyrics.rs` `Record::instrumental`). Builder rule until decided:
preserve a result-level `instrumental: bool` on the new fetched-result
struct, set from the fallback record and from server payloads that
explicitly signal it (none today ⇒ `false`, empty-all-slots ⇒
`Loaded(None)` "No lyrics", never "Instrumental").

Conflict with deleting the old view wholesale: `body()` is called from
exactly two places (`page()` `:150` via `lyrics::page`, and
`fullscreen_contents` `:773`), so the *minimal cross-wiring* is:
retarget those two call sites at the new renderer, keep `header()`
(`:585-619`, shared by page/fullscreen at `:147,170,194` — its Follow
pill and Aa `design_control` contents are replaced, its
`(app, ui, palette)` signature and Expand/Shrink behaviour kept),
`track_heading`, `big_cover`, `with_cover` layout maths, `background`
and the MilkDrop `immersive`/`immersive_click` pair (`:453-494`, used by
`src/ui/mod.rs:74-78`, independent of `body`). Deleting `body` without
retargeting `fullscreen_contents` breaks fullscreen compilation — that
one call is the entire cross-wire; everything else in the shell is
state (`app.lyrics` et al.), not rendering, and survives untouched.

## 14. Post-build reconciliation (design sessions S1–S12) and open items

The Spicetify workspace's session records (QUICK_CATCHUP + SESSION1–12) were
reconciled against this port after the build. Eight fixes landed (overlay
settle-after-park/supersede/generation guard, prefetch promotion, complete
cache blocks, overlay query line and coloured slots, provider invalidation
and stamp clearing, debug-toggle gating, late-adoption and find-all toasts,
conversion-failure retry, split header deletion). Timer slots were also
widened 1.5× (58px→87px, 68px→102px) at the user's request.

Open items deliberately deferred, with their session citations:

- **Scrolling-list layout cache.** The scrolling behaviours lay out every
  row every frame; at reference scale (S8 Phase 7 perf review, S9 layout
  cache) a multi-thousand-line song in the scrolling list can jank. The
  centred stack windows its rows and is unaffected. Fix shape: cache
  `RowVisual`s per (row, width, font, growth, colour) with conservative
  invalidation, or virtualise rows like `widgets::virtual_rows`.
- **Fake-overlay debug harness.** The reference Debug menu has a synthetic
  16-provider fake sweep and a start-at-deletion mode (S10 Phase 5) plus
  Clear overlay; ours has only the removal freeze and the debug-button
  toggle. Porting the fake sweep needs a debug-only event source; Clear
  overlay is a one-action `blocks.clear()` if wanted sooner.
- **Fetch-reason renaming.** Reference reasons are named (`pageOpen`,
  `modeSwitch`, `upload`, `reload`, `retry`, `clear`, S8 Phase 6) and show
  in the overlay header; ours are `fetch`/`find-more`/`find-all`/
  `prefetch`/`cache`/`fallback`. Needs a reason field on `LyricsRequest`.
- **Tempo endpoint skip while overridden.** The reference never hits
  audio-features while the tempo override is pinned (S3 Phase 4); ours
  always measures and only the pin decides what the view uses. One flag on
  `LyricsRequest` if strict parity is wanted.
- **Kuroshiro `spaced` re-spacing parity.** Kuroshiro's spaced romaji
  re-spaces non-Japanese tokens (`what ' s   real ?`, S12 Phase 2 pinned
  fact); ours attaches punctuation to the preceding word. Ours reads
  better; parity would mean deliberately worse output. Left as-is unless
  the user asks.

Still needing a live GUI pass: a real `server_v1` sweep end to end (all
verification here is fake-server/unit), karaoke wipe and CJK conversion
visuals with real lyrics, overlay behaviour in the light theme, and the
scrolling list's follow feel at speed.
