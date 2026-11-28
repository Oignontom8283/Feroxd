//! Writing files safely.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

/// Writes a file so that nobody ever sees it half written: the content goes to a file beside it, which then
/// replaces the old one in one step. Missing directories are created. `mode` (Unix permissions) is given to the
/// new file.
///
/// # Errors
/// If the directory or the file cannot be created or written.
pub fn write_atomic(path: &Path, content: &str, mode: u32) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".feroxd-tmp");
    let tmp = path.with_file_name(name);
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let result = (|| {
        let mut file = options.open(&tmp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Writes a file that only its owner can read.
///
/// # Errors
/// If the directory or the file cannot be created or written.
pub fn write_private(path: &Path, content: &str) -> io::Result<()> {
    write_atomic(path, content, 0o600)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_whole_and_nothing_is_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a").join("b.conf");
        write_atomic(&path, "first", 0o644).unwrap();
        write_atomic(&path, "second", 0o644).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "second");
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[cfg(unix)]
    #[test]
    fn the_requested_permissions_are_applied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join("secret");
        let public = dir.path().join("public");
        write_private(&private, "x").unwrap();
        write_atomic(&public, "x", 0o644).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&private), 0o600);
        assert_eq!(mode(&public), 0o644);
    }

    #[test]
    fn a_failure_leaves_the_old_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        // the target is a directory: the final replacement fails
        let target = dir.path().join("target");
        fs::create_dir(&target).unwrap();
        assert!(write_atomic(&target, "x", 0o644).is_err());
        assert!(target.is_dir());
        assert!(!dir.path().join("target.feroxd-tmp").exists());
    }
}
