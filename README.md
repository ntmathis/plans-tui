# plans-tui

[![crates.io](https://img.shields.io/crates/v/plans-tui.svg)](https://crates.io/crates/plans-tui)
[![downloads](https://img.shields.io/crates/d/plans-tui.svg)](https://crates.io/crates/plans-tui)
[![ci](https://github.com/ntmathis/plans-tui/actions/workflows/ci.yml/badge.svg)](https://github.com/ntmathis/plans-tui/actions/workflows/ci.yml)

A terminal dashboard for markdown plan files across all your repos, grouped by
their frontmatter status.

![plans-tui demo](https://github.com/ntmathis/plans-tui/releases/download/demo-assets/demo.gif)

## Install

```bash
cargo install plans-tui
```

The package is [`plans-tui` on crates.io](https://crates.io/crates/plans-tui);
the binary it installs is `plans`, because the `plans` name on crates.io
belongs to an unrelated crate. Needs Rust 1.87+.

## The plan format

A plan is a markdown file under a `plans/` or `docs/plans/` directory, usually
named `YYYY-MM-DD-<slug>.md` (the date prefix is optional):

````markdown
---
dateCreated: 2026-10-15
dateUpdated: 2026-10-15
tags: [plan, notes-app]
owner: unassigned
status: WIP
---

# Add offline full-text search

## Handoff Prompt

```
Rewrite the search path to hit a local index first.
Read this plan, then follow it step by step. Commit after each step.
```
````

Status is one of:

| Status | Meaning |
|--------|---------|
| `TODO` | not started |
| `WIP` | in progress |
| `UAT` | code done; waiting on a human check |
| `DONE` | verified or accepted |
| `DROPPED` | abandoned, kept for the record |

`TODO`/`WIP`/`UAT` are live work and shown by default; `DONE`/`DROPPED` are
the archive. The `## Handoff Prompt` section is optional: `Y` synthesizes one
from the plan's location when it is missing.

The detail pane shows the full plan, scrollable to the last line. A plan with
no frontmatter `status:` gets one inferred: first from a `**Status:**` line in
the first 15 lines of the body, then from a legacy `TODO-`/`WIP-`/`UAT-`/
`DONE-`/`DROPPED-` filename prefix. Inferred statuses show `(inferred)` in the
detail pane and `"status_inferred": true` in JSON.

## Usage

```
plans                       the TUI, scanning every plans/ dir under ~/src
plans --here                the current repo only
plans --list                grouped plain text instead of the TUI (`plans list` works too)
plans | cat                 stdout not a terminal (pipe, script): same as --list
plans --json                every matching plan, for scripts
plans --handoff <slug>      print one handoff prompt, never touching the clipboard
plans --copy <slug>         the same, and copy it
plans --set-status <slug>... <status> [--status-note "step 2/3"]
plans --lint [--fix]        plan format drift, and the fixable half of it
plans --stale [days]        TODO/WIP/UAT older than the cutoff
plans --sweep [days]        UAT older than the cutoff, as "UAT by silence"
plans --sweep 30 --apply    close them all in one batch; `--undo` reverts it
plans --repo notes --status wip --since 2026-09-01 --has-handoff
plans --history / --undo    the status journal, and rolling it back
```

`plans --help` lists every flag and its default.

A plan selector (`--set-status`, `--handoff`, `--copy`) is a slug, a
repo-relative path, an absolute path or a trailing piece of one. The
`YYYY-MM-DD-` date and `.md` can be left off when that still names one plan,
and when a slug matches plans in several repos, the one in the repo you are
in wins. `--set-status a b c done` sets several plans in one batch (one
`--undo` reverts it) and writes nothing unless every plan resolves.

`--set-status` also keeps the body's
`**Status:** … | **Owner:** … | **Updated:** …` mirror line in sync: the status
token becomes the new bare label, `**Updated:**` becomes today, and an existing
parenthetical is dropped unless you pass `--status-note "step 2/3"`. Plans with
no mirror line are left alone. `--undo` restores the frontmatter and the mirror
line byte-for-byte.

`--sweep` closes stale UAT plans as `DONE (UAT by silence, <today>)`: candidates
are UAT plans at least DAYS old (default: `stale_days`, else 14). It is a dry
run unless you pass `--apply`, which writes every change under one journal
batch, so a single `plans --undo` reverts the whole sweep. WIP/TODO plans,
worktree copies and non-canonical duplicates are never touched.

`--lint` reports format drift, one `<rel_path>:<line>: <code> <message>` line
per problem, grouped by repo, and exits 1 when there is one. Codes:
`hash-status`, `no-frontmatter`, `bad-status`, `no-updated`, `mirror-mismatch`,
`prefix-filename`, and the warning-only `no-handoff`. `no-frontmatter` and
`prefix-filename` are legacy-plan findings and hidden by default (they are the
bulk of a large corpus); `--lint-legacy` shows them, and the last line counts
what was hidden. `--fix` repairs only
`hash-status` (strip the `#`) and `mirror-mismatch` (rewrite the mirror token
from the frontmatter, keeping its parenthetical); it never renames files or
invents frontmatter. Fixes go through the status journal, so `--undo` reverts a
fix batch, and a second `--fix` changes nothing.

Keys in the TUI:

| Key | Action |
|-----|--------|
| `j` / `k`, arrows | move |
| `Tab` | toggle the detail pane (right side when wide, bottom half when tall or narrow) |
| mouse | wheel scrolls · click selects · drag the detail pane's border to resize |
| `/` | fuzzy filter: Enter commits, Esc clears |
| `1`-`6` | toggle TODO / WIP / UAT / DONE / DROPPED / UNKNOWN |
| `a` | show every status |
| `s` | cycle grouping: status → repo → week → none |
| `y` / `Y` | copy the handoff prompt / a synthesized one |
| `g` | toggle git status markers |
| `x` | hide duplicate copies (including worktree copies) |
| `?` / `q` | help / quit |

## Config

Optional, read from `~/.config/plans/config.toml` (or `$PLANS_CONFIG`, or
`--config PATH`). Every key there is a default; a CLI flag always wins. See
[`config.example.toml`](config.example.toml).

### Custom status names

The five statuses keep their meaning, but you can rename them or accept
extra spellings:

```toml
[statuses]
wip = ["DOING"]
uat = ["REVIEW", "QA"]
```

The first name in each list is the one shown in the TUI and written by
`--set-status`, `--sweep` and the `S`/`D` keys. Every name in the list is
read as that status, and so is the built-in name, so plans written before
the rename still parse. `--status review` filters by either name. In
`--json`, `status` shows the configured name and `status_key` stays
`todo`/`wip`/`uat`/`done`/`dropped`, so scripts don't break. Names are one
word of letters, digits, `-` or `_`. If the table is invalid (a name claimed
by two statuses, say), `plans` warns and ignores the whole table.

## License

MIT. See [LICENSE](LICENSE).
