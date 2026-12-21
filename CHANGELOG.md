# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project
follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-21

### Added

- `--set-status` takes several plans before the status
  (`--set-status a b c done`). Every plan must resolve before anything is
  written, and the writes share one journal batch, so one `--undo` reverts
  them.
- `plans list` and `plans ls` mean `plans --list`.

### Changed

- Plan selectors (`--set-status`, `--handoff`, `--copy`) accept a slug
  without its `YYYY-MM-DD-` date or with `.md`, as long as it names one plan.
- When a selector matches plans in several repos, the plan in the repo
  containing the current directory wins (the innermost repo, if nested).

## [0.2.0] - 2026-12-07

### Added

- A `[statuses]` config table renames the five statuses or adds aliases, e.g.
  `uat = ["REVIEW", "QA"]`. The first name is displayed and written, and all
  of them (plus the built-in name) are read. In `--json`, `status_key` stays
  stable.
- `--lint` reports plan format drift as one `<path>:<line>: <code> <message>`
  line per problem, grouped by repo, and exits 1 when it finds any. Codes:
  `hash-status`, `no-frontmatter`, `bad-status`, `no-updated`,
  `mirror-mismatch`, `prefix-filename`, `no-handoff`. Legacy-plan findings
  (`no-frontmatter`, `prefix-filename`) are hidden unless you pass
  `--lint-legacy`.
- `--lint --fix` repairs `hash-status` and `mirror-mismatch` and leaves
  `dateUpdated` alone. Fixes are written to the status journal, so
  `plans --undo` reverts them.
- `--sweep [days]` lists UAT plans older than the cutoff (default:
  `stale_days`, else 14). `--apply` marks them
  `DONE (UAT by silence, <date>)` in a single journal batch that one
  `--undo` reverts.

### Changed

- `--set-status` now keeps the body's `**Status:** … | **Updated:** …` mirror
  line in sync with the frontmatter. `--status-note` sets the mirror line's
  parenthetical.
- With no mode flag and stdout not a terminal (a pipe or captured output),
  `plans` prints the `--list` output instead of trying to start the TUI.
- Output uses ASCII punctuation in place of em dashes.

## [0.1.1] - 2026-10-27

### Added

- Key `6` toggles UNKNOWN in the TUI status filter.

### Changed

- README: crates.io badges and link; fixed a nested code fence in the plan
  example.

## [0.1.0] - 2026-10-27

First release.

[Unreleased]: https://github.com/ntmathis/plans-tui/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/ntmathis/plans-tui/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ntmathis/plans-tui/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/ntmathis/plans-tui/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ntmathis/plans-tui/releases/tag/v0.1.0
