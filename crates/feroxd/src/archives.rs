//! Archives in the explorer: making a .zip, .tar.gz or .7z of things of a folder, and taking out what a .zip, .tar
//! (.gz, .bz2, .xz, .zst), .7z or .rar holds. The work is done by `bsdtar` (libarchive, package `libarchive-tools` on
//! Debian), run with the identity of the account (`setpriv`): what comes out of an archive belongs to that account,
//! and an archive made to harm can do nothing that account could not. `bsdtar` refuses by itself paths with `..`,
//! absolute paths and writing through links. RAR is only read: nothing free can write it.
//!
//! How far it is: the position `bsdtar` reached in the archive it reads (in `/proc/PID/fdinfo`), or the number of
//! things it wrote out of the number to write. A disk that fills up stops it (an archive that holds far more than it
//! weighs would otherwise fill the volume).

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// The kinds of archive that can be made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Zip,
    Tar,
    #[serde(rename = "tar.gz")]
    TarGz,
    #[serde(rename = "7z")]
    SevenZip,
}

impl Format {
    /// The end of the name of an archive of this kind.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::Tar => ".tar",
            Self::TarGz => ".tar.gz",
            Self::SevenZip => ".7z",
        }
    }

    /// The options of `bsdtar` that make it. Moderate compression: the NAS may be a slow processor with little
    /// memory (LZMA at its highest needs hundreds of megabytes).
    fn options(self) -> Vec<&'static str> {
        match self {
            Self::Zip => vec![
                "--format",
                "zip",
                "--options",
                "zip:compression=deflate,zip:compression-level=6",
            ],
            Self::Tar => vec!["--format", "pax"],
            Self::TarGz => vec![
                "--format",
                "pax",
                "--gzip",
                "--options",
                "gzip:compression-level=6",
            ],
            Self::SevenZip => vec![
                "--format",
                "7zip",
                "--options",
                "7zip:compression=lzma2,7zip:compression-level=3",
            ],
        }
    }
}

/// The ends of names of the archives that can be opened, longest first.
const READABLE: &[&str] = &[
    ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".txz", ".tzst", ".zip", ".7z",
    ".rar", ".tar",
];

/// The name of an archive without its end (`photos.tar.gz` → `photos`), or None when it is not one that can be
/// opened.
#[must_use]
pub fn stem_of(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    READABLE
        .iter()
        .find(|e| lower.ends_with(*e) && lower.len() > e.len())
        .map(|e| &name[..name.len() - e.len()])
}

/// How to run something as an account: `setpriv` with its numbers and groups, or nothing (the administrator of Feroxd,
/// which is not an account of the machine, works as the service does).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
}

fn command(id: &Identity, args: &[String]) -> Command {
    let mut c = match (id.uid, id.gid) {
        (Some(uid), Some(gid)) => {
            let mut c = Command::new("setpriv");
            c.arg(format!("--reuid={uid}"))
                .arg(format!("--regid={gid}"))
                .arg("--init-groups")
                .arg("--")
                .arg("bsdtar");
            c
        }
        _ => Command::new("bsdtar"),
    };
    c.args(args);
    c.env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8");
    c
}

/// The arguments to make `output` with `names` of the folder `dir`.
#[must_use]
pub fn create_args(format: Format, output: &Path, dir: &Path, names: &[String]) -> Vec<String> {
    let mut a = vec!["-c".to_owned(), "-v".to_owned()];
    a.extend(format.options().into_iter().map(str::to_owned));
    a.extend([
        "-f".to_owned(),
        output.display().to_string(),
        "-C".to_owned(),
        dir.display().to_string(),
        "--".to_owned(),
    ]);
    // a name that starts with "-" is not taken for an option, after "--"
    a.extend(names.iter().cloned());
    a
}

/// The arguments to take what `archive` holds out into `dest` (`replace`: files already there are replaced; without
/// it they are kept and what the archive has of them is skipped).
#[must_use]
pub fn extract_args(archive: &Path, dest: &Path, replace: bool) -> Vec<String> {
    let mut a = vec![
        "-x".to_owned(),
        "-v".to_owned(),
        "--no-same-owner".to_owned(),
        "--no-same-permissions".to_owned(),
        "--no-acls".to_owned(),
        "--no-xattrs".to_owned(),
        "--no-fflags".to_owned(),
    ];
    if !replace {
        a.push("-k".to_owned());
    }
    a.extend([
        "-f".to_owned(),
        archive.display().to_string(),
        "-C".to_owned(),
        dest.display().to_string(),
    ]);
    a
}

