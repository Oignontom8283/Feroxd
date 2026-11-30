//! The running service and the command line: where the service says it runs, and how a command asks it to read its
//! files again (`feroxd reload`, the usual `SIGHUP` of a Unix service).

use std::path::{Path, PathBuf};

/// Where the running service writes its process number.
#[must_use]
pub fn pid_file(state_dir: &Path) -> PathBuf {
    state_dir.join("feroxd.pid")
}

/// Writes the process number of the running service.
///
/// # Errors
/// If the folder cannot be written.
pub fn write_pid(state_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    std::fs::write(pid_file(state_dir), format!("{}\n", std::process::id()))
}

/// Removes the process number when the service stops.
pub fn forget_pid(state_dir: &Path) {
    let _ = std::fs::remove_file(pid_file(state_dir));
}

/// What happened when the running service was asked to reload.
#[derive(Debug, PartialEq, Eq)]
pub enum Reached {
    /// It was told.
    Told(u32),
    /// No service runs (no process number, or it is not Feroxd any more).
    NotRunning,
}

/// The process number of the running service, if one runs: the number is checked to be a Feroxd process, so that an
/// old file never makes Feroxd signal another program.
#[must_use]
pub fn running(state_dir: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(pid_file(state_dir)).ok()?;
    let pid: u32 = text.trim().parse().ok()?;
    let name = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    (name.trim() == "feroxd" && pid != std::process::id()).then_some(pid)
}

/// Asks the running service to read its files again.
///
/// # Errors
/// If the signal cannot be sent (not allowed).
#[cfg(unix)]
pub fn ask_reload(state_dir: &Path) -> Result<Reached, String> {
    let Some(pid) = running(state_dir) else {
        return Ok(Reached::NotRunning);
    };
    let process = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| format!("{pid} is not a process number"))?;
    rustix::process::kill_process(process, rustix::process::Signal::HUP)
        .map_err(|e| format!("cannot signal the service ({pid}): {e}"))?;
    Ok(Reached::Told(pid))
}

/// Without Unix signals there is nothing to tell.
#[cfg(not(unix))]
pub fn ask_reload(_state_dir: &Path) -> Result<Reached, String> {
    Ok(Reached::NotRunning)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn an_old_process_number_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(running(dir.path()), None, "no file");
        std::fs::write(pid_file(dir.path()), "1\n").unwrap();
        assert_eq!(running(dir.path()), None, "process 1 is not Feroxd");
        std::fs::write(pid_file(dir.path()), "nonsense\n").unwrap();
        assert_eq!(running(dir.path()), None);
        assert_eq!(ask_reload(dir.path()).unwrap(), Reached::NotRunning);
        write_pid(dir.path()).unwrap();
        assert_eq!(
            running(dir.path()),
            None,
            "this process is the test, not a service"
        );
        forget_pid(dir.path());
        assert!(!pid_file(dir.path()).exists());
    }
}
