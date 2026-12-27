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
        let user = std::env::var_os("HOME").map(PathBuf::from);
        Self::at(&data_dir(), root, user.as_deref())
    }

    fn at(home: &Path, root: &Path, user: Option<&Path>) -> Result<Self, String> {
        let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        let root = root.canonicalize().map_err(|e| at(root, e))?;
        let user = user.and_then(|u| u.canonicalize().ok());
        // Before creating anything: Potoca does not write into a repository.
        let place = real(home).map_err(|e| at(home, e))?;
        outside(&place, &root, user.as_deref())?;
        std::fs::create_dir_all(home).map_err(|e| at(home, e))?;
        // Again, now that all of it exists and `..` has a meaning.
        let place = home.canonicalize().map_err(|e| at(home, e))?;
        outside(&place, &root, user.as_deref())?;
        // `ensure_dir` refuses a link, which could lead anywhere.
        let dir = output::ensure_dir(&place, Path::new("receipts"))?;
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
            let name = e.file_name();
            let digest = |n: &str| n.len() == 64 && n.bytes().all(|b| b.is_ascii_hexdigit());
            if !name.to_str().is_some_and(digest) {
                continue; // not a receipt
            }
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

/// The real path of `path`, of which the last parts may not exist yet.
fn real(path: &Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    for known in path.ancestors() {
        if let Ok(found) = known.canonicalize() {
            let rest = path.strip_prefix(known).unwrap_or(Path::new(""));
            return Ok(found.join(rest));
        }
    }
    Ok(path)
}

/// Fail if `place` is inside the project or a repository around it: whoever
/// controls that could bring receipts too. A repository that contains the
/// user's home directory is the user's own.
fn outside(place: &Path, root: &Path, user: Option<&Path>) -> Result<(), String> {
    let theirs = |d: &&Path| {
        *d == root || (d.join(".git").exists() && !user.is_some_and(|u| u.starts_with(d)))
    };
    match root
        .ancestors()
        .filter(theirs)
        .find(|d| place.starts_with(d))
    {
        None => Ok(()),
        Some(d) => Err(format!(
            "Potoca's data directory {} is inside the analysed repository {}, which could bring its own records; set POTOCA_HOME to a directory outside it",
            place.display(),
            d.display()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_was_recorded_has_a_key() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let r = Receipts::at(home.path(), project.path(), None).unwrap();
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
        let open = |home: &Path| Receipts::at(home, &project, None);
        assert!(open(&project.join("home")).is_err());
        assert!(!project.join("home").exists(), "wrote into the project");
        assert!(open(&project.join("../app/home")).is_err());
        assert!(open(&home).is_ok());
        std::fs::remove_dir_all(&home).unwrap();
        std::fs::create_dir(repo.path().join(".git")).unwrap();
        assert!(open(&home).is_err());
        assert!(!home.exists(), "wrote into the repository");
        // A submodule does not hide the repository around it.
        std::fs::write(project.join(".git"), "gitdir: ../.git/modules/app").unwrap();
        assert!(open(&home).is_err());
    }

    #[test]
    fn a_home_directory_under_version_control_is_the_users_own() {
        let user = tempfile::tempdir().unwrap();
        std::fs::create_dir(user.path().join(".git")).unwrap();
        let project = user.path().join("project");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        let home = user.path().join(".local/share/potoca");
        assert!(Receipts::at(&home, &project, Some(user.path())).is_ok());
        assert!(Receipts::at(&home, &project, None).is_err());
        assert!(Receipts::at(&project.join("home"), &project, Some(user.path())).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_out_of_or_into_the_repository() {
        use std::os::unix::fs::symlink;
        let repo = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = outside.path().join("home");
        symlink(repo.path(), &link).unwrap();
        assert!(Receipts::at(&link, repo.path(), None).is_err());
        assert!(Receipts::at(&link.join("new/home"), repo.path(), None).is_err());
        assert!(!repo.path().join("new").exists());
        // A `receipts` that leads elsewhere, where files would be deleted.
        let home = repo.path().join("home");
        std::fs::create_dir(&home).unwrap();
        symlink(outside.path(), home.join("receipts")).unwrap();
        assert!(Receipts::at(&home, repo.path(), None).is_err());
        let other = tempfile::tempdir().unwrap();
        assert!(Receipts::at(&home, other.path(), None).is_err());
    }

    #[test]
    fn old_receipts_are_deleted() {
        let home = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let r = Receipts::at(home.path(), project.path(), None).unwrap();
        r.record("old", "key").unwrap();
        r.record("new", "key").unwrap();
        let mine = r.dir.join("notes.txt");
        std::fs::write(&mine, "not a receipt").unwrap();
        for path in [&r.path("old"), &mine] {
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() - KEEP - Duration::from_secs(60))
                .unwrap();
        }
        r.prune();
        assert!(mine.exists());
        assert_eq!(r.key("old"), None);
        assert_eq!(r.key("new").as_deref(), Some("key"));
    }
}
