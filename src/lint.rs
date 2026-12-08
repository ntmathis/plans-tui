//! Format-drift checks for plan files, behind `--lint`.

use std::path::Path;

use chrono::NaiveDate;

use crate::plan::{
    Status, first_status_word, fix_mirror_in_file, has_handoff_section, mirror_status_text,
    set_status_raw_in_file, split_frontmatter,
};

/// The raw `status:` value in the frontmatter, `#` and quotes intact.
pub fn frontmatter_status_raw(content: &str) -> Option<String> {
    let (frontmatter, _) = split_frontmatter(content);
    frontmatter?.lines().find_map(|line| {
        line.trim_start()
            .strip_prefix("status:")
            .map(|value| value.trim().to_string())
    })
}

/// The frontmatter `dateUpdated`, when it is a real `YYYY-MM-DD`.
fn frontmatter_date_updated(content: &str) -> Option<NaiveDate> {
    let (frontmatter, _) = split_frontmatter(content);
    let raw = frontmatter?.lines().find_map(|line| {
        line.trim_start()
            .strip_prefix("dateUpdated:")
            .map(|value| value.trim())
    })?;
    let raw = raw.trim_matches(['"', '\'']);
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()
}

/// Apply the fixable checks to one file and return the issues that were fixed.
/// `status` is the already-parsed frontmatter status, used for a mirror fix.
/// A mirror repair keeps the plan's existing `dateUpdated`; it never bumps it.
pub fn fix_file(
    rel_path: &str,
    slug: &str,
    path: &Path,
    status: &Status,
) -> anyhow::Result<Vec<Issue>> {
    let content = std::fs::read_to_string(path)
        .map_err(|err| anyhow::anyhow!("reading {}: {err}", path.display()))?;
    let issues = check(rel_path, slug, &content);
    let fixes: Vec<Issue> = issues.into_iter().filter(|issue| issue.fixable).collect();
    if fixes.is_empty() {
        return Ok(fixes);
    }

    if fixes.iter().any(|issue| issue.code == "hash-status") {
        let raw = frontmatter_status_raw(&content).unwrap_or_default();
        let bare = raw.strip_prefix('#').unwrap_or(&raw);
        set_status_raw_in_file(path, bare)?;
    }
    if fixes.iter().any(|issue| issue.code == "mirror-mismatch") {
        fix_mirror_in_file(path, status, frontmatter_date_updated(&content))?;
    }
    Ok(fixes)
}

/// One problem found in a plan file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub rel_path: String,
    /// 1-based line in the file.
    pub line: usize,
    /// Stable code, e.g. `hash-status`.
    pub code: &'static str,
    pub message: String,
    /// `--fix` can repair this one.
    pub fixable: bool,
    /// Informational only: never fixed, and does not fail the lint.
    pub warning: bool,
}