/// What a running job reports.
pub trait Report {
    fn progress(&self, percent: u8);
    fn line(&self, text: &str);
    fn cancelled(&self) -> bool;
}

/// How much room a file system must keep: the job stops below it.
fn floor_of(total: u64) -> u64 {
    (total / 50).max(256 * 1024 * 1024).min(total / 10)
}

/// The position `pid` reached in the file it has open at `path` (from `/proc/PID/fdinfo`).
fn position_in(pid: u32, path: &Path) -> Option<u64> {
    let fds = std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    for fd in fds.flatten() {
        if std::fs::read_link(fd.path()).ok().as_deref() == Some(path) {
            let info = std::fs::read_to_string(format!(
                "/proc/{pid}/fdinfo/{}",
                fd.file_name().to_string_lossy()
            ))
            .ok()?;
            return info
                .lines()
                .find_map(|l| l.strip_prefix("pos:"))
                .and_then(|v| v.trim().parse().ok());
        }
    }
    None
}

/// Why a job ended badly.
#[derive(Debug)]
pub enum JobError {
    /// `bsdtar` (or `setpriv`) is not there.
    Missing(String),
    /// Asked to stop.
    Cancelled,
    /// The disk was filling up.
    Full,
    /// `bsdtar` said no.
    Failed(String),
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(m) | Self::Failed(m) => f.write_str(m),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Full => f.write_str("stopped: the disk was filling up"),
        }
    }
}

/// Runs `bsdtar` with `args` as `id`, following it: progress from `reading` (the archive it reads, with its size) or
/// from the lines it writes out of `expected`, the room left where `room` is, a request to stop.
///
/// # Errors
/// See [`JobError`].
pub fn run(
    id: &Identity,
    args: &[String],
    reading: Option<(&Path, u64)>,
    expected: u64,
    room: &Path,
    report: &dyn Report,
) -> Result<(), JobError> {
    let mut child: Child = command(id, args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            JobError::Missing(format!(
                "{}: {e} (install libarchive-tools{})",
                if id.uid.is_some() {
                    "setpriv or bsdtar"
                } else {
                    "bsdtar"
                },
                if id.uid.is_some() {
                    " and util-linux"
                } else {
                    ""
                }
            ))
        })?;
    let pid = child.id();
    // the lines of bsdtar: one per thing written ("a name" or "x name"), and its messages
    let stderr = child.stderr.take();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let reader = std::thread::spawn(move || {
        if let Some(err) = stderr {
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        }
    });
    let mut done = 0u64;
    let mut messages: Vec<String> = Vec::new();
    let outcome = loop {
        while let Ok(line) = rx.try_recv() {
            if line.starts_with("a ") || line.starts_with("x ") {
                done += 1;
            } else if messages.len() < 20 {
                report.line(&line);
                messages.push(line);
            }
        }
        let percent = match reading {
            Some((path, size)) if size > 0 => {
                position_in(pid, path).map(|p| p.saturating_mul(100) / size)
            }
            _ if expected > 0 => Some(done.saturating_mul(100) / expected),
            _ => None,
        };
        if let Some(p) = percent {
            report.progress(u8::try_from(p.min(99)).unwrap_or(99));
        }
        if report.cancelled() {
            break Err(JobError::Cancelled);
        }
        if let Ok(st) = rustix::fs::statvfs(room) {
            let unit = if st.f_frsize == 0 {
                st.f_bsize
            } else {
                st.f_frsize
            };
            let total = st.f_blocks.saturating_mul(unit);
            if st.f_bavail.saturating_mul(unit) < floor_of(total) {
                break Err(JobError::Full);
            }
        }
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ok(()),
            Ok(Some(_)) => {
                let _ = reader.join();
                while let Ok(line) = rx.try_recv() {
                    if !(line.starts_with("a ") || line.starts_with("x ")) && messages.len() < 20 {
                        messages.push(line);
                    }
                }
                return Err(JobError::Failed(if messages.is_empty() {
                    "bsdtar failed".to_owned()
                } else {
                    messages.join("; ")
                }));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(250)),
            Err(e) => break Err(JobError::Failed(e.to_string())),
        }
    };
    if outcome.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = reader.join();
    if outcome.is_ok() {
        report.progress(100);
    }
    outcome
}

