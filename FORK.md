# spotifast-modular

A personal fork of [Spotifast](https://github.com/crmne/spotifast) (MIT, © Carmine
Paolino). Upstream stays `upstream`; this branch, `modular`, is where the
restructuring lives, and it is what the public fork publishes as `main`. A
local `main` is kept untouched as the upstream mirror so pulling and rebasing
stay cheap.

## Why this fork exists

Not a feature fork and not a re-skin: it exists to change **how modular the
code is**. Upstream is deliberately compact, and that compaction concentrates
a lot of behaviour into very few files:

| file            | size  |
| --------------- | ----- |
| `src/app.rs`    | ~1.6 MB |
| `src/demo.rs`   | ~570 KB |
| `src/backend.rs`| ~420 KB |
| `src/ui/queue.rs` etc. | 120–260 KB each |

The work here is splitting those seams — actions, state, runtime work, and
per-view drawing — into pieces with honest boundaries, without changing what
the app does.

## Look

The interface draws in [JetBrains Mono](https://www.jetbrains.com/lp/mono/) at
its Regular, Medium, SemiBold and Bold static faces by default, bundled in
`assets/fonts/` under the OFL (see `assets/fonts/JetBrainsMono-LICENSE.txt`).
Settings → Appearance → **Monospace interface font** (`mono_ui_font`, on by
default) switches between JetBrains Mono and the old
[Inter](https://rsms.me/inter/) interface face at runtime without a restart.
The monochrome Noto Emoji and Noto Sans Bamum faces follow either face
everywhere, and the desktop's installed faces come after them for scripts it
does not draw. The static faces are what egui picks by name; the variable
font's weight axis is not used. `src/theme.rs` keeps fastframe-fonts' Inter
family keys and, while the toggle is on, fills them with JetBrains Mono's
bytes, so every `theme::regular`, `medium`, `semibold` and `bold` call draws
the chosen face unchanged. At registration the JetBrains faces have U+16910
unmapped: upstream maps it to an empty glyph, ahead of the Bamum face, so the
letter drew as nothing (`jetbrains_face` in `src/theme.rs`).
Interface text draws at 0.9 of
the size a call site asks for, rounded down to a whole even number of points
(`theme::UI_TEXT_SCALE` and `theme::text_size`); user multipliers such as the
lyrics font size and row scales apply before that.

## Lyrics

The lyrics view is a complete replacement (`LYRICS_OVERHAUL.md` is the
durable plan and decision log): zero lines of upstream's lyrics page remain.
Lyric data comes only from the owner's `server_v1` component (SSE `POST
/fetch`, default `http://127.0.0.1:7787`, full server settings in the view),
with the old local-tags/Spotify/LRCLIB chain kept as a data-only fallback
rendered by the new view. No lyric providers are implemented in Spotifast.
The convert subsystem (furigana/romaji/hiragana/katakana, romaja, cn/hk/tw,
pinyin) is native Rust only: lindera, wana_kana, ferrous-opencc, pinyin and
text-transliterate, each justified next to its dependency in `Cargo.toml`.
`lyrics-delays.json` in the state directory holds per-track lyric delays.

## Ground rules kept from upstream

See `AGENTS.md` and `CONTRIBUTING.md`. In short: views emit `Action`s and never
mutate state, blocking work stays off the UI thread, settings stay backward
compatible, no new crates without a reason.

## Syncing with upstream

```sh
git fetch upstream
git checkout main && git merge --ff-only upstream/main
git checkout modular && git rebase main
```

`origin` is this fork's own public repository,
[lokzz/spotifast](https://github.com/lokzz/spotifast), and `upstream` is
`crmne/spotifast`. The public repo's `main` is this `modular` branch, pushed
as `main`; nothing is pushed to `upstream`.

## Dependency patch

`fastframe-now-playing` (the desktop media controls: MPRIS on Linux, the
media overlay on Windows, Now Playing on macOS) is patched from
[lokzz/fastframe](https://github.com/lokzz/fastframe), a public fork of
[fastframe](https://github.com/crmne/fastframe) whose
`spotifast-media-shuffle-on-0.19.1` branch is `0.19.1` (`efeb8a9e`) plus the
change below:

| what | where |
| --- | --- |
| patch source | `https://github.com/lokzz/fastframe`, pinned to rev `df92f1def4d94525baad9c6f0160124d3c7046da` |
| crates | `crates/fastframe-now-playing` (patched), `crates/fastframe-desktop` (named by it) |
| patched in | `Cargo.toml`, `[patch."https://github.com/crmne/fastframe"]` |
| working copy | `..\fastframe`, a sibling clone of the same fork, where the change is made |

The patch makes the Windows System Media Transport Controls show shuffle and
the three repeat modes, sends their presses back to the app, and keeps the
overlay's position following playback. souvlaki, which owns the crate's
playback status and metadata, cannot set `ShuffleEnabled` or
`AutoRepeatMode` or hear their change requests, so the crate's `src/smtc.rs`
takes a second handle to the same window's controls. A build fetches the
patch from GitHub at that rev, so a checkout needs nothing beside it; the
sibling clone is only where the change is edited, then committed, pushed to
`lokzz` and pinned here. Until a fastframe release includes it, the pin
stays. Upstream the patch when it is ready.

## Licence

MIT, unchanged. See `LICENSE`.
