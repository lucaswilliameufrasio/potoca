//! The output directory: the only place where Potoca writes or deletes.
//!
//! Its location comes from the analysed repository, which is untrusted, and
//! so does everything that is already in it. Nothing here leaves the project
//! or follows a symbolic link.

use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use crate::config::Project;

/// Check `paths.output`: a directory below the project's root.
pub fn check_setting(output: &str) -> Result<(), String> {
    let parts: Vec<Component> = Path::new(output)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    let inside = parts.iter().all(|c| matches!(c, Component::Normal(_)));
    let git = |c: &Component| c.as_os_str().eq_ignore_ascii_case(".git");
    if parts.is_empty() || !inside || parts.iter().any(git) {
        return Err(format!(
            "paths.output = {output:?} must be a directory inside the project, and not the project itself"
        ));
    }
    Ok(())
}

/// Create `root`/`rel` where missing. Every existing part must be a real
/// directory: a symbolic link could lead anywhere.
pub fn ensure_dir(root: &Path, rel: &Path) -> Result<PathBuf, String> {
    let mut dir = root.to_path_buf();
    for part in rel.components() {
        match part {
            Component::CurDir => continue,
            Component::Normal(p) => dir.push(p),
            _ => return Err(format!("{} is outside the project", rel.display())),
        }
        match std::fs::create_dir(&dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => real_dir(&dir)?,
            Err(e) => return Err(format!("{}: {e}", dir.display())),
            Ok(()) => {}
        }
    }
    Ok(dir)
}

fn real_dir(dir: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(format!(
            "refusing to use {}: it is not a directory (symbolic links are not followed)",
            dir.display()
        )),
        Err(e) => Err(format!("{}: {e}", dir.display())),
    }
}

/// A directory below the output directory, created if missing.
pub fn dir(p: &Project, sub: &str) -> Result<PathBuf, String> {
    check_setting(&p.config.paths.output)?;
    ensure_dir(&p.root, &Path::new(&p.config.paths.output).join(sub))
}

/// Temporary files with the usual permissions, as they become results.
fn shared(mode: u32) -> tempfile::Builder<'static, 'static> {
    let mut b = tempfile::Builder::new();
    #[cfg(unix)]
    b.permissions(std::os::unix::fs::PermissionsExt::from_mode(mode));
    #[cfg(not(unix))]
    let _ = mode;
    b
}

/// Write via a temporary file and a rename, so readers and concurrent runs
/// never see a partial file, and a link in its place is replaced, not
/// followed.
pub fn write(path: &Path, text: &str) -> Result<(), String> {
    let at = |e: std::io::Error| format!("{}: {e}", path.display());
    let dir = path.parent().ok_or("a file needs a directory")?;
    let mut tmp = shared(0o666).tempfile_in(dir).map_err(at)?;
    tmp.write_all(text.as_bytes()).map_err(at)?;
    tmp.persist(path).map_err(|e| at(e.error))?;
    Ok(())
}

