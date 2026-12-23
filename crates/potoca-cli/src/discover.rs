//! `potoca discover`: deterministic heuristics over type-checked Go code.
//!
//! Invokes the Go frontend's `discover` subcommand (type-checking only,
//! `CGO_ENABLED=0`, `GOTOOLCHAIN=local`; nothing in the analysed project
//! executes) and renders candidates as human-readable text or versioned JSON.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use potoca_core::process;
use potoca_go::{Frontend, go_command};
use serde::{Deserialize, Serialize};

use crate::render::Style;

pub const DISCOVER_FORMAT_VERSION: u32 = 1;

pub const KNOWN_CATEGORIES: &[&str] = &[
    "state_machine",
    "mutex",
    "counter_stock",
    "time_expiry",
    "idempotency",
    "retry",
    "money",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverReport {
    pub format_version: u32,
    pub packages: Vec<String>,
    pub candidates: Vec<Candidate>,
    #[serde(skip)]
    pub excluded_by_filter: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeMatch {
    pub package: String,
    pub pkg_path: String,
    #[serde(rename = "type")]
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TypeLookup {
    format_version: u32,
    matches: Vec<TypeMatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub file: String,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Match {
    pub category: String,
    pub reason: String,
    pub fields: Vec<String>,
    pub methods: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedMethod {
    pub name: String,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub language: String,
    pub package: String,
    pub pkg_path: String,
    #[serde(rename = "type")]
    pub type_name: String,
    pub location: Location,
    pub category: String,
    pub reason: String,
    pub matches: Vec<Match>,
    pub support: String,
    #[serde(default)]
    pub supported_methods: Vec<String>,
    #[serde(default)]
    pub unsupported_methods: Vec<UnsupportedMethod>,
    #[serde(default)]
    pub support_notes: Vec<String>,
}

/// The package pattern `pattern`, given in `dir`, as one of the project's
/// root. A path that only exists from the root is one already; import paths
/// are not touched.
pub fn from_root(root: &Path, dir: &Path, pattern: &str) -> Result<String, String> {
    if !matches!(pattern.split('/').next(), Some("." | "..")) {
        return Ok(pattern.into());
    }
    let fixed = pattern.split("...").next().unwrap_or_default();
    // `./a...` matches directories that start with `a`.
    let fixed = match fixed.rsplit_once('/') {
        Some((parent, _)) if fixed != pattern => parent,
        _ => fixed,
    };
    if !dir.join(fixed).is_dir() {
        return if root.join(fixed).is_dir() {
            Ok(pattern.into())
        } else {
            Err(format!("no package directory at {pattern}"))
        };
    }
    let Some(prefix) = dir.strip_prefix(root).ok().and_then(Path::to_str) else {
        return Ok(pattern.into());
    };
    if prefix.is_empty() {
        return Ok(pattern.into());
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in prefix.split('/').chain(pattern.split('/')) {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    Ok(match parts.first() {
        None => ".".into(),
        Some(&"..") => parts.join("/"),
        Some(_) => format!("./{}", parts.join("/")),
    })
}

/// Run the Go frontend's `discover` subcommand in `dir` for `packages`.
pub fn run_go_discover(
    frontend: &Frontend,
    dir: &Path,
    packages: &[String],
) -> Result<DiscoverReport, String> {
    if process::which("go").is_none() {
        return Err("the Go toolchain (`go`) was not found on PATH".into());
    }
    let mut cmd = go_command(&frontend.binary);
    cmd.arg("discover").arg("-dir").arg(dir).arg("--");
    for p in packages {
        cmd.arg(p);
    }
    let out = process::run(cmd, frontend.timeout, Some(dir)).map_err(|e| e.to_string())?;
    if out.timed_out {
        return Err(format!(
            "the Go frontend timed out after {:?}",
            frontend.timeout
        ));
    }
    if !out.success() {
        return Err(format!(
            "the Go frontend failed to discover candidates:\n{}",
            out.stderr.trim()
        ));
    }
    let rep: DiscoverReport = serde_json::from_str(&out.stdout)
        .map_err(|e| format!("the Go frontend produced invalid discover output: {e}"))?;
    if rep.format_version != DISCOVER_FORMAT_VERSION {
        return Err(format!(
            "unsupported discover format version {} (expected {DISCOVER_FORMAT_VERSION})",
            rep.format_version
        ));
    }
    Ok(rep)
}

/// Find every package-level struct type named `type_name` across `./...`,
/// regardless of whether it matches discovery heuristics.
pub fn find_go_types(
    frontend: &Frontend,
    dir: &Path,
    type_name: &str,
) -> Result<Vec<TypeMatch>, String> {
    if process::which("go").is_none() {
        return Err("the Go toolchain (`go`) was not found on PATH".into());
    }
    let mut cmd = go_command(&frontend.binary);
    cmd.arg("find-type")
        .arg("-dir")
        .arg(dir)
        .arg("-type")
        .arg(type_name)
        .arg("--")
        .arg("./...");
    let out = process::run(cmd, frontend.timeout, Some(dir)).map_err(|e| e.to_string())?;
    if out.timed_out {
        return Err(format!(
            "the Go frontend timed out after {:?}",
            frontend.timeout
        ));
    }
    if !out.success() {
        return Err(format!(
            "the Go frontend failed to look up type `{type_name}`:\n{}",
            out.stderr.trim()
        ));
    }
    let res: TypeLookup = serde_json::from_str(&out.stdout)
        .map_err(|e| format!("the Go frontend produced invalid find-type output: {e}"))?;
    if res.format_version != DISCOVER_FORMAT_VERSION {
        return Err(format!(
            "unsupported find-type format version {} (expected {DISCOVER_FORMAT_VERSION})",
            res.format_version
        ));
    }
    Ok(res.matches)
}

/// Filter candidates by optional category names and/or subset support.
pub fn filter(
    mut report: DiscoverReport,
    categories: &[String],
    supported_only: bool,
) -> DiscoverReport {
    let before = report.candidates.len();
    if !categories.is_empty() {
        report.candidates.retain(|c| {
            c.matches
                .iter()
                .any(|m| categories.iter().any(|wanted| wanted == &m.category))
        });
    }
    if supported_only {
        report
            .candidates
            .retain(|c| c.support == "supported" || c.support == "partial");
    }
    report.excluded_by_filter += before - report.candidates.len();
    report
}

pub fn render_human(report: &DiscoverReport, st: &Style) -> String {
    let mut out = String::new();
    if report.candidates.is_empty() {
        if report.excluded_by_filter > 0 {
            let _ = writeln!(
                out,
                "no verification candidates matched the active filters ({} candidate(s) excluded in {})",
                report.excluded_by_filter,
                report.packages.join(", ")
            );
        } else {
            let _ = writeln!(
                out,
                "no verification candidates found in {}",
                report.packages.join(", ")
            );
        }
        return out;
    }

    let mut by_support: BTreeMap<&str, usize> = BTreeMap::new();
    for c in &report.candidates {
        *by_support.entry(c.support.as_str()).or_default() += 1;
        let cats: Vec<&str> = c.matches.iter().map(|m| m.category.as_str()).collect();
        let total = c.supported_methods.len() + c.unsupported_methods.len();
        let support_label = match c.support.as_str() {
            "supported" => format!("supported ({total}/{total} methods)"),
            "partial" => format!(
                "partial ({}/{total} methods supported)",
                c.supported_methods.len()
            ),
            _ => "unsupported".into(),
        };
        let _ = writeln!(
            out,
            "{}:{}  {}  [{}]  {}",
            c.location.file,
            c.location.line,
            st.bold(&c.type_name),
            cats.join(", "),
            support_label
        );
        let _ = writeln!(out, "  {}", st.dim(&format!("package: {}", c.package)));
        for m in &c.matches {
            let _ = writeln!(out, "  {}: {}", m.category, m.reason);
        }
        for u in &c.unsupported_methods {
            let _ = writeln!(
                out,
                "  unsupported method {}: {}",
                u.name,
                u.reasons.join("; ")
            );
        }
        for note in &c.support_notes {
            let _ = writeln!(out, "  note: {note}");
        }
        if c.support != "unsupported" {
            let _ = writeln!(
                out,
                "  {}",
                st.dim(&format!(
                    "suggest: potoca suggest {}.{}",
                    c.package, c.type_name
                ))
            );
        }
        let _ = writeln!(out);
    }

    let supported = by_support.get("supported").copied().unwrap_or(0);
    let partial = by_support.get("partial").copied().unwrap_or(0);
    let unsupported = by_support.get("unsupported").copied().unwrap_or(0);
    let _ = writeln!(
        out,
        "{} candidate(s): {supported} supported, {partial} partial, {unsupported} unsupported",
        report.candidates.len()
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report() -> DiscoverReport {
        DiscoverReport {
            format_version: DISCOVER_FORMAT_VERSION,
            packages: vec!["./...".into()],
            excluded_by_filter: 0,
            candidates: vec![
                Candidate {
                    language: "go".into(),
                    package: "./correct/inventory".into(),
                    pkg_path: "example.com/tickets/correct/inventory".into(),
                    type_name: "Inventory".into(),
                    location: Location {
                        file: "correct/inventory/inventory.go".into(),
                        line: 19,
                        column: 6,
                    },
                    category: "mutex".into(),
                    reason: "synchronisation field mu (sync.Mutex) used in Reserve".into(),
                    matches: vec![Match {
                        category: "mutex".into(),
                        reason: "synchronisation field mu (sync.Mutex) used in Reserve".into(),
                        fields: vec!["mu".into()],
                        methods: vec!["Reserve".into()],
                    }],
                    support: "supported".into(),
                    supported_methods: vec!["Reserve".into()],
                    unsupported_methods: vec![],
                    support_notes: vec![],
                },
                Candidate {
                    language: "go".into(),
                    package: "./cache".into(),
                    pkg_path: "example.com/cache".into(),
                    type_name: "LeaseCache".into(),
                    location: Location {
                        file: "cache/lease.go".into(),
                        line: 10,
                        column: 6,
                    },
                    category: "time_expiry".into(),
                    reason: "time/expiry checks on ExpiresAt in Touch".into(),
                    matches: vec![Match {
                        category: "time_expiry".into(),
                        reason: "time/expiry checks on ExpiresAt in Touch".into(),
                        fields: vec!["ExpiresAt".into()],
                        methods: vec!["Touch".into()],
                    }],
                    support: "unsupported".into(),
                    supported_methods: vec![],
                    unsupported_methods: vec![UnsupportedMethod {
                        name: "Touch".into(),
                        reasons: vec!["time.Time is not supported".into()],
                    }],
                    support_notes: vec![],
                },
            ],
        }
    }

    #[test]
    fn filter_by_category_and_support() {
        let r = filter(sample_report(), &["mutex".into()], false);
        assert_eq!(r.candidates.len(), 1);
        assert_eq!(r.candidates[0].type_name, "Inventory");

        let r2 = filter(sample_report(), &[], true);
        assert_eq!(r2.candidates.len(), 1);
        assert_eq!(r2.candidates[0].type_name, "Inventory");
    }

    #[test]
    fn human_output_contains_location_category_reason_support_and_notes() {
        let mut rep = sample_report();
        rep.candidates[1]
            .support_notes
            .push("field ExpiresAt is not modelled".into());
        let st = Style::plain();
        let text = render_human(&rep, &st);
        assert!(text.contains("correct/inventory/inventory.go:19"));
        assert!(text.contains("[mutex]"));
        assert!(text.contains("supported (1/1 methods)"));
        assert!(text.contains("potoca suggest ./correct/inventory.Inventory"));
        assert!(text.contains("note: field ExpiresAt is not modelled"));
        assert!(text.contains("2 candidate(s): 1 supported, 0 partial, 1 unsupported"));
    }

    #[test]
    fn filtered_empty_report_does_not_claim_no_candidates_found() {
        let filtered = filter(sample_report(), &["money".into()], false);
        assert!(filtered.candidates.is_empty());
        let text = render_human(&filtered, &Style::plain());
        assert!(
            !text.contains("no verification candidates found"),
            "filtered-empty report must not claim none were found:\n{text}"
        );
        assert!(
            text.contains("excluded") || text.contains("matched"),
            "expected filter-aware message:\n{text}"
        );
    }
}
