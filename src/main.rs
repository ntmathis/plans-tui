//! `plans`: a global plan dashboard across every repo in `~/src`.
//!
//! Read-only by default: the only write path is the optional status edit (`S`
//! or `D` in the TUI), which lives behind a confirm prompt.
//!
//! Everything the TUI can see is reachable non-interactively. The output modes
//! (`--list`, `--json`, `--ndjson`, `--paths`, `--count`, `--handoff`) exist so
//! dashboards and agents can consume the same corpus, and they all take the
//! same filters and shaping flags.
//!
//! Display defaults come from `~/.config/plans/config.toml` when it exists;
//! see [`config`]. Precedence is always CLI flag > config file > built-in.

mod app;
mod clipboard;
mod config;
mod git;
mod journal;
mod lint;
mod plan;
mod repo;
mod scan;
mod ui;

use std::collections::{BTreeMap, HashMap};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::Local;
use clap::{ArgGroup, Parser, ValueEnum};
use serde::Serialize;

use crate::app::{AppInit, DateFormat, Filters, GitFilters, GroupBy, RepoColumn, Sort};
use crate::config::Config;
use crate::plan::{Plan, Status};

const EXAMPLES: &str = "\
EXAMPLES:
  plans                                    TUI over ~/src (live work first)
  plans --here                             TUI over just the current repo
  plans --list                             live work, grouped by status
  plans | cat                              not a terminal: same as --list
  plansl                                   alias for `plans --list`
  plans --status all --repo notes          one repo, every status, in the TUI
  plans --json | jq '.[].slug'             every plan, machine-readable
  plans --json --status wip --since 2026-09-01
  plans --ndjson --limit 20 | jq -c .      stream, one object per line
  plans --paths --status uat | xargs wc -l
  plans --count --status uat               just the number, for a badge
  plans --handoff 2026-09-14-widgetbox-hud-menu > prompt.txt
  plans --copy 2026-09-14-widgetbox-hud-menu    same, plus the clipboard
  plans --set-status 2026-09-14-widgetbox-hud-menu done   in-place status edit
  plans --history 10                       the last 10 status writes
  plans --undo                             roll back the most recent batch
  plans --undo 3                           roll back three batches
  plans --stale --status uat --paths       the acceptance-by-silence list
  plans --stale 30 --json | jq '.[].slug'  widen the cutoff for one run
  plans --dupes                            byte-identical copies, canonical first
  plans --canonical-only --count           how many remain after dedupe
  plans --worktrees --status all           include copies from git worktrees
  plans --git --dirty --paths | xargs git add    stage the dirty plan files
  plans --git --untracked --count          how many plan files git does not know
  plans --date-format short                override the config for one run
  plans --scan-report                      what discovery found, and why