/// Is `bsdtar` there?
#[must_use]
pub fn available() -> bool {
    Command::new("bsdtar")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Streams a .zip of `names` of the folder `dir` to `out` (to download several things at once), as `id`.
///
/// # Errors
/// If `bsdtar` cannot be started or fails.
pub fn zip_to(
    id: &Identity,
    dir: &Path,
    names: &[String],
    out: &mut dyn std::io::Write,
) -> std::io::Result<()> {
    // stored without compression: fast on a small processor, and photos or videos do not get smaller anyway
    let mut args = vec![
        "-c".to_owned(),
        "--format".to_owned(),
        "zip".to_owned(),
        "--options".to_owned(),
        "zip:compression=store".to_owned(),
    ];
    args.extend([
        "-f".to_owned(),
        "-".to_owned(),
        "-C".to_owned(),
        dir.display().to_string(),
        "--".to_owned(),
    ]);
    args.extend(names.iter().cloned());
    let mut child = command(id, &args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdout) = child.stdout.take() {
        std::io::copy(&mut stdout, out)?;
    }
    let status = child.wait()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("bsdtar could not make the zip"))
    }
}

/// A path of the machine for a path of a share (both already checked by the caller).
#[must_use]
pub fn real(share_root: &str, path: &str) -> PathBuf {
    let p = path.trim_matches('/');
    if p.is_empty() {
        PathBuf::from(share_root)
    } else {
        Path::new(share_root).join(p)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn archives_are_known_by_the_end_of_their_name() {
        assert_eq!(stem_of("photos.zip"), Some("photos"));
        assert_eq!(stem_of("site.Tar.GZ"), Some("site"));
        assert_eq!(stem_of("x.7z"), Some("x"));
        assert_eq!(stem_of("old.rar"), Some("old"));
        assert_eq!(stem_of("notes.txt"), None);
        assert_eq!(stem_of(".zip"), None, "a name that is only an end");
    }

    #[test]
    fn the_commands_keep_names_apart_from_options_and_never_keep_owners() {
        let c = create_args(
            Format::Zip,
            Path::new("/s/.out.part"),
            Path::new("/s/dir"),
            &["-rf".to_owned(), "a b".to_owned()],
        );
        let dash = c.iter().position(|a| a == "--").unwrap();
        assert_eq!(&c[dash + 1..], ["-rf", "a b"]);
        assert!(c.contains(&"zip".to_owned()));
        let tar = create_args(
            Format::Tar,
            Path::new("/s/.o"),
            Path::new("/s"),
            &["a".to_owned()],
        );
        assert!(tar.contains(&"pax".to_owned()) && !tar.iter().any(|a| a.contains("gzip")));
        assert_eq!(Format::Tar.extension(), ".tar");
        let x = extract_args(Path::new("/s/a.zip"), Path::new("/s/a"), false);
        for must in ["--no-same-owner", "--no-same-permissions", "-k"] {
            assert!(x.contains(&must.to_owned()), "{must}");
        }
        assert!(!x.iter().any(|a| a == "-P"), "never absolute paths or ..");
        assert!(!extract_args(Path::new("/a"), Path::new("/b"), true).contains(&"-k".to_owned()));
        let id = Identity {
            uid: Some(1000),
            gid: Some(1000),
        };
        let cmd = command(&id, &x);
        assert_eq!(cmd.get_program(), "setpriv");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[..5],
            [
                "--reuid=1000",
                "--regid=1000",
                "--init-groups",
                "--",
                "bsdtar"
            ]
        );
    }

    #[test]
    fn the_room_kept_is_a_share_of_the_disk_within_bounds() {
        assert_eq!(floor_of(1000 * 1024 * 1024 * 1024), 20 * 1024 * 1024 * 1024);
        assert_eq!(floor_of(4 * 1024 * 1024 * 1024), 256 * 1024 * 1024);
        assert_eq!(
            floor_of(1024 * 1024 * 1024),
            1024 * 1024 * 1024 / 10,
            "a small disk keeps a tenth"
        );
    }
}
