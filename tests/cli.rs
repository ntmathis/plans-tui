//! End-to-end tests: run the real `plans` binary against a throwaway corpus.
//!
//! Every test points `HOME`, `PLANS_JOURNAL` and the scan root at a tempdir, so
//! nothing here reads the real config or writes the real status journal.

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use tempfile::TempDir;

const ALPHA: &str = "\
---
dateCreated: 2026-11-01
dateUpdated: 2026-11-01
tags: [plan]
owner: unassigned
status: WIP
---

# Alpha

**Status:** WIP | **Owner:** unassigned | **Updated:** 2026-11-01

## Handoff Prompt

```
do alpha
```
";

const BETA: &str = "\
---
dateCreated: 2026-11-02
dateUpdated: 2026-11-02
tags: [plan]
owner: unassigned
status: DONE
---

# Beta

**Status:** DONE | **Owner:** unassigned | **Updated:** 2026-11-02
";

/// A tempdir holding one repo, `demo`, with the alpha and beta plans.
fn fixture() -> TempDir {
    let tmp = TempDir::new().expect("tempdir");
    let repo = tmp.path().join("src/demo");
    std::fs::create_dir_all(repo.join(".git")).expect("git dir");
    let plans = repo.join("docs/plans");
    std::fs::create_dir_all(&plans).expect("plans dir");
    std::fs::write(plans.join("2026-11-01-alpha.md"), ALPHA).expect("alpha");
    std::fs::write(plans.join("2026-11-02-beta.md"), BETA).expect("beta");
    tmp
}

fn plans(tmp: &Path) -> Command {
    let mut cmd = Command::cargo_bin("plans").expect("binary");
    cmd.env("HOME", tmp)
        .env("PLANS_JOURNAL", tmp.join("journal.jsonl"))
        .env_remove("PLANS_CONFIG")
        .arg(tmp.join("src"));
    cmd
}

fn plan_file(tmp: &Path, name: &str) -> PathBuf {
    tmp.join("src/demo/docs/plans").join(name)
}

/// Slugs from `--json`, in the order the binary printed them.
fn slugs(tmp: &Path) -> Vec<String> {
    let output = plans(tmp).arg("--json").output().expect("run --json");
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).expect("json array");
    rows.iter()
        .map(|row| row["slug"].as_str().expect("slug").to_string())
        .collect()
}

#[test]
fn piped_with_no_mode_prints_the_list() {
    let tmp = fixture();
    let output = plans(tmp.path()).output().expect("run");
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("alpha"), "{stdout}");
    // DONE is hidden by the list default.
    assert!(!stdout.contains("beta"), "{stdout}");
    // No alternate screen escape: this was a plain dump, not a TUI.
    assert!(
        !output.stdout.windows(6).any(|w| w == b"\x1b[?1049"),
        "alternate screen escape in output"
    );
}

#[test]
fn json_lists_every_plan() {
    let tmp = fixture();
    let output = plans(tmp.path())
        .arg("--json")
        .output()
        .expect("run --json");
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).expect("json array");
    assert_eq!(rows.len(), 2);
    let slugs: Vec<&str> = rows
        .iter()
        .map(|row| row["slug"].as_str().expect("slug"))
        .collect();
    assert!(slugs.iter().any(|slug| slug.contains("alpha")), "{slugs:?}");
    assert!(slugs.iter().any(|slug| slug.contains("beta")), "{slugs:?}");
}

#[test]
fn handoff_prints_the_block() {
    let tmp = fixture();
    let alpha = slugs(tmp.path())
        .into_iter()
        .find(|slug| slug.contains("alpha"))
        .expect("alpha slug");
    let output = plans(tmp.path())
        .arg("--handoff")
        .arg(&alpha)
        .output()
        .expect("run --handoff");
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("do alpha"), "{stdout}");
}

#[test]
fn set_status_rewrites_frontmatter_and_mirror() {
    let tmp = fixture();
    let alpha = slugs(tmp.path())
        .into_iter()
        .find(|slug| slug.contains("alpha"))
        .expect("alpha slug");
    plans(tmp.path())
        .arg("--set-status")
        .arg(&alpha)
        .arg("uat")
        .assert()
        .success();

    let text = std::fs::read_to_string(plan_file(tmp.path(), "2026-11-01-alpha.md")).expect("read");
    assert!(text.contains("status: UAT"), "{text}");
    assert!(text.contains("**Status:** UAT"), "{text}");
    assert!(!text.contains("#UAT"), "{text}");
    let today = chrono::Local::now().date_naive().format("%Y-%m-%d");
    assert!(text.contains(&format!("dateUpdated: {today}")), "{text}");
}