CONFIG:
  ~/.config/plans/config.toml (or $PLANS_CONFIG, or --config PATH) sets display
  defaults; any CLI flag wins over it. Keys:
    date_format = \"iso\" | \"short\"          iso 2026-09-14, short 9/14
    group_by    = \"status\"|\"repo\"|\"week\"|\"none\"
    sort        = \"updated\"|\"created\"|\"title\"|\"repo\"
    reverse     = true | false
    status      = [\"todo\", \"wip\", ...]      narrows EVERY mode, --json included
    detail      = true | false             absent = on when the terminal is wide
    mouse       = true | false
    repo_column = \"auto\"|\"always\"|\"never\"  auto hides it when grouped by repo
    strip_slug_date = true | false          drop the YYYY-MM-DD- from displayed filenames
    stale_days  = 14                        days before a TODO/WIP/UAT is stale; 0 hides the marker
    hide_duplicates = true | false          start the TUI with duplicate copies hidden (x toggles)
    hide_worktree_dupes = true | false      hide worktree copies of a main-checkout plan (default true)
    git         = true | false              consult git for per-plan clean/modified/untracked
    roots       = [\"~/src\"]                 scan roots, ~ allowed
    exclude     = [\"docs/adr\"]              skip paths containing this substring
    [statuses]                             rename or alias the five statuses:
    uat = [\"REVIEW\", \"QA\"]                 first is shown and written, all are read

JSON FIELDS:
  path, repo_root, repo_name, rel_path, slug, title,
  status (TODO/WIP/UAT/DONE/DROPPED, or its [statuses] name; UNKNOWN; or the
  raw value), status_key
  (todo/wip/uat/done/dropped/unknown/other, stable for matching), status_raw
  (exactly as written, e.g. \"#UAT\" or \"ready\"; for an inferred status, the
  body **Status:** text),
  status_inferred (true when the status came from a body **Status:** line or a
  TODO-/WIP-/UAT-/DONE-/DROPPED- filename prefix, not frontmatter),
  date_created, date_updated (YYYY-MM-DD), age_days (days since date_updated,
  null when there is no date), content_hash (BLAKE3 hex), duplicate_of (the
  canonical copy's path, null for the canonical copy; a worktree copy points
  at its main-checkout twin even when the bytes differ), worktree (true when
  the file lives in a linked git worktree checkout), git_status
  (clean/modified/untracked/unknown, null when git was not consulted), tags,
  owner, has_handoff, has_frontmatter

MODES (pick at most one): --list, --json, --ndjson, --paths, --count,
--handoff, --copy, --dupes, --history, --undo, --scan-report.  With none of
them you get the TUI, or --list when stdout is not a terminal (piped or
captured).

STATUS DEFAULTS: machine modes dump everything unless you pass --status or the
config sets one; --list shows live work (TODO/WIP/UAT); the TUI shows live work
plus UNKNOWN, which is most of the legacy corpus. Every mode but --dupes drops
worktree copies of a main-checkout plan unless --worktrees is passed or the
config sets hide_worktree_dupes = false.";

#[derive(Parser, Debug)]
#[command(
    name = "plans",
    version,
    about = "Global plan dashboard across every plans/ directory under ~/src",
    after_help = EXAMPLES,
    group(ArgGroup::new("mode").args([
        "list",
        "json",
        "ndjson",
        "paths",
        "count",
        "handoff",
        "copy",
        "set_status",
        "sweep",
        "dupes",
        "history",
        "undo",
        "scan_report",
    ]))
)]
struct Cli {
    /// Directory to scan: a repo, or any ancestor of its plans dirs.
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,

    /// Scan only the current repo.
    #[arg(long, conflicts_with = "path")]
    here: bool,

    /// Plain grouped text dump instead of the TUI.
    #[arg(long)]
    list: bool,

    /// JSON array of every matching plan.
    #[arg(long)]
    json: bool,

    /// Newline-delimited JSON, one plan per line.
    #[arg(long)]
    ndjson: bool,

    /// Absolute paths only, one per line.
    #[arg(long)]
    paths: bool,

    /// Print how many plans match and nothing else.
    #[arg(long)]
    count: bool,

    /// Print a discovery report: counts per match tier, the plans that only the
    /// broader rules found, and what `exclude` dropped. Exits without the TUI.
    #[arg(long)]
    scan_report: bool,

    /// List byte-identical duplicate groups, each canonical path first and its
    /// copies indented. Applies --status/--repo filters first.
    #[arg(long)]
    dupes: bool,

    /// Print one plan's handoff prompt (slug or path). Never touches the
    /// clipboard, so it is safe to run from scripts.
    #[arg(long, value_name = "SLUG|PATH")]
    handoff: Option<String>,

    /// Like --handoff, but also copies it to the macOS clipboard.
    #[arg(long, value_name = "SLUG|PATH")]
    copy: Option<String>,

    /// Set plans' status in place: `--set-status a b done` sets both, in one
    /// batch that one --undo reverts. The status is always last. Rewrites each
    /// plan's `status:` and `dateUpdated:` lines and keeps the body
    /// `**Status:**` mirror line in sync; refuses a plan with no frontmatter.
    /// Nothing is written unless every plan resolves. Statuses: todo, wip,
    /// uat, done, dropped (or their [statuses] names).
    #[arg(long, num_args = 2.., value_names = ["PLAN", "STATUS"])]
    set_status: Option<Vec<String>>,

    /// Parenthetical for the mirror line written by --set-status, e.g.
    /// "step 2/3". Without it the mirror's existing parenthetical is dropped.
    #[arg(long, value_name = "TEXT", requires = "set_status")]
    status_note: Option<String>,

    /// Close every UAT plan whose dateUpdated is at least DAYS days old
    /// (default: the `stale_days` config key, else 14) as DONE with the
    /// mirror note `(UAT by silence, <today>)`. Dry-run unless --apply.
    #[arg(long, value_name = "DAYS", num_args = 0..=1)]
    sweep: Option<Option<i64>>,

    /// Actually write the --sweep changes, all under one journal batch so a
    /// single `plans --undo` reverts them.
    #[arg(long, requires = "sweep")]
    apply: bool,

    /// Report plan format drift, one `<rel_path>:<line>: <code> <message>`
    /// line per problem. Exits 1 when there are problems.
    #[arg(long)]
    lint: bool,

    /// Repair the fixable --lint findings (hash statuses and mirror
    /// mismatches). Goes through the status journal, so --undo reverts it.
    #[arg(long, requires = "lint")]
    fix: bool,

    /// Also report legacy-plan findings (`no-frontmatter`, `prefix-filename`),
    /// which are noisy across a large corpus and hidden by default.
    #[arg(long, requires = "lint")]
    lint_legacy: bool,

    /// Print the last N status-journal entries (default 20).
    #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "20")]
    history: Option<usize>,

    /// Undo the N most recent status batches (default 1), restoring each
    /// plan's previous status and `dateUpdated` from the journal.
    #[arg(long, value_name = "N", num_args = 0..=1, default_missing_value = "1")]
    undo: Option<usize>,

    /// Comma-separated statuses: todo,wip,uat,done,dropped,unknown,all.
    #[arg(long, value_name = "STATUSES")]
    status: Option<String>,

    /// Keep plans whose repo name contains this string.
    #[arg(long, value_name = "REPO")]
    repo: Option<String>,

    /// Keep plans updated on or after this date (YYYY-MM-DD).
    #[arg(long, value_name = "DATE")]
    since: Option<String>,

    /// Keep only plans that have a `## Handoff Prompt` block.
    #[arg(long)]
    has_handoff: bool,

    /// Drop the non-canonical copies of byte-identical plans.
    #[arg(long)]
    canonical_only: bool,

    /// Include plans that are worktree copies of a plan in the main checkout.
    /// Hidden by default; the config's `hide_worktree_dupes` can flip that.
    #[arg(long = "worktrees", conflicts_with = "no_worktrees")]
    show_worktrees: bool,

    /// Hide worktree copies even when the config has `hide_worktree_dupes =
    /// false`.
    #[arg(long)]
    no_worktrees: bool,

    /// Consult git and mark each plan clean, modified or untracked. Off by
    /// default because it spawns one process per repo.
    #[arg(long)]
    git: bool,

    /// Keep only plans whose file is modified or untracked (implies --git).
    #[arg(long)]
    dirty: bool,

    /// Keep only untracked plans (implies --git).
    #[arg(long)]
    untracked: bool,

    /// Keep only clean plans (implies --git).
    #[arg(long)]
    clean: bool,

    /// Keep only stale plans: TODO/WIP/UAT whose dateUpdated is at least DAYS
    /// days ago (default: the `stale_days` config key, else 14). With no
    /// status flag this replaces the usual status set; `--status all` widens
    /// it to every status. `--stale 0` keeps everything.
    #[arg(long, value_name = "DAYS", num_args = 0..=1)]
    stale: Option<Option<i64>>,

    /// Order by updated, created, title or repo.
    #[arg(long, value_enum, value_name = "FIELD")]
    sort: Option<SortArg>,

    /// Reverse the sort order.
    #[arg(long, overrides_with = "no_reverse")]
    reverse: bool,

    /// Force ascending order, overriding a config `reverse = true`.
    #[arg(long, hide = true, overrides_with = "reverse")]
    no_reverse: bool,

    /// Keep only the first N matches (after sorting).
    #[arg(long, value_name = "N")]
    limit: Option<usize>,

    /// Group --list output by status, repo, week or none.
    #[arg(long, value_enum, value_name = "BY")]
    group_by: Option<GroupArg>,

    /// Dates in the list: iso (2026-09-14) or short (9/14).
    #[arg(long, value_enum, value_name = "FORMAT")]
    date_format: Option<DateFormatArg>,

    /// When to show the repo column: auto hides it when grouped by repo.
    #[arg(long, value_enum, value_name = "WHEN")]
    repo_column: Option<RepoColumnArg>,

    /// Strip a leading `YYYY-MM-DD-` from displayed plan filenames.
    #[arg(long, overrides_with = "no_strip_slug_date")]
    strip_slug_date: bool,

    /// Keep the date prefix on displayed plan filenames.
    #[arg(long, overrides_with = "strip_slug_date")]
    no_strip_slug_date: bool,

    /// Force the detail pane open.
    #[arg(long, overrides_with = "no_detail")]
    detail: bool,

    /// Force the detail pane closed.
    #[arg(long, overrides_with = "detail")]
    no_detail: bool,

    /// Force mouse reporting on, overriding the config.
    #[arg(long, overrides_with = "no_mouse")]
    mouse: bool,

    /// Don't enable mouse reporting; keeps the terminal's own text selection.
    #[arg(long, overrides_with = "mouse")]
    no_mouse: bool,

    /// Suppress the `(hiding …)` footer on --list.
    #[arg(long)]
    no_footer: bool,

    /// Config file to read instead of ~/.config/plans/config.toml.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

impl Cli {
    /// True when a flag already picked a non-TUI mode.
    fn has_mode(&self) -> bool {
        self.list
            || self.json
            || self.ndjson
            || self.paths
            || self.count
            || self.scan_report
            || self.dupes
            || self.lint
            || self.handoff.is_some()
            || self.copy.is_some()
            || self.set_status.is_some()
            || self.sweep.is_some()
            || self.history.is_some()
            || self.undo.is_some()
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum SortArg {
    Updated,
    Created,
    Title,
    Repo,
}

impl From<SortArg> for Sort {
    fn from(value: SortArg) -> Self {
        match value {
            SortArg::Updated => Sort::Updated,
            SortArg::Created => Sort::Created,
            SortArg::Title => Sort::Title,
            SortArg::Repo => Sort::Repo,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum GroupArg {
    Status,
    Repo,
    Week,
    None,
}

impl From<GroupArg> for GroupBy {
    fn from(value: GroupArg) -> Self {
        match value {
            GroupArg::Status => GroupBy::Status,
            GroupArg::Repo => GroupBy::Repo,
            GroupArg::Week => GroupBy::Date,
            GroupArg::None => GroupBy::None,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum DateFormatArg {
    Iso,
    Short,
}

impl From<DateFormatArg> for DateFormat {
    fn from(value: DateFormatArg) -> Self {
        match value {
            DateFormatArg::Iso => DateFormat::Iso,
            DateFormatArg::Short => DateFormat::Short,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum RepoColumnArg {
    Auto,
    Always,
    Never,
}

impl From<RepoColumnArg> for RepoColumn {
    fn from(value: RepoColumnArg) -> Self {
        match value {
            RepoColumnArg::Auto => RepoColumn::Auto,
            RepoColumnArg::Always => RepoColumn::Always,
            RepoColumnArg::Never => RepoColumn::Never,
        }
    }
}

fn main() -> Result<()> {
    let mut cli = Cli::parse_from(rewrite_list_alias(std::env::args_os().collect()));
    move_trailing_path(&mut cli);
    // No mode and nowhere to draw (piped, captured, run by an agent): behave
    // like `--list` instead of starting a TUI nobody can see.
    if !cli.has_mode() && !std::io::stdout().is_terminal() {
        cli.list = true;
    }

    let loaded = config::load(cli.config.as_deref())?;
    for warning in &loaded.warnings {
        eprintln!("plans: {warning}");
    }
    let config = loaded.config;
    // Before anything parses a status: the journal's undo, the scan, filters.
    let (status_names, status_warning) = config.status_names();
    if let Some(warning) = status_warning {
        eprintln!("plans: {warning}");
    }
    plan::set_status_names(status_names);

    // Journal commands never touch the corpus, so they run before the scan.
    if let Some(count) = cli.history {
        return print_history(count);
    }
    if let Some(count) = cli.undo {
        return undo_command(count);
    }

    let roots = resolve_roots(&cli, &config);
    // The rescan path in the TUI has nowhere to thread this through, so it
    // lives in `scan` and every scan (initial and rescan) reads it.
    scan::set_exclude(config.exclude.clone().unwrap_or_default());
    if cli.scan_report {
        return print_scan_report(&roots);
    }
    let all = scan::find_plans(&roots);

    // Git is consulted when asked for, or whenever a git filter needs it.
    let git_filters = GitFilters {
        dirty: cli.dirty,
        untracked: cli.untracked,
        clean: cli.clean,
    };
    let git_index = (cli.git || config.git.unwrap_or(false) || git_filters.active())
        .then(|| git::GitIndex::build(&all));

    // Handoff modes take a selector and search the whole corpus, so they are
    // deliberately not affected by the filters.
    if let Some(selector) = cli.handoff.as_deref() {
        return print_handoff(&all, selector);
    }
    if let Some(selector) = cli.copy.as_deref() {
        return copy_handoff(&all, selector);
    }
    // Also selector-based, and it writes: it must see the whole corpus rather
    // than the current filter, and it must run before any mode output.
    if let Some(values) = cli.set_status.as_deref() {
        return set_status_command(&all, values, cli.status_note.as_deref(), cwd().as_deref());
    }
    // Also writes, and also runs before the display filters: it picks its own
    // candidates (UAT only) and honors --repo/--since but not --status.
    if cli.sweep.is_some() {
        return sweep_command(&all, &cli, &config);
    }

    let filters = filters_for(&cli, &config);
    let sort = cli
        .sort
        .map(Sort::from)
        .or(config.sort)
        .unwrap_or(Sort::Updated);
    let reverse = resolve_reverse(&cli, &config);
    let strip_slug_date = resolve_strip_slug_date(&cli, &config);
    let group_by = cli
        .group_by
        .map(GroupBy::from)
        .or(config.group_by)
        .unwrap_or(GroupBy::Status);

    let mut selected: Vec<&Plan> = all.iter().filter(|plan| filters.matches(plan)).collect();
    if git_filters.active()
        && let Some(index) = &git_index
    {
        selected.retain(|plan| git_filters.matches(index.status(plan)));
    }
    app::sort_indices_refs(&mut selected, sort, !reverse);
    if let Some(limit) = cli.limit {
        selected.truncate(limit);
    }

    if cli.json {
        return print_json(&selected, git_index.as_ref());
    }
    if cli.ndjson {
        return print_ndjson(&selected, git_index.as_ref());
    }
    if cli.paths {
        return print_paths(&selected);
    }
    if cli.count {
        return print_count(&selected);
    }
    if cli.dupes {
        return print_dupes(&selected);
    }
    if cli.lint {
        return lint_command(&selected, cli.fix, cli.lint_legacy);
    }
    if cli.list {
        return print_list(&all, &selected, &filters, &cli, group_by, strip_slug_date);
    }

    // TUI: hand it the whole corpus plus the starting view, so `a` can widen
    // the filter and `R` can rescan.
    ui::run(
        AppInit::new(all, filters, roots)
            .sort(sort, !reverse)
            .group_by(group_by)
            .date_format(
                cli.date_format
                    .map(DateFormat::from)
                    .or(config.date_format)
                    .unwrap_or_default(),
            )
            .repo_column(
                cli.repo_column
                    .map(RepoColumn::from)
                    .or(config.repo_column)
                    .unwrap_or_default(),
            )
            .strip_slug_date(strip_slug_date)
            .detail(resolve_detail(&cli, &config))
            .config_path(loaded.path.clone())
            .stale_days(resolve_stale_marker(&cli, &config))
            .hide_duplicates(cli.canonical_only || config.hide_duplicates.unwrap_or(false))
            .hide_worktree_copies(resolve_hide_worktree_dupes(&cli, &config))
            .git(git_index)
            .git_filters(git_filters)
            .mouse(resolve_mouse(&cli, &config)),
    )
}

/// `--status` wins, then the config's `status`, then a per-mode default: the
/// machine modes dump everything, `--list` shows live work, the TUI includes
/// UNKNOWN. `--stale` supplies its own default (TODO/WIP/UAT) unless a status
/// flag or config key is already in play, so `--stale --status all` really does
/// show every status.
fn filters_for(cli: &Cli, config: &Config) -> Filters {
    let (config_statuses, status_warning) = config.statuses();
    if let Some(warning) = status_warning {
        eprintln!("plans: {warning}");
    }

    let stale_days = resolve_stale_days(cli, config);
    let statuses = match &cli.status {
        Some(spec) => app::parse_statuses(spec).unwrap_or_else(|err| {
            eprintln!("plans: {err}");
            std::process::exit(2);
        }),
        None => match config_statuses {
            Some(list) => Some(list.into_iter().collect()),
            None if stale_days.is_some() => Some(
                [Status::Todo, Status::Wip, Status::Uat]
                    .into_iter()
                    .collect(),
            ),
            None if cli.list => Filters::live_for_list().statuses,
            None if cli.json || cli.ndjson || cli.paths || cli.count || cli.dupes || cli.lint => {
                None
            }
            None => Filters::live().statuses,
        },
    };

    let since = cli
        .since
        .as_deref()
        .map(parse_date)
        .transpose()
        .unwrap_or_else(|err| {
            eprintln!("plans: {err}");
            std::process::exit(2);
        });

    Filters {
        statuses,
        repo: cli.repo.clone(),
        since,
        has_handoff: cli.has_handoff,
        stale_days,
        canonical_only: cli.canonical_only,
        hide_worktree_copies: resolve_hide_worktree_dupes(cli, config),
    }
}

/// The `--stale` age cutoff, or `None` when the flag was not given. A bare
/// `--stale` uses the config key, then 14. A value of `0` disables the filter.
fn resolve_stale_days(cli: &Cli, config: &Config) -> Option<i64> {
    match cli.stale {
        None => None,
        Some(None) => Some(config.stale_days.unwrap_or(14).max(0)),
        Some(Some(days)) => Some(days.max(0)),
    }
}

/// The TUI's red-marker threshold. `--stale DAYS` overrides it for the run;
/// otherwise the config key, then 14. `0` disables the marker.
fn resolve_stale_marker(cli: &Cli, config: &Config) -> i64 {
    match cli.stale {
        Some(Some(days)) => days.max(0),
        _ => config.stale_days.unwrap_or(14).max(0),
    }
}

fn resolve_roots(cli: &Cli, config: &Config) -> Vec<PathBuf> {
    if cli.here {
        return vec![repo::git_root_or_cwd()];
    }
    if let Some(path) = &cli.path {
        return vec![path.clone()];
    }
    let configured = config.roots();
    if !configured.is_empty() {
        return configured;
    }
    vec![scan::default_root()]
}

fn resolve_reverse(cli: &Cli, config: &Config) -> bool {
    if cli.no_reverse {
        false
    } else if cli.reverse {
        true
    } else {
        config.reverse.unwrap_or(false)
    }
}

/// Displayed slugs keep their date prefix unless the config or a flag strips it.
fn resolve_strip_slug_date(cli: &Cli, config: &Config) -> bool {
    if cli.no_strip_slug_date {
        false
    } else if cli.strip_slug_date {
        true
    } else {
        config.strip_slug_date.unwrap_or(false)
    }
}

/// Mouse reporting is on unless the config or a flag says otherwise.
fn resolve_mouse(cli: &Cli, config: &Config) -> bool {
    if cli.mouse {
        true
    } else if cli.no_mouse {
        false
    } else {
        config.mouse.unwrap_or(true)
    }
}

/// Worktree copies are hidden unless `--worktrees` or the config says show.
/// `--no-worktrees` beats the config. `--dupes` shows them: listing copies is
/// its whole job.
fn resolve_hide_worktree_dupes(cli: &Cli, config: &Config) -> bool {
    if cli.show_worktrees {
        false
    } else if cli.no_worktrees {
        true
    } else if cli.dupes {
        false
    } else {
        config.hide_worktree_dupes.unwrap_or(true)
    }
}

/// `None` means "let the width decide".
fn resolve_detail(cli: &Cli, config: &Config) -> Option<bool> {
    if cli.detail {
        Some(true)
    } else if cli.no_detail {
        Some(false)
    } else {
        config.detail
    }
}

#[derive(Serialize)]
struct PlanJson<'a> {
    path: String,
    repo_root: String,
    repo_name: &'a str,
    rel_path: &'a str,
    slug: &'a str,
    title: &'a str,
    /// Human label; one-off values keep their own name (`READY`, `AUDIT`).
    status: &'a str,
    /// Stable machine key (`todo`, `wip`, `uat`, `done`, `dropped`,
    /// `unknown`, `other`).
    status_key: &'static str,
    /// Exactly what the frontmatter said, e.g. `#UAT`, or the body
    /// `**Status:**` text when the status was inferred.
    status_raw: Option<&'a str>,
    /// `true` when the status came from a body `**Status:**` line or a
    /// filename prefix instead of frontmatter.
    status_inferred: bool,
    date_created: Option<String>,
    date_updated: Option<String>,
    /// Days since `date_updated`, `null` when the plan has no date at all.
    age_days: Option<i64>,
    /// BLAKE3 of the file bytes, hex. Identical files share it.
    content_hash: &'a str,
    /// The canonical copy's absolute path, or `null` when this *is* the
    /// canonical copy (or the file has no twin). A worktree copy points at its
    /// main-checkout twin even when the bytes differ.
    duplicate_of: Option<String>,
    /// `true` when the file lives in a linked git worktree checkout rather
    /// than the main checkout.
    worktree: bool,
    /// `clean`, `modified`, `untracked` or `unknown`, or `null` when git was
    /// never consulted.
    git_status: Option<&'static str>,
    tags: &'a [String],
    owner: Option<&'a str>,
    has_handoff: bool,
    has_frontmatter: bool,
}

fn json_rows<'a>(plans: &[&'a Plan], git: Option<&git::GitIndex>) -> Vec<PlanJson<'a>> {
    let today = Local::now().date_naive();
    plans
        .iter()
        .map(|plan| PlanJson {
            path: plan.path.to_string_lossy().into_owned(),
            repo_root: plan.repo_root.to_string_lossy().into_owned(),
            repo_name: &plan.repo_name,
            rel_path: &plan.rel_path,
            slug: &plan.slug,
            title: &plan.title,
            status: plan.status.label(),
            status_key: plan.status.key(),
            status_raw: plan.status_raw.as_deref(),
            status_inferred: plan.status_inferred,
            date_created: plan.date_created.map(|d| d.format("%Y-%m-%d").to_string()),
            date_updated: plan.date_updated.map(|d| d.format("%Y-%m-%d").to_string()),
            age_days: plan.age_days(today),
            content_hash: &plan.content_hash,
            duplicate_of: plan
                .duplicate_of
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            worktree: plan.in_worktree,
            git_status: git.map(|index| index.status(plan).label()),
            tags: &plan.tags,
            owner: plan.owner.as_deref(),
            has_handoff: plan.has_handoff,
            has_frontmatter: plan.has_frontmatter,
        })
        .collect()
}

fn print_json(plans: &[&Plan], git: Option<&git::GitIndex>) -> Result<()> {
    emit(&format!(
        "{}\n",
        serde_json::to_string_pretty(&json_rows(plans, git))?
    ));
    Ok(())
}

fn print_ndjson(plans: &[&Plan], git: Option<&git::GitIndex>) -> Result<()> {
    let mut out = String::new();
    for row in json_rows(plans, git) {
        out.push_str(&serde_json::to_string(&row)?);
        out.push('\n');
    }
    emit(&out);
    Ok(())
}

fn print_paths(plans: &[&Plan]) -> Result<()> {
    let mut out = String::new();
    for plan in plans {
        out.push_str(&plan.path.to_string_lossy());
        out.push('\n');
    }
    emit(&out);
    Ok(())
}

fn print_count(plans: &[&Plan]) -> Result<()> {
    emit(&format!("{}\n", plans.len()));
    Ok(())
}

/// `--scan-report`: what discovery found and why. The review surface for the
/// broader tiers; run it once, add `exclude` entries for anything that is not
/// actually a plan.
fn print_scan_report(roots: &[PathBuf]) -> Result<()> {
    let started = std::time::Instant::now();
    let scan = scan::find_plans_with_reasons(roots);
    let elapsed = started.elapsed();

    let mut dirs = 0usize;
    let mut dated = 0usize;
    let mut frontmatter = 0usize;
    for plan in &scan.plans {
        match scan.reasons.get(&plan.path) {
            Some(scan::MatchReason::PlansDir) => dirs += 1,
            Some(scan::MatchReason::DatedName) => dated += 1,
            Some(scan::MatchReason::Frontmatter) => frontmatter += 1,
            None => {}
        }
    }

    let noun = if roots.len() == 1 { "root" } else { "roots" };
    let mut out = format!(
        "scanned {} {noun} in {:.2}s: {} plans (dir {dirs}, dated {dated}, frontmatter {frontmatter})\n",
        roots.len(),
        elapsed.as_secs_f64(),
        scan.plans.len(),
    );

    // The whole point of the report: what the old, directory-only rule missed.
    // "Old rule" is the exact-name predicate, so a plan under `docs/planning/`
    // counts as new even though its match reason is the directory tier.
    let mut fresh: Vec<&Plan> = scan
        .plans
        .iter()
        .filter(|plan| !scan::under_exact_plans_dir(&plan.path))
        .collect();
    fresh.sort_by(|a, b| {
        a.repo_name
            .cmp(&b.repo_name)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    out.push_str(&format!(
        "\nnew since directory-only matching ({}):\n",
        fresh.len()
    ));
    let repo_width = fresh
        .iter()
        .map(|plan| plan.repo_name.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(8, 32);
    let path_width = fresh
        .iter()
        .map(|plan| plan.rel_path.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(8, 64);
    for plan in &fresh {
        let reason = scan
            .reasons
            .get(&plan.path)
            .map(|reason| reason.label())
            .unwrap_or("?");
        out.push_str(&format!(
            "  {:<repo_width$}  {:<path_width$}  [{reason}]\n",
            truncate(&plan.repo_name, repo_width),
            truncate(&plan.rel_path, path_width),
        ));
    }

    out.push_str(&format!(
        "\nskipped by exclude ({}):\n",
        scan.excluded.len()
    ));
    for path in &scan.excluded {
        out.push_str(&format!("  {}\n", relative_to_roots(path, roots)));
    }

    emit(&out);
    Ok(())
}

/// Shorten to `width` characters, marking the cut with an ellipsis.
fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Strip the longest scan root prefix, so the report shows repo-relative paths.
fn relative_to_roots(path: &Path, roots: &[PathBuf]) -> String {
    roots
        .iter()
        .filter_map(|root| path.strip_prefix(root).ok())
        .min_by_key(|rel| rel.as_os_str().len())
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// `--dupes`: group the filtered plans by content hash and print every group
/// with more than one member, the canonical path first and its copies indented.
/// Byte-identical only; near-duplicates are a different problem.
fn print_dupes(plans: &[&Plan]) -> Result<()> {
    let mut groups: BTreeMap<&str, Vec<&Plan>> = BTreeMap::new();
    for plan in plans {
        groups
            .entry(plan.content_hash.as_str())
            .or_default()
            .push(plan);
    }

    let mut duplicates: Vec<Vec<&Plan>> = groups
        .into_values()
        .filter(|group| group.len() > 1)
        .collect();
    duplicates.sort_by(|a, b| canonical_of(a).path.cmp(&canonical_of(b).path));

    let mut out = String::new();
    for group in &duplicates {
        let canonical = canonical_of(group);
        out.push_str(&format!(
            "{}  ({} copies)\n",
            canonical.path.display(),
            group.len()
        ));
        for plan in group {
            if plan.path != canonical.path {
                out.push_str(&format!("    {}\n", plan.path.display()));
            }
        }
    }
    if duplicates.is_empty() {
        out.push_str("(no duplicate plans)\n");
    }
    emit(&out);
    Ok(())
}

/// The canonical member of a duplicate group, or the first plan when none is
/// marked (e.g. a hand-built corpus in a test).
fn canonical_of<'a>(group: &[&'a Plan]) -> &'a Plan {
    group
        .iter()
        .find(|plan| plan.is_canonical())
        .copied()
        .unwrap_or(group[0])
}

/// Write to stdout without panicking on a closed pipe
/// (`plans --list | head` is a normal thing to do).
fn emit(text: &str) {
    use std::io::Write;
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

fn print_list(
    all: &[Plan],
    selected: &[&Plan],
    filters: &Filters,
    cli: &Cli,
    group_by: GroupBy,
    strip_slug_date: bool,
) -> Result<()> {
    let mut out = String::new();
    let width = selected
        .iter()
        .map(|plan| plan.repo_name.len())
        .max()
        .unwrap_or(0)
        .min(30);

    if group_by == GroupBy::None {
        for plan in selected {
            out.push_str(&format!(
                "  {:width$}  {}\n",
                plan.repo_name,
                display_slug(plan, strip_slug_date)
            ));
        }
    } else {
        let mut groups: Vec<(String, String, Vec<&Plan>)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for plan in selected {
            let (key, label) = app::group_for(plan, group_by);
            let slot = *index.entry(key.clone()).or_insert_with(|| {
                groups.push((key.clone(), label, Vec::new()));
                groups.len() - 1
            });
            groups[slot].2.push(plan);
        }
        groups.sort_by(|a, b| match group_by {
            // Newest week first, matching the TUI.
            GroupBy::Date => b.0.cmp(&a.0),
            _ => a.0.cmp(&b.0),
        });

        for (_, label, plans) in &groups {
            out.push_str(&format!("{label} ({})\n", plans.len()));
            for plan in plans {
                out.push_str(&format!(
                    "  {:width$}  {}\n",
                    plan.repo_name,
                    display_slug(plan, strip_slug_date)
                ));
            }
        }
    }

    if selected.is_empty() {
        out.push_str("(no plans match)\n");
    }

    if !cli.no_footer
        && let Some(footer) = hidden_footer(all, filters)
    {
        out.push_str(&footer);
        out.push('\n');
    }
    emit(&out);
    Ok(())
}

/// The slug to print in `--list`, with or without its date prefix.
fn display_slug(plan: &Plan, strip_slug_date: bool) -> &str {
    if strip_slug_date {
        plan.slug_without_date()
    } else {
        plan.slug.as_str()
    }
}

/// `(hiding 174 DONE / 3 DROPPED; pass --status all)`.
fn hidden_footer(all: &[Plan], filters: &Filters) -> Option<String> {
    let statuses = filters.statuses.as_ref()?;
    let mut counts: BTreeMap<u8, (String, usize)> = BTreeMap::new();
    for plan in all {
        if statuses.contains(&plan.status) {
            continue;
        }
        let entry = counts
            .entry(plan.status.rank())
            .or_insert_with(|| (plan.status.label().to_string(), 0));
        entry.1 += 1;
    }
    if counts.is_empty() {
        return None;
    }
    let parts: Vec<String> = counts
        .values()
        .map(|(label, n)| format!("{n} {label}"))
        .collect();
    Some(format!("(hiding {}; pass --status all)", parts.join(" / ")))
}

/// The prompt `--handoff` and `--copy` share: the plan's own block, or a
/// synthesized one when it never wrote any.
fn prompt_for(all: &[Plan], selector: &str) -> Result<(String, bool)> {
    let plan = find_plan(all, selector, cwd().as_deref())?;
    match plan.handoff_prompt() {
        Some(prompt) => Ok((prompt, false)),
        None => Ok((plan.synthesized_handoff(), true)),
    }
}

fn print_handoff(all: &[Plan], selector: &str) -> Result<()> {
    let (prompt, synthesized) = prompt_for(all, selector)?;
    let mut out = prompt;
    if !out.ends_with('\n') {
        out.push('\n');
    }
    emit(&out);
    if synthesized {
        eprintln!("plans: no Handoff Prompt in {selector}; synthesized one (nothing copied)");
    }
    Ok(())
}

fn copy_handoff(all: &[Plan], selector: &str) -> Result<()> {
    let (prompt, synthesized) = prompt_for(all, selector)?;
    let mut out = prompt.clone();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    emit(&out);
    if synthesized {
        eprintln!("plans: no Handoff Prompt in {selector}; synthesized one");
    }
    if !clipboard::copy(&prompt) {
        eprintln!("plans: pbcopy unavailable; prompt printed to stdout only");
    }
    Ok(())
}

/// The five statuses a user may set, and nothing else. UNKNOWN is a scanner
/// verdict for a plan with no frontmatter, not something to write by hand.
fn settable_status(name: &str) -> Result<Status> {
    match Status::named(name) {
        Some(status) if !matches!(status, Status::Unknown) => Ok(status),
        _ => bail!(
            "unknown status `{name}`; use one of {}",
            Status::lifecycle_labels()
        ),
    }
}

/// `--set-status <SLUG|PATH>... <STATUS>`: the command that writes. The
/// splice itself is `plan::set_status_in_file`, the same path the TUI's `S`/`D`
/// use, so the two front ends cannot disagree about what gets rewritten.
///
/// Every selector resolves before anything is written, so one typo in a list
/// of five changes nothing. All the writes share one journal batch.
fn set_status_command(
    all: &[Plan],
    values: &[String],
    note: Option<&str>,
    cwd: Option<&Path>,
) -> Result<()> {
    let Some((status_name, selectors)) = values.split_last() else {
        bail!("--set-status needs a plan (slug or path) and a status");
    };
    if selectors.is_empty() {
        bail!("--set-status needs a plan (slug or path) and a status");
    }
    let target = settable_status(status_name)?;

    let mut targets: Vec<&Plan> = Vec::new();
    let mut unresolved: Vec<String> = Vec::new();
    for selector in selectors {
        match find_plan(all, selector, cwd) {
            Ok(plan) if !targets.iter().any(|t| t.path == plan.path) => targets.push(plan),
            Ok(_) => {}
            Err(err) => unresolved.push(err.to_string()),
        }
    }
    match unresolved.len() {
        0 => {}
        1 if selectors.len() == 1 => bail!("{}", unresolved[0]),
        _ => bail!("nothing written:\n{}", unresolved.join("\n")),
    }

    let today = Local::now().date_naive();
    let batch = journal::new_batch();
    let mut entries: Vec<journal::Entry> = Vec::new();
    let mut out = String::new();
    let mut failed: Vec<String> = Vec::new();
    for plan in &targets {
        // The entry has to describe the file *before* the edit.
        let entry = journal::Entry::from_write(&batch, plan, &target, today, "cli");
        match crate::plan::set_status_with_note_in_file(&plan.path, &target, today, note) {
            Ok(true) => {
                out.push_str(&format!(
                    "{}: {} -> {}\n",
                    plan.rel_path,
                    plan.status.label(),
                    target.label()
                ));
                entries.push(entry);
            }
            Ok(false) => {
                out.push_str(&format!(
                    "{} is already {}\n",
                    plan.rel_path,
                    target.label()
                ));
            }
            Err(err) => failed.push(format!("{}: {err:#}", plan.rel_path)),
        }
    }
    if !entries.is_empty()
        && let Some(path) = journal::default_path()
        && let Err(err) = journal::append(&path, &entries)
    {
        eprintln!("plans: status written but journal not updated: {err}");
    }
    emit(&out);
    match failed.len() {
        0 => Ok(()),
        1 if targets.len() == 1 => bail!("{}", failed[0]),
        n => bail!(
            "{n} of {} plans not updated:\n{}",
            targets.len(),
            failed.join("\n")
        ),
    }
}

/// The `--sweep` age cutoff: its own value, then the config key, then 14.
fn resolve_sweep_days(cli: &Cli, config: &Config) -> i64 {
    match cli.sweep {
        Some(Some(days)) => days.max(0),
        _ => config.stale_days.unwrap_or(14).max(0),
    }
}

/// `--sweep [DAYS] [--apply]`: close stale UAT plans as DONE with the mirror
/// note `(UAT by silence, <today>)`. Dry-run prints the candidates; --apply
/// writes them all under one journal batch, so one `--undo` reverts the sweep.
fn sweep_command(all: &[Plan], cli: &Cli, config: &Config) -> Result<()> {
    let days = resolve_sweep_days(cli, config);
    let today = Local::now().date_naive();

    // The usual filters minus --status: a sweep only ever touches UAT, and it
    // never writes into a worktree copy or a non-canonical duplicate.
    let mut filters = filters_for(cli, config);
    filters.statuses = Some([Status::Uat].into_iter().collect());
    filters.stale_days = Some(days);
    filters.canonical_only = true;
    filters.hide_worktree_copies = true;

    let mut skipped = 0usize;
    for plan in all {
        if plan.status == Status::Uat
            && plan.age_days(today).is_some_and(|age| age >= days)
            && (!plan.has_frontmatter || !plan.is_canonical() || plan.is_worktree_copy())
        {
            skipped += 1;
        }
    }

    let candidates: Vec<&Plan> = all
        .iter()
        .filter(|plan| plan.has_frontmatter && filters.matches_on(plan, today))
        .collect();

    let uat = Status::Uat.label();
    let note = format!("{uat} by silence, {today}");
    let mut out = String::new();

    if !cli.apply {
        for plan in &candidates {
            out.push_str(&format!(
                "would close {:<12} {}  ({uat}, {}d)\n",
                plan.repo_name,
                plan.rel_path,
                plan.age_days(today).unwrap_or_default()
            ));
        }
        out.push_str(&format!(
            "{} plans; re-run with --apply\n",
            candidates.len()
        ));
        if skipped > 0 {
            out.push_str(&format!(
                "{skipped} skipped (no frontmatter, worktree copy or duplicate)\n"
            ));
        }
        emit(&out);
        return Ok(());
    }

    let batch = journal::new_batch();
    let mut entries: Vec<journal::Entry> = Vec::new();
    let mut closed = 0usize;
    for plan in &candidates {
        let entry = journal::Entry::from_write(&batch, plan, &Status::Done, today, "sweep");
        match crate::plan::set_status_with_note_in_file(
            &plan.path,
            &Status::Done,
            today,
            Some(&note),
        ) {
            Ok(true) => {
                entries.push(entry);
                closed += 1;
            }
            Ok(false) => {}
            Err(err) => eprintln!("plans: {}: {err}", plan.rel_path),
        }
    }
    if let Some(path) = journal::default_path()
        && let Err(err) = journal::append(&path, &entries)
    {
        eprintln!("plans: plans closed but journal not updated: {err}");
    }
    out.push_str(&format!("closed {closed} plans (plans --undo reverts)\n"));
    if skipped > 0 {
        out.push_str(&format!(
            "{skipped} skipped (no frontmatter, worktree copy or duplicate)\n"
        ));
    }
    emit(&out);
    Ok(())
}

/// Findings that only legacy plans produce: no YAML frontmatter, or a
/// `TODO-`/`WIP-`/… status prefix in the filename. Hidden unless
/// `--lint-legacy`.
fn is_legacy_issue(code: &str) -> bool {
    matches!(code, "no-frontmatter" | "prefix-filename")
}

/// `--lint [--fix]`: one line per finding, grouped by repo. Exit 1 when a
/// non-warning problem remains.
fn lint_command(plans: &[&Plan], fix: bool, legacy: bool) -> Result<()> {
    let today = Local::now().date_naive();
    let batch = journal::new_batch();
    let mut entries: Vec<journal::Entry> = Vec::new();
    let mut groups: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    let mut problems = 0usize;
    let mut hidden_legacy = 0usize;

    for plan in plans {
        let apply = fix;
        let mut fixed_lines: Vec<String> = Vec::new();
        if apply {
            // Describe the file before the write, for --undo.
            let entry = journal::Entry::from_write(&batch, plan, &plan.status, today, "lint");
            match lint::fix_file(&plan.rel_path, &plan.slug, &plan.path, &plan.status) {
                Ok(fixed) if !fixed.is_empty() => {
                    for issue in &fixed {
                        fixed_lines.push(format!(
                            "{}:{}: {} fixed: {}",
                            issue.rel_path, issue.line, issue.code, issue.message
                        ));
                    }
                    entries.push(entry);
                }
                Ok(_) => {}
                Err(err) => eprintln!("plans: {}: {err}", plan.rel_path),
            }
        }

        let content = match std::fs::read_to_string(&plan.path) {
            Ok(content) => content,
            Err(err) => {
                eprintln!("plans: {}: {err}", plan.rel_path);
                continue;
            }
        };
        let lines = groups.entry(plan.repo_root.clone()).or_default();
        lines.extend(fixed_lines);
        for issue in lint::check(&plan.rel_path, &plan.slug, &content) {
            if !legacy && is_legacy_issue(issue.code) {
                hidden_legacy += 1;
                continue;
            }
            if !issue.warning {
                problems += 1;
            }
            lines.push(format!(
                "{}:{}: {} {}{}",
                issue.rel_path,
                issue.line,
                issue.code,
                issue.message,
                if issue.warning { " (warning)" } else { "" }
            ));
        }
    }

    let mut out = String::new();
    for (repo, lines) in &groups {
        if lines.is_empty() {
            continue;
        }
        out.push_str(&format!("{}:\n", repo.display()));
        for line in lines {
            out.push_str(&format!("  {line}\n"));
        }
    }
    if out.is_empty() && hidden_legacy == 0 {
        out.push_str("(no lint problems)\n");
    }
    if hidden_legacy > 0 {
        out.push_str(&format!(
            "({hidden_legacy} legacy findings hidden; --lint-legacy to show)\n"
        ));
    }
    emit(&out);

    if !entries.is_empty() {
        if let Some(path) = journal::default_path() {
            if let Err(err) = journal::append(&path, &entries) {
                eprintln!("plans: fixes written but journal not updated: {err}");
            }
        }
    }
    if problems > 0 {
        std::process::exit(1);
    }
    Ok(())
}

/// `--history [N]`: the last N journal entries, oldest first.
fn print_history(count: usize) -> Result<()> {
    let Some(path) = journal::default_path() else {
        bail!("no home directory to find the status journal");
    };
    let entries = journal::read_all(&path)?;
    let mut out = String::new();
    if entries.is_empty() {
        out.push_str("(status journal is empty)\n");
    } else {
        let start = entries.len().saturating_sub(count.max(1));
        for entry in &entries[start..] {
            out.push_str(&format!(
                "{}  {:<4} {} → {}  {}\n",
                friendly_time(&entry.at),
                entry.source,
                entry.from_status,
                entry.to_status,
                entry.rel_path
            ));
        }
    }
    emit(&out);
    Ok(())
}

/// `--undo [N]`: restore the previous status and date for the N most recent
/// batches.
fn undo_command(count: usize) -> Result<()> {
    let Some(path) = journal::default_path() else {
        bail!("no home directory to find the status journal");
    };
    let report = journal::revert_batches(&path, count.max(1))?;
    let mut out = if report.files == 0 && report.errors.is_empty() {
        "nothing to undo\n".to_string()
    } else {
        format!(
            "undid {} status change(s) across {} batch(es)\n",
            report.files, report.batches
        )
    };
    for error in &report.errors {
        out.push_str(&format!("  failed: {error}\n"));
    }
    emit(&out);
    Ok(())
}

/// RFC3339 to `2026-09-15 12:30`; the raw string if it cannot be parsed.
fn friendly_time(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|at| at.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|_| raw.to_string())
}

/// The working directory, canonicalized so it compares with the scanner's
/// canonical repo roots. `None` when it cannot be read.
fn cwd() -> Option<PathBuf> {
    let dir = std::env::current_dir().ok()?;
    Some(dir.canonicalize().unwrap_or(dir))
}

/// Resolve a slug, a repo-relative path, an absolute path or a trailing path
/// fragment to exactly one plan.
///
/// Two fallbacks, because agents hit both constantly: a slug without its
/// `YYYY-MM-DD-` prefix (or with `.md`) matches when nothing matches
/// exactly, and when several plans match, the one in the repo containing
/// `cwd` wins (the innermost repo, for nested ones).
fn find_plan<'a>(all: &'a [Plan], selector: &str, cwd: Option<&Path>) -> Result<&'a Plan> {
    let mut matches: Vec<&Plan> = all
        .iter()
        .filter(|plan| {
            plan.slug == selector
                || plan.rel_path == selector
                || plan.path.to_string_lossy() == selector
                || plan.path.to_string_lossy().ends_with(selector)
        })
        .collect();
    if matches.is_empty() {
        let bare = selector.strip_suffix(".md").unwrap_or(selector);
        matches = all
            .iter()
            .filter(|plan| plan.slug == bare || crate::plan::strip_date_prefix(&plan.slug) == bare)
            .collect();
    }
    if matches.len() > 1
        && let Some(cwd) = cwd
    {
        let depth = |plan: &Plan| plan.repo_root.components().count();
        let deepest = matches
            .iter()
            .filter(|plan| cwd.starts_with(&plan.repo_root))
            .map(|plan| depth(plan))
            .max();
        if let Some(deepest) = deepest {
            let here: Vec<&Plan> = matches
                .iter()
                .copied()
                .filter(|plan| cwd.starts_with(&plan.repo_root) && depth(plan) == deepest)
                .collect();
            if here.len() == 1 {
                matches = here;
            }
        }
    }

    match matches.len() {
        0 => bail!("no plan matches `{selector}`"),
        1 => Ok(matches[0]),
        _ => {
            let list = matches
                .iter()
                .map(|p| format!("  {} ({})", p.rel_path, p.repo_name))
                .collect::<Vec<_>>()
                .join("\n");
            bail!("`{selector}` matches {} plans:\n{list}", matches.len())
        }
    }
}

/// `plans list` / `plans ls` mean `plans --list`: agents type it as a
/// subcommand, and clap would otherwise take `list` as the PATH to scan. Only
/// the first argument, and only when no `list`/`ls` directory exists here.
fn rewrite_list_alias(mut args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    if let Some(first) = args.get(1)
        && (first == "list" || first == "ls")
        && !Path::new(first).exists()
    {
        args[1] = "--list".into();
    }
    args
}

/// `--set-status` takes any number of plans before the status, so a PATH
/// written after it (`--set-status a done ~/src`) lands in its values. When
/// the last value is a directory and the one before it is a status, move the
/// directory back to PATH.
fn move_trailing_path(cli: &mut Cli) {
    let Some(values) = cli.set_status.as_mut() else {
        return;
    };
    if values.len() < 3 || cli.path.is_some() || cli.here {
        return;
    }
    let last = &values[values.len() - 1];
    let status = &values[values.len() - 2];
    if Status::named(last).is_none() && Status::named(status).is_some() && Path::new(last).is_dir()
    {
        cli.path = values.pop().map(PathBuf::from);
    }
}

fn parse_date(raw: &str) -> Result<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d")
        .with_context(|| format!("expected a YYYY-MM-DD date, got `{raw}`"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn has_mode_is_false_only_for_the_tui() {
        assert!(!Cli::try_parse_from(["plans"]).unwrap().has_mode());
        assert!(
            !Cli::try_parse_from(["plans", "--here", "--status", "all"])
                .unwrap()
                .has_mode()
        );
        for flag in [
            "--list",
            "--json",
            "--ndjson",
            "--paths",
            "--count",
            "--dupes",
            "--lint",
            "--scan-report",
            "--history",
            "--undo",
        ] {
            assert!(
                Cli::try_parse_from(["plans", flag]).unwrap().has_mode(),
                "{flag}"
            );
        }
        assert!(
            Cli::try_parse_from(["plans", "--handoff", "x"])
                .unwrap()
                .has_mode()
        );
        assert!(
            Cli::try_parse_from(["plans", "--set-status", "x", "done"])
                .unwrap()
                .has_mode()
        );
    }

    #[test]
    fn stale_is_optional_valued() {
        let absent = Cli::try_parse_from(["plans"]).unwrap();
        assert_eq!(absent.stale, None);

        let bare = Cli::try_parse_from(["plans", "--stale"]).unwrap();
        assert_eq!(bare.stale, Some(None));

        let valued = Cli::try_parse_from(["plans", "--stale", "30"]).unwrap();
        assert_eq!(valued.stale, Some(Some(30)));
    }

    use crate::app::tests::plan;

    fn statuses(set: &[Status]) -> Option<std::collections::HashSet<Status>> {
        Some(set.iter().cloned().collect())
    }

    #[test]
    fn json_rows_field_names_are_stable() {
        let mut p = plan("a-widget", Status::Wip, "dotfiles", "2026-11-19", "Widget");
        p.rel_path = "docs/plans/a-widget.md".to_string();
        p.has_handoff = true;

        let value = serde_json::to_value(json_rows(&[&p], None)).unwrap();
        let row = value[0].as_object().unwrap();
        let keys: std::collections::BTreeSet<&str> = row.keys().map(String::as_str).collect();
        let expected: std::collections::BTreeSet<&str> = [
            "path",
            "repo_root",
            "repo_name",
            "rel_path",
            "slug",
            "title",
            "status",
            "status_key",
            "status_raw",
            "status_inferred",
            "date_created",
            "date_updated",
            "age_days",
            "content_hash",
            "duplicate_of",
            "worktree",
            "git_status",
            "tags",
            "owner",
            "has_handoff",
            "has_frontmatter",
        ]
        .into_iter()
        .collect();
        assert_eq!(keys, expected);

        assert_eq!(row["status_key"], "wip");
        assert_eq!(row["has_handoff"], true);
        assert!(row["git_status"].is_null());
        assert_eq!(row["date_updated"], "2026-11-19");
        assert_eq!(row["rel_path"], "docs/plans/a-widget.md");
    }

    #[test]
    fn find_plan_resolves_slug_path_and_fragment() {
        let a = plan("a-widget", Status::Wip, "dotfiles", "2026-11-19", "Widget");
        let b = plan("b-other", Status::Done, "scratch", "2026-11-18", "Other");
        let all = vec![a, b];

        assert_eq!(find_plan(&all, "a-widget", None).unwrap().slug, "a-widget");
        assert_eq!(
            find_plan(&all, "docs/plans/b-other.md", None)
                .unwrap()
                .repo_name,
            "scratch"
        );
        // A trailing fragment of the absolute path finds the same plan.
        let fragment = format!("{}/a-widget.md", "dotfiles");
        assert_eq!(find_plan(&all, &fragment, None).unwrap().slug, "a-widget");
    }

    #[test]
    fn find_plan_rejects_missing_and_ambiguous() {
        let all = vec![
            plan("same", Status::Wip, "one", "2026-11-19", "One"),
            plan("same", Status::Done, "two", "2026-11-19", "Two"),
        ];
        let missing = find_plan(&all, "nope", None).unwrap_err().to_string();
        assert!(missing.contains("no plan matches"), "{missing}");

        let ambiguous = find_plan(&all, "same", None).unwrap_err().to_string();
        assert!(ambiguous.contains("matches 2 plans"), "{ambiguous}");
    }

    #[test]
    fn find_plan_accepts_a_slug_without_its_date() {
        let all = vec![
            plan(
                "2026-12-03-tvos-pip",
                Status::Uat,
                "tv",
                "2026-12-03",
                "PiP",
            ),
            plan("2026-12-01-other", Status::Wip, "tv", "2026-12-01", "Other"),
        ];
        for selector in ["tvos-pip", "tvos-pip.md", "2026-12-03-tvos-pip"] {
            assert_eq!(
                find_plan(&all, selector, None).unwrap().slug,
                "2026-12-03-tvos-pip",
                "{selector}"
            );
        }
    }

    #[test]
    fn exact_slug_beats_dateless_match() {
        let all = vec![
            plan("widget", Status::Wip, "a", "2026-12-01", "Exact"),
            plan("2026-12-01-widget", Status::Wip, "b", "2026-12-01", "Dated"),
        ];
        assert_eq!(find_plan(&all, "widget", None).unwrap().repo_name, "a");
    }

    #[test]
    fn ambiguity_resolves_to_the_innermost_repo_under_cwd() {
        let all = vec![
            plan("same", Status::Wip, "one", "2026-11-19", "One"),
            plan("same", Status::Wip, "two", "2026-11-19", "Two"),
            plan("same", Status::Wip, "two/inner", "2026-11-19", "Inner"),
        ];
        let cwd = Path::new("/tmp/two/src");
        assert_eq!(find_plan(&all, "same", Some(cwd)).unwrap().repo_name, "two");
        let cwd = Path::new("/tmp/two/inner/docs");
        assert_eq!(
            find_plan(&all, "same", Some(cwd)).unwrap().repo_name,
            "two/inner"
        );
        // Outside every matching repo: still ambiguous.
        let err = find_plan(&all, "same", Some(Path::new("/elsewhere"))).unwrap_err();
        assert!(err.to_string().contains("matches 3 plans"), "{err}");
    }

    #[test]
    fn list_alias_rewrites_only_the_first_argument() {
        let os = |v: &[&str]| v.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(
            rewrite_list_alias(os(&["plans", "list", "--here"])),
            os(&["plans", "--list", "--here"])
        );
        assert_eq!(
            rewrite_list_alias(os(&["plans", "ls"])),
            os(&["plans", "--list"])
        );
        assert_eq!(
            rewrite_list_alias(os(&["plans", "--handoff", "list"])),
            os(&["plans", "--handoff", "list"])
        );
    }

    #[test]
    fn set_status_trailing_directory_moves_back_to_path() {
        let dir = std::env::temp_dir();
        let dir = dir.to_str().unwrap();
        let mut cli = Cli::try_parse_from(["plans", "--set-status", "a", "done", dir]).unwrap();
        move_trailing_path(&mut cli);
        assert_eq!(cli.set_status.as_deref().unwrap(), ["a", "done"]);
        assert_eq!(cli.path.as_deref(), Some(Path::new(dir)));

        let mut cli = Cli::try_parse_from(["plans", "--set-status", "a", "b", "done"]).unwrap();
        move_trailing_path(&mut cli);
        assert_eq!(cli.set_status.as_deref().unwrap().len(), 3);
        assert!(cli.path.is_none());
    }

    #[test]
    fn hidden_footer_counts_hidden_statuses() {
        let all = vec![
            plan("a", Status::Done, "repo", "2026-11-01", "A"),
            plan("b", Status::Done, "repo", "2026-11-01", "B"),
            plan("c", Status::Dropped, "repo", "2026-11-01", "C"),
            plan("d", Status::Wip, "repo", "2026-11-01", "D"),
        ];
        let filters = Filters {
            statuses: statuses(&[Status::Todo, Status::Wip, Status::Uat]),
            ..Filters::default()
        };
        assert_eq!(
            hidden_footer(&all, &filters).as_deref(),
            Some("(hiding 2 DONE / 1 DROPPED; pass --status all)")
        );

        let everything = Filters::default();
        assert!(hidden_footer(&all, &everything).is_none());

        let only_live = Filters {
            statuses: statuses(&[Status::Done, Status::Dropped, Status::Wip]),
            ..Filters::default()
        };
        assert!(hidden_footer(&all, &only_live).is_none());
    }

    #[test]
    fn truncate_counts_chars_and_adds_ellipsis() {
        assert_eq!(truncate("abc", 5), "abc");
        assert_eq!(truncate("abcdef", 4), "abc…");
        let wide = truncate("héllo wörld", 6);
        assert_eq!(wide.chars().count(), 6);
        assert!(wide.ends_with('…'));
    }

    #[test]
    fn parse_date_accepts_iso_and_trims() {
        assert_eq!(
            parse_date(" 2026-11-19 ").unwrap(),
            chrono::NaiveDate::from_ymd_opt(2026, 11, 19).unwrap()
        );
        let err = parse_date("11/19/2026").unwrap_err().to_string();
        assert!(err.contains("YYYY-MM-DD"), "{err}");
    }

    #[test]
    fn friendly_time_formats_rfc3339_or_echoes() {
        assert_eq!(
            friendly_time("2026-11-19T10:30:00-06:00"),
            "2026-11-19 10:30"
        );
        assert_eq!(friendly_time("garbage"), "garbage");
    }

    #[test]
    fn relative_to_roots_strips_the_longest_root() {
        let roots = vec![PathBuf::from("/a"), PathBuf::from("/a/b")];
        assert_eq!(relative_to_roots(Path::new("/a/b/c.md"), &roots), "c.md");
        assert_eq!(
            relative_to_roots(Path::new("/elsewhere/c.md"), &roots),
            "/elsewhere/c.md"
        );
    }

    #[test]
    fn stale_resolution_precedence() {
        let config = Config::default();
        let cli = Cli::try_parse_from(["plans"]).unwrap();
        assert_eq!(resolve_stale_days(&cli, &config), None);

        let cli = Cli::try_parse_from(["plans", "--stale"]).unwrap();
        assert_eq!(resolve_stale_days(&cli, &config), Some(14));

        let cli = Cli::try_parse_from(["plans", "--stale", "3"]).unwrap();
        assert_eq!(resolve_stale_days(&cli, &config), Some(3));

        let config = Config {
            stale_days: Some(30),
            ..Config::default()
        };
        let cli = Cli::try_parse_from(["plans", "--stale"]).unwrap();
        assert_eq!(resolve_stale_days(&cli, &config), Some(30));

        let cli = Cli::try_parse_from(["plans"]).unwrap();
        assert_eq!(resolve_stale_marker(&cli, &config), 30);
    }

    #[test]
    fn filters_for_status_defaults_per_mode() {
        let config = Config::default();

        let json = Cli::try_parse_from(["plans", "--json"]).unwrap();
        assert_eq!(filters_for(&json, &config).statuses, None);

        let list = Cli::try_parse_from(["plans", "--list"]).unwrap();
        assert_eq!(
            filters_for(&list, &config).statuses,
            Filters::live_for_list().statuses
        );

        let all = Cli::try_parse_from(["plans", "--status", "all"]).unwrap();
        assert_eq!(
            filters_for(&all, &config).statuses,
            app::parse_statuses("all").unwrap()
        );
    }

    #[test]
    fn settable_status_accepts_only_the_five_real_states() {
        for (name, expected) in [
            ("todo", Status::Todo),
            ("WIP", Status::Wip),
            ("#UAT", Status::Uat),
            ("done", Status::Done),
            ("dropped", Status::Dropped),
        ] {
            assert_eq!(settable_status(name).unwrap(), expected);
        }
        // UNKNOWN is a scanner verdict for a plan with no frontmatter, and ALL
        // is a filter keyword: neither is a status to write.
        assert!(settable_status("unknown").is_err());
        assert!(settable_status("all").is_err());
        assert!(settable_status("ready").is_err());
    }
}
