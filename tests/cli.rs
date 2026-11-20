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