#[test]
fn lint_fix_keeps_date_updated() {
    let tmp = fixture();
    let gamma = "\
---
dateCreated: 2026-01-05
dateUpdated: 2026-01-05
tags: [plan]
owner: unassigned
status: #WIP
---

# Gamma

**Status:** WIP | **Owner:** unassigned | **Updated:** 2026-01-05
";
    std::fs::write(plan_file(tmp.path(), "2026-01-05-gamma.md"), gamma).expect("gamma");

    plans(tmp.path())
        .arg("--lint")
        .arg("--fix")
        .assert()
        .success();

    let text = std::fs::read_to_string(plan_file(tmp.path(), "2026-01-05-gamma.md")).expect("read");
    assert!(text.contains("status: WIP"), "{text}");
    assert!(!text.contains("status: #WIP"), "{text}");
    assert!(text.contains("dateUpdated: 2026-01-05"), "{text}");
}

/// A UAT/WIP plan dated `days` ago, for the `--sweep` tests.
fn aged_plan(title: &str, status: &str, days: i64) -> String {
    let date = (chrono::Local::now().date_naive() - chrono::Duration::days(days))
        .format("%Y-%m-%d")
        .to_string();
    format!(
        "\
---
dateCreated: {date}
dateUpdated: {date}
tags: [plan]
owner: unassigned
status: {status}
---

# {title}

**Status:** {status} | **Owner:** unassigned | **Updated:** {date}
"
    )
}

/// One repo with a stale UAT plan, a fresh UAT plan and a stale WIP plan.
fn sweep_fixture() -> TempDir {
    let tmp = TempDir::new().expect("tempdir");
    let repo = tmp.path().join("src/demo");
    std::fs::create_dir_all(repo.join(".git")).expect("git dir");
    let plans = repo.join("docs/plans");
    std::fs::create_dir_all(&plans).expect("plans dir");
    std::fs::write(
        plans.join("2026-01-01-old-uat.md"),
        aged_plan("Old Uat", "UAT", 30),
    )
    .expect("old uat");
    std::fs::write(
        plans.join("2026-01-02-new-uat.md"),
        aged_plan("New Uat", "UAT", 2),
    )
    .expect("new uat");
    std::fs::write(
        plans.join("2026-01-03-old-wip.md"),
        aged_plan("Old Wip", "WIP", 30),
    )
    .expect("old wip");
    tmp
}

const OLD_UAT: &str = "2026-01-01-old-uat.md";

#[test]
fn sweep_dry_run_lists_old_uat_only_and_writes_nothing() {
    let tmp = sweep_fixture();
    let before = std::fs::read_to_string(plan_file(tmp.path(), OLD_UAT)).expect("read");
    let output = plans(tmp.path())
        .arg("--sweep")
        .output()
        .expect("run sweep");
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("would close"), "{stdout}");
    assert!(stdout.contains("old-uat"), "{stdout}");
    assert!(!stdout.contains("new-uat"), "{stdout}");
    assert!(!stdout.contains("old-wip"), "{stdout}");
    assert!(stdout.contains("1 plans; re-run with --apply"), "{stdout}");
    let after = std::fs::read_to_string(plan_file(tmp.path(), OLD_UAT)).expect("read");
    assert_eq!(before, after);
}

#[test]
fn sweep_apply_closes_old_uat_and_undo_restores_it() {
    let tmp = sweep_fixture();
    let before = std::fs::read_to_string(plan_file(tmp.path(), OLD_UAT)).expect("read");
    let wip_before =
        std::fs::read_to_string(plan_file(tmp.path(), "2026-01-03-old-wip.md")).expect("read wip");

    plans(tmp.path())
        .arg("--sweep")
        .arg("--apply")
        .assert()
        .success();

    let text = std::fs::read_to_string(plan_file(tmp.path(), OLD_UAT)).expect("read");
    let today = chrono::Local::now().date_naive().format("%Y-%m-%d");
    assert!(text.contains("status: DONE"), "{text}");
    assert!(
        text.contains(&format!("**Status:** DONE (UAT by silence, {today})")),
        "{text}"
    );
    let fresh =
        std::fs::read_to_string(plan_file(tmp.path(), "2026-01-02-new-uat.md")).expect("read");
    assert!(fresh.contains("status: UAT"), "{fresh}");
    let wip_after =
        std::fs::read_to_string(plan_file(tmp.path(), "2026-01-03-old-wip.md")).expect("read");
    assert_eq!(wip_before, wip_after);

    plans(tmp.path()).arg("--undo").assert().success();
    let restored = std::fs::read_to_string(plan_file(tmp.path(), OLD_UAT)).expect("read");
    assert_eq!(before, restored);
}

#[test]
fn apply_without_sweep_is_rejected() {
    let tmp = sweep_fixture();
    plans(tmp.path()).arg("--apply").assert().failure();
}

const GAMMA_QA: &str = "\
---
dateCreated: 2026-11-03
dateUpdated: 2026-11-03
tags: [plan]
owner: unassigned
status: qa
---

# Gamma

**Status:** QA | **Owner:** unassigned | **Updated:** 2026-11-03
";

