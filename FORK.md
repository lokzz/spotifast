# spotifast-modular

A personal fork of [Spotifast](https://github.com/crmne/spotifast) (MIT, © Carmine
Paolino). Upstream stays `upstream`; this branch, `modular`, is where the
restructuring lives. `main` is kept untouched as the upstream mirror so pulling
and rebasing stay cheap.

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

`origin` is intentionally unset: nothing is pushed anywhere.

## Licence

MIT, unchanged. See `LICENSE`.