/// Check one plan's text. `slug` is the filename stem, used for the legacy
/// `TODO-` prefix rule.
pub fn check(rel_path: &str, slug: &str, content: &str) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut add =
        |line: usize, code: &'static str, message: String, fixable: bool, warning: bool| {
            issues.push(Issue {
                rel_path: rel_path.to_string(),
                line,
                code,
                message,
                fixable,
                warning,
            });
        };

    let (frontmatter, body) = split_frontmatter(content);
    let body_first_line = frontmatter.map(|fm| fm.lines().count() + 3).unwrap_or(1);

    let mut status: Option<(usize, String)> = None;
    let mut has_updated = false;
    if let Some(frontmatter) = frontmatter {
        for (index, line) in frontmatter.lines().enumerate() {
            let trimmed = line.trim_start();
            if let Some(value) = trimmed.strip_prefix("status:") {
                status = Some((index + 2, value.trim().to_string()));
            } else if trimmed.starts_with("dateUpdated:") {
                has_updated = true;
            }
        }
    } else {
        add(
            1,
            "no-frontmatter",
            "no YAML frontmatter".to_string(),
            false,
            false,
        );
    }

    let parsed_status = status
        .as_ref()
        .map(|(_, raw)| Status::parse(raw))
        .unwrap_or(Status::Unknown);

    if let Some((line, raw)) = &status {
        if raw.starts_with('#') {
            add(
                *line,
                "hash-status",
                format!("status is `{raw}`; write it bare, without `#`"),
                true,
                false,
            );
        }
        if !parsed_status.is_lifecycle() {
            add(
                *line,
                "bad-status",
                format!(
                    "status `{raw}` is not one of {}",
                    Status::lifecycle_labels()
                ),
                false,
                false,
            );
        }
    } else if frontmatter.is_some() {
        add(
            1,
            "bad-status",
            "frontmatter has no `status:`".to_string(),
            false,
            false,
        );
    }

    if frontmatter.is_some() && !has_updated {
        add(
            1,
            "no-updated",
            "frontmatter has no `dateUpdated:`".to_string(),
            false,
            false,
        );
    }

    let mirror = body.lines().take(15).enumerate().find_map(|(index, line)| {
        mirror_status_text(line).map(|raw| (body_first_line + index, raw))
    });

    if let (Some((_, frontmatter_raw)), Some((mirror_line, mirror_raw))) = (&status, &mirror) {
        let mirror_status = Status::parse(first_status_word(mirror_raw));
        let frontmatter_status = Status::parse(frontmatter_raw);
        if mirror_status.label() != frontmatter_status.label() {
            add(
                *mirror_line,
                "mirror-mismatch",
                format!(
                    "mirror says `{}` but frontmatter says `{}`",
                    mirror_status.label(),
                    frontmatter_status.label()
                ),
                true,
                false,
            );
        }
    }

    if ["TODO-", "WIP-", "UAT-", "DONE-", "DROPPED-"]
        .iter()
        .any(|prefix| slug.starts_with(prefix))
    {
        add(
            1,
            "prefix-filename",
            format!("filename `{slug}.md` encodes the status in a prefix"),
            false,
            false,
        );
    }

    if matches!(parsed_status, Status::Todo | Status::Wip) && !has_handoff_section(content) {
        add(
            1,
            "no-handoff",
            format!("{} plan has no `## Handoff Prompt`", parsed_status.label()),
            false,
            true,
        );
    }

    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(rel: &str, slug: &str, content: &str) -> Vec<&'static str> {
        check(rel, slug, content)
            .into_iter()
            .map(|issue| issue.code)
            .collect()
    }

    const GOOD: &str = "---\ndateUpdated: 2026-01-02\nstatus: WIP\n---\n\n# T\n\n## Handoff Prompt\n\n```\nrepo\n```\n";

    #[test]
    fn clean_plan_has_no_issues() {
        assert!(codes("a.md", "2026-01-01-a", GOOD).is_empty());
    }

    #[test]
    fn hash_status_is_reported_and_fixable() {
        let content = GOOD.replace("status: WIP", "status: #WIP");
        let issues = check("a.md", "2026-01-01-a", &content);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].code, "hash-status");
        assert_eq!(issues[0].line, 3);
        assert!(issues[0].fixable);
    }

    #[test]
    fn no_frontmatter_is_reported() {
        assert!(codes("a.md", "2026-01-01-a", "# T\n").contains(&"no-frontmatter"));
    }

    #[test]
    fn bad_status_is_reported() {
        let content = GOOD.replace("status: WIP", "status: ready");
        assert!(codes("a.md", "2026-01-01-a", &content).contains(&"bad-status"));
    }

    #[test]
    fn missing_updated_is_reported() {
        let content = GOOD.replace("dateUpdated: 2026-01-02\n", "");
        assert!(codes("a.md", "2026-01-01-a", &content).contains(&"no-updated"));
    }

    #[test]
    fn mirror_mismatch_is_reported_with_its_line() {
        let content = format!("{GOOD}\n**Status:** DONE | **Owner:** x\n");
        let issues = check("a.md", "2026-01-01-a", &content);
        let mismatch: Vec<_> = issues
            .iter()
            .filter(|i| i.code == "mirror-mismatch")
            .collect();
        assert_eq!(mismatch.len(), 1);
        assert_eq!(mismatch[0].line, 14);
        assert!(mismatch[0].fixable);
    }

    #[test]
    fn mirror_matching_after_hash_and_case_is_fine() {
        let content = format!("{GOOD}\n**Status:** #wip (step 2/3)\n");
        assert!(codes("a.md", "2026-01-01-a", &content).is_empty());
    }

    #[test]
    fn prefix_filename_is_reported() {
        assert!(codes("a.md", "WIP-2026-01-01-a", GOOD).contains(&"prefix-filename"));
    }

    #[test]
    fn missing_handoff_is_a_warning_only() {
        let content = "---\ndateUpdated: 2026-01-02\nstatus: TODO\n---\n\n# T\n";
        let issues = check("a.md", "2026-01-01-a", content);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].code, "no-handoff");
        assert!(issues[0].warning);
        assert!(!issues[0].fixable);
    }

    fn temp_file(tag: &str, content: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("plans-lint-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("2026-01-01-a.md");
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn fix_strips_the_hash_and_is_idempotent() {
        let content = GOOD.replace("status: WIP", "status: #WIP");
        let path = temp_file("hash", &content);
        let status = Status::Wip;

        let fixed = fix_file("a.md", "2026-01-01-a", &path, &status).unwrap();
        assert_eq!(fixed.len(), 1);
        assert_eq!(fixed[0].code, "hash-status");
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("\nstatus: WIP\n"));
        assert_eq!(check("a.md", "2026-01-01-a", &after).len(), 0);

        let again = fix_file("a.md", "2026-01-01-a", &path, &status).unwrap();
        assert!(again.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn fix_rewrites_only_the_mirror_token_and_keeps_the_parenthetical() {
        let content = format!(
            "{GOOD}\n**Status:** DONE (step 3/6) | **Owner:** me | **Updated:** 2026-01-02\n"
        );
        let path = temp_file("mirror", &content);
        let status = Status::Wip;

        let fixed = fix_file("a.md", "2026-01-01-a", &path, &status).unwrap();
        assert_eq!(fixed.len(), 1);
        assert_eq!(fixed[0].code, "mirror-mismatch");
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("**Status:** WIP (step 3/6) | **Owner:** me | **Updated:** 2026-01-02"),
            "{after}"
        );
        assert!(after.contains("\ndateUpdated: 2026-01-02\n"), "{after}");
        assert!(check("a.md", "2026-01-01-a", &after).is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn fix_keeps_the_updated_segment_when_there_is_no_frontmatter_date() {
        let content =
            "---\nstatus: WIP\n---\n\n# T\n\n**Status:** DONE | **Updated:** 2025-12-24\n";
        let path = temp_file("mirror-no-date", content);
        let status = Status::Wip;

        let fixed = fix_file("a.md", "2026-01-01-a", &path, &status).unwrap();
        assert_eq!(fixed.len(), 1);
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("**Status:** WIP | **Updated:** 2025-12-24"),
            "{after}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn handoff_on_done_work_is_not_required() {
        let content = "---\ndateUpdated: 2026-01-02\nstatus: DONE\n---\n\n# T\n";
        assert!(codes("a.md", "2026-01-01-a", content).is_empty());
    }
}