/// The alpha/beta fixture plus a plan written with an alias, and a config
/// that renames WIP and UAT.
fn renamed_fixture(statuses: &str) -> TempDir {
    let tmp = fixture();
    std::fs::write(plan_file(tmp.path(), "2026-11-03-gamma.md"), GAMMA_QA).expect("gamma");
    let config_dir = tmp.path().join(".config/plans");
    std::fs::create_dir_all(&config_dir).expect("config dir");
    std::fs::write(config_dir.join("config.toml"), statuses).expect("config");
    tmp
}

/// `--json` rows keyed by slug.
fn json_rows(cmd: &mut Command) -> Vec<serde_json::Value> {
    let output = cmd.arg("--json").output().expect("run --json");
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    serde_json::from_slice(&output.stdout).expect("json array")
}

fn row<'a>(rows: &'a [serde_json::Value], needle: &str) -> &'a serde_json::Value {
    rows.iter()
        .find(|row| row["slug"].as_str().unwrap_or_default().contains(needle))
        .unwrap_or_else(|| panic!("no {needle} in {rows:?}"))
}

const RENAME: &str = "[statuses]\nwip = [\"DOING\"]\nuat = [\"Review\", \"QA\"]\n";

#[test]
fn renamed_statuses_display_with_stable_keys() {
    let tmp = renamed_fixture(RENAME);
    let rows = json_rows(&mut plans(tmp.path()));
    let alpha = row(&rows, "alpha");
    assert_eq!(
        alpha["status"], "DOING",
        "built-in WIP reads as the renamed slot"
    );
    assert_eq!(alpha["status_key"], "wip");
    let gamma = row(&rows, "gamma");
    assert_eq!(gamma["status"], "Review", "alias shows the primary name");
    assert_eq!(gamma["status_key"], "uat");

    let rows = json_rows(plans(tmp.path()).args(["--status", "review"]));
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(rows[0]["slug"].as_str().unwrap().contains("gamma"));
}

#[test]
fn set_status_writes_the_renamed_name() {
    let tmp = renamed_fixture(RENAME);
    plans(tmp.path())
        .args(["--set-status", "2026-11-01-alpha", "review"])
        .assert()
        .success();
    let text = std::fs::read_to_string(plan_file(tmp.path(), "2026-11-01-alpha.md")).expect("read");
    assert!(text.contains("status: Review"), "{text}");
    assert!(text.contains("**Status:** Review"), "{text}");
}

#[test]
fn alias_is_not_lint_drift() {
    let tmp = renamed_fixture(RENAME);
    let output = plans(tmp.path())
        .arg("--lint")
        .output()
        .expect("run --lint");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("bad-status"), "{stdout}");
    assert!(!stdout.contains("mirror-mismatch"), "{stdout}");
}

#[test]
fn bad_statuses_table_warns_and_keeps_builtins() {
    let tmp = renamed_fixture("[statuses]\nwip = [\"DONE\"]\n");
    let output = plans(tmp.path()).arg("--json").output().expect("run");
    assert!(output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("ignoring [statuses]"), "{stderr}");
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(row(&rows, "alpha")["status"], "WIP");
}

#[test]
fn set_status_takes_several_dateless_slugs_in_one_batch() {
    let tmp = fixture();
    plans(tmp.path())
        .args(["--set-status", "alpha", "beta.md", "uat"])
        .assert()
        .success();
    for name in ["2026-11-01-alpha.md", "2026-11-02-beta.md"] {
        let text = std::fs::read_to_string(plan_file(tmp.path(), name)).expect("read");
        assert!(text.contains("status: UAT"), "{name}: {text}");
    }
    // One batch: a single --undo restores both.
    plans(tmp.path()).arg("--undo").assert().success();
    let alpha =
        std::fs::read_to_string(plan_file(tmp.path(), "2026-11-01-alpha.md")).expect("read");
    let beta = std::fs::read_to_string(plan_file(tmp.path(), "2026-11-02-beta.md")).expect("read");
    assert_eq!(alpha, ALPHA);
    assert_eq!(beta, BETA);
}

#[test]
fn set_status_writes_nothing_when_any_plan_is_unknown() {
    let tmp = fixture();
    let output = plans(tmp.path())
        .args(["--set-status", "alpha", "no-such-plan", "done"])
        .output()
        .expect("run");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no plan matches `no-such-plan`"),
        "{stderr}"
    );
    let alpha =
        std::fs::read_to_string(plan_file(tmp.path(), "2026-11-01-alpha.md")).expect("read");
    assert_eq!(alpha, ALPHA, "alpha must be untouched");
}

#[test]
fn list_subcommand_spelling_means_dash_dash_list() {
    let tmp = fixture();
    let mut cmd = Command::cargo_bin("plans").expect("binary");
    let output = cmd
        .env("HOME", tmp.path())
        .env("PLANS_JOURNAL", tmp.path().join("journal.jsonl"))
        .env_remove("PLANS_CONFIG")
        .current_dir(tmp.path())
        .args(["list", "--status", "all"])
        .arg(tmp.path().join("src"))
        .output()
        .expect("run");
    assert!(output.status.success(), "stderr: {:?}", output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("alpha") && stdout.contains("beta"),
        "{stdout}"
    );
}
