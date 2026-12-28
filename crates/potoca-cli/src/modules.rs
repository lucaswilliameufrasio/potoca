//! Which Go modules and Rust crates are in a directory. In a repository with
//! several languages they are often in subdirectories, where Potoca has to run.

use std::path::{Path, PathBuf};

const MANIFESTS: [&str; 3] = ["go.mod", "go.work", "Cargo.toml"];
/// Enough for a hint. The repository decides how large the tree is.
const MAX_DEPTH: usize = 4;
const MAX_DIRS: usize = 5_000;
const MAX_SHOWN: usize = 5;

/// Why Potoca cannot analyse anything from `dir`, and where it can. `None`
/// when `dir` is in a Go module or a Rust crate.
pub fn missing(dir: &Path) -> Option<String> {
    let real = dir.canonicalize().ok()?;
    if real.ancestors().any(has_manifest) {
        return None;
    }
    let found = below(&real);
    if found.is_empty() {
        return Some(format!(
            "no go.mod or Cargo.toml in {}: Potoca verifies Go and Rust code only",
            real.display()
        ));
    }
    let mut shown: Vec<String> = found
        .iter()
        .take(MAX_SHOWN)
        .map(|p| p.strip_prefix(&real).unwrap_or(p).display().to_string())
        .collect();
    if found.len() > MAX_SHOWN {
        shown.push(format!("and {} more", found.len() - MAX_SHOWN));
    }
    Some(format!(
        "no go.mod or Cargo.toml in {}. Potoca runs in the directory of a module, with a potoca.toml there: {}",
        real.display(),
        shown.join(", ")
    ))
}

fn has_manifest(dir: &Path) -> bool {
    MANIFESTS.iter().any(|m| dir.join(m).is_file())
}

/// The closest directories below `root` that have a manifest, sorted.
fn below(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut level = vec![root.to_path_buf()];
    let mut seen = 0;
    for _ in 0..MAX_DEPTH {
        let mut next = Vec::new();
        for dir in level {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                // The type of the entry itself: links are not followed.
                if !e.file_type().is_ok_and(|t| t.is_dir()) || skipped(&e.file_name()) {
                    continue;
                }
                seen += 1;
                if seen > MAX_DIRS {
                    found.sort();
                    return found;
                }
                if has_manifest(&e.path()) {
                    found.push(e.path());
                } else {
                    next.push(e.path());
                }
            }
        }
        level = next;
    }
    found.sort();
    found
}

fn skipped(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.starts_with('.') || matches!(&*name, "node_modules" | "vendor" | "target" | "testdata")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_with_several_languages_names_its_modules() {
        let repo = tempfile::tempdir().unwrap();
        for dir in ["services/api", "web/node_modules/x", "core/src", "ios"] {
            std::fs::create_dir_all(repo.path().join(dir)).unwrap();
        }
        let only = missing(repo.path()).unwrap();
        assert!(only.contains("Go and Rust code only"), "{only}");
        for file in [
            "services/api/go.mod",
            "web/node_modules/x/go.mod",
            "core/Cargo.toml",
        ] {
            std::fs::write(repo.path().join(file), "").unwrap();
        }
        let hint = missing(repo.path()).unwrap();
        assert!(hint.ends_with("there: core, services/api"), "{hint}");
        assert_eq!(missing(&repo.path().join("core/src")), None);
        assert!(missing(&repo.path().join("ios")).is_some());
    }
}
