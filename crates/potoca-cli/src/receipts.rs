//! Receipts: a record, outside the project, of the results Potoca wrote.
//!
//! The output directory belongs to the analysed repository, which can ship a
//! file that looks like a result of Potoca. A receipt is a file in Potoca's
//! data directory, named by the digest of the stored text. The repository
//! cannot write there, so a result without a receipt is only a claim.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::output;
use crate::tools::{data_dir, sha256};

/// Receipts are small, but every run writes some.
const KEEP: Duration = Duration::from_secs(90 * 24 * 60 * 60);

pub struct Receipts {
    dir: PathBuf,
}

impl Receipts {
    /// The receipts that count for the project at `root`. An error says why
    /// there can be none.
    pub fn open(root: &Path) -> Result<Self, String> {
        Self::at(&data_dir(), root)
    }

    fn at(home: &Path, root: &Path) -> Result<Self, String> {
        let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        let dir = home.join("receipts");
        std::fs::create_dir_all(&dir).map_err(|e| at(&dir, e))?;
        // Compare real paths: a link must not hide where the directory is.
        let dir = dir.canonicalize().map_err(|e| at(&dir, e))?;
        let root = root.canonicalize().map_err(|e| at(root, e))?;
        let repository = root
            .ancestors()
            .find(|d| d.join(".git").exists())
            .unwrap_or(&root);
        if dir.starts_with(repository) {
            return Err(format!(
                "Potoca's data directory {} is inside the analysed repository {}, which could bring its own records; set POTOCA_HOME to a directory outside it",
                home.display(),
                repository.display()
            ));
        }
        Ok(Receipts { dir })
    }

    /// Remember that Potoca wrote `text` for the inputs behind `key`.
    pub fn record(&self, text: &str, key: &str) -> Result<(), String> {
        output::write(&self.path(text), key)
    }

    /// The key that `text` was written for, if Potoca wrote it here.
    pub fn key(&self, text: &str) -> Option<String> {
        potoca_core::files::read_text(&self.path(text), 1024).ok()
    }

    /// Delete old receipts. Losing one only means verifying again.
    pub fn prune(&self) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.flatten() {
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| SystemTime::now().duration_since(t).is_ok_and(|d| d > KEEP));
            if old {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    fn path(&self, text: &str) -> PathBuf {
        self.dir.join(sha256(text.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_recorded_has_a_key() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let r = Receipts::at(home.path(), project.path()).unwrap();
        assert_eq!(r.key("result"), None);
        r.record("result", "key").unwrap();
        assert_eq!(r.key("result").as_deref(), Some("key"));
        assert_eq!(r.key("result "), None);
    }

    #[test]
    fn a_home_inside_the_repository_does_not_count() {
        let repo = tempfile::tempdir().unwrap();
        let project = repo.path().join("app");
        std::fs::create_dir(&project).unwrap();
        let home = repo.path().join("home");
        assert!(Receipts::at(&project.join("home"), &project).is_err());
        assert!(Receipts::at(&home, &project).is_ok());
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        assert!(Receipts::at(&home, &project).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_hide_a_home_inside_the_repository() {
        let repo = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = outside.path().join("home");
        std::os::unix::fs::symlink(repo.path(), &link).unwrap();
        assert!(Receipts::at(&link, repo.path()).is_err());
    }

    #[test]
    fn old_receipts_are_deleted() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let r = Receipts::at(home.path(), project.path()).unwrap();
        r.record("old", "key").unwrap();
        r.record("new", "key").unwrap();
        let file = std::fs::File::options()
            .write(true)
            .open(r.path("old"))
            .unwrap();
        file.set_modified(SystemTime::now() - KEEP - Duration::from_secs(60))
            .unwrap();
        r.prune();
        assert_eq!(r.key("old"), None);
        assert_eq!(r.key("new").as_deref(), Some("key"));
    }
}