/// Create a file unless something is there already.
pub fn write_new(path: &Path, text: &str) -> Result<bool, String> {
    let mut f = match std::fs::File::create_new(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    f.write_all(text.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(true)
}

/// Where the generated model of a contract is kept, and a private directory
/// to work in until it is complete.
pub struct ModelDir {
    dest: PathBuf,
    work: tempfile::TempDir,
}

impl ModelDir {
    pub fn new(p: &Project, contract: &str) -> Result<Self, String> {
        // Names are checked when contracts are loaded; this is the last line
        // of defence before something is deleted.
        potoca_contracts::check_file_name(contract)?;
        let models = dir(p, "models")?;
        let dest = models.join(contract);
        replaceable(&dest)?;
        let work = shared(0o777)
            .prefix(&format!(".{contract}."))
            .tempdir_in(&models)
            .map_err(|e| format!("{}: {e}", models.display()))?;
        Ok(ModelDir { dest, work })
    }

    pub fn work(&self) -> &Path {
        self.work.path()
    }

    /// Replace the previous model with this one. Returns the paths before
    /// and after, for messages that name them.
    pub fn publish(self) -> Result<(PathBuf, PathBuf), String> {
        replaceable(&self.dest)?;
        if self.dest.exists() {
            std::fs::remove_dir_all(&self.dest)
                .map_err(|e| format!("{}: {e}", self.dest.display()))?;
        }
        let from = self.work.path().to_path_buf();
        std::fs::rename(&from, &self.dest).map_err(|e| format!("{}: {e}", self.dest.display()))?;
        let _ = self.work.keep(); // moved: there is nothing left to delete
        Ok((from, self.dest))
    }
}

/// Only a model that Potoca generated may be deleted.
fn replaceable(dest: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(dest) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        _ => real_dir(dest)?,
    }
    let entries = std::fs::read_dir(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    for e in entries {
        let e = e.map_err(|e| format!("{}: {e}", dest.display()))?;
        let name = e.file_name().to_string_lossy().into_owned();
        let numbered = |p: &str| {
            name.strip_prefix(p)
                .is_some_and(|n| n.parse::<u32>().is_ok())
        };
        let ours = name.starts_with("Potoca_") || numbered("run") || numbered("vacuity");
        if !ours {
            return Err(format!(
                "refusing to replace {}: it holds {name}, which Potoca did not generate",
                dest.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn project(root: &Path) -> Project {
        Project {
            root: root.to_path_buf(),
            config: Config::default(),
        }
    }

    #[test]
    fn the_output_directory_is_inside_the_project() {
        for ok in [".potoca/out", "out", "./out/x"] {
            check_setting(ok).unwrap();
        }
        for bad in [
            "",
            ".",
            "..",
            "/tmp/x",
            "../x",
            "a/../../x",
            ".git",
            ".git/x",
        ] {
            assert!(check_setting(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_generated_models_are_replaced() {
        let t = tempfile::tempdir().unwrap();
        let p = project(t.path());
        let first = ModelDir::new(&p, "c").unwrap();
        std::fs::write(first.work().join("Potoca_c.tla"), "1").unwrap();
        std::fs::create_dir(first.work().join("run1")).unwrap();
        let (from, to) = first.publish().unwrap();
        assert!(!from.exists());
        let again = ModelDir::new(&p, "c").unwrap();
        std::fs::write(again.work().join("Potoca_c.tla"), "2").unwrap();
        again.publish().unwrap();
        assert_eq!(
            std::fs::read_to_string(to.join("Potoca_c.tla")).unwrap(),
            "2"
        );
        assert!(!to.join("run1").exists());

        std::fs::write(to.join("notes.txt"), "mine").unwrap();
        assert!(ModelDir::new(&p, "c").is_err());
        assert!(to.join("notes.txt").exists());
        for bad in ["", ".", "..", "../c", "a/b", "/c"] {
            assert!(ModelDir::new(&p, bad).is_err(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_not_followed() {
        use std::os::unix::fs::symlink;
        for link in [
            ".potoca",
            ".potoca/out",
            ".potoca/out/models",
            ".potoca/out/models/c",
        ] {
            let (t, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
            std::fs::write(other.path().join("keep"), "mine").unwrap();
            let at = t.path().join(link);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            symlink(other.path(), &at).unwrap();
            assert!(ModelDir::new(&project(t.path()), "c").is_err(), "{link}");
            let left = std::fs::read_dir(other.path()).unwrap().count();
            assert_eq!(left, 1, "{link}");
        }
        // A file is replaced, not written through.
        let t = tempfile::tempdir().unwrap();
        let (target, at) = (t.path().join("target"), t.path().join("last.json"));
        std::fs::write(&target, "mine").unwrap();
        symlink(&target, &at).unwrap();
        write(&at, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(&at).unwrap(), "new");
    }
}
