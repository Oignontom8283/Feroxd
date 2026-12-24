//! Archives in the explorer: making a .zip, .tar.gz or .7z of things of a folder, and taking out what a .zip, .tar
//! (.gz, .bz2, .xz, .zst), .7z or .rar holds. The work is done by `bsdtar` (libarchive, package `libarchive-tools` on
//! Debian), run with the identity of the account (`setpriv`): what comes out of an archive belongs to that account,
//! and an archive made to harm can do nothing that account could not. `bsdtar` refuses by itself paths with `..`,
//! absolute paths and writing through links. RAR is only read: nothing free can write it.
//!
//! A ZIP can be locked with a password (`bsdtar` asks for it on a terminal of its own: a password is never put in the
//! arguments of a command, which every account of the machine can read). A 7z locked with a password, made or opened,
//! needs 7-Zip (Debian package `7zip`, optional), which reads the password on its standard input.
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
    #[serde(rename = "tar.xz")]
    TarXz,
    #[serde(rename = "tar.zst")]
    TarZst,
    #[serde(rename = "tar.bz2")]
    TarBz2,
    #[serde(rename = "7z")]
    SevenZip,
}

/// How hard an archive is squeezed: from not at all (`store`, ZIP and 7z only) to the most this NAS can afford.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Store,
    Fastest,
    Fast,
    #[default]
    Normal,
    Maximum,
}

/// The way a 7z archive is squeezed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Lzma2,
    Lzma,
    Ppmd,
    Bzip2,
    Deflate,
}

/// How an archive is locked with a password: AES-256 (strong; for ZIP, opened by 7-Zip, WinRAR, macOS… but not by
/// the explorer of Windows) or the old ZipCrypto (ZIP only; weak, but the explorer of Windows opens it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Encryption {
    Aes256,
    ZipCrypto,
}

/// What an archive is made with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub format: Format,
    pub level: Level,
    /// 7z only (LZMA2 when none).
    pub method: Option<Method>,
    /// ZIP or 7z: the password itself is given apart (see [`run`]), never in the arguments.
    pub encryption: Option<Encryption>,
    /// 7z with a password: the names of the files are locked too (nothing can be seen without the password).
    pub hide_names: bool,
}

#[cfg(test)]
impl Settings {
    /// The usual archive of a format: normal compression, no password.
    #[must_use]
    pub fn of(format: Format) -> Self {
        Self {
            format,
            level: Level::Normal,
            method: None,
            encryption: None,
            hide_names: false,
        }
    }
}

impl Format {
    /// The end of the name of an archive of this kind.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::Tar => ".tar",
            Self::TarGz => ".tar.gz",
            Self::TarXz => ".tar.xz",
            Self::TarZst => ".tar.zst",
            Self::TarBz2 => ".tar.bz2",
            Self::SevenZip => ".7z",
        }
    }
}

/// The options of `bsdtar` that make an archive with these settings. The highest levels stay within what a NAS with
/// little memory can do: LZMA (7z, xz) stops at preset 6 (about 100 MB to compress; 9 would need 700 MB).
///
/// # Errors
/// A setting the format does not have (a method outside 7z, a password outside ZIP, no compression for a tar that
/// is compressed, any level for a plain tar).
pub fn options(s: Settings) -> Result<Vec<String>, String> {
    let level = |fastest: u8, fast: u8, normal: u8, maximum: u8| match s.level {
        Level::Store => 0,
        Level::Fastest => fastest,
        Level::Fast => fast,
        Level::Normal => normal,
        Level::Maximum => maximum,
    };
    if s.method.is_some() && s.format != Format::SevenZip {
        return Err("only a 7z archive has a choice of method".to_owned());
    }
    match (s.encryption, s.format) {
        (None, _) | (Some(_), Format::Zip) | (Some(Encryption::Aes256), Format::SevenZip) => {}
        (Some(Encryption::ZipCrypto), Format::SevenZip) => {
            return Err("a 7z archive is locked with AES-256 only".to_owned());
        }
        (Some(_), _) => {
            return Err("only a ZIP or a 7z archive can be locked with a password".to_owned());
        }
    }
    if s.hide_names && !(s.format == Format::SevenZip && s.encryption.is_some()) {
        return Err("only a 7z archive with a password can hide the names of its files".to_owned());
    }
    let compressed_tar = matches!(
        s.format,
        Format::TarGz | Format::TarXz | Format::TarZst | Format::TarBz2
    );
    if s.level == Level::Store && compressed_tar {
        return Err("a compressed tar is always compressed: choose a plain tar".to_owned());
    }
    if s.format == Format::Tar && s.level != Level::Normal {
        return Err("a plain tar is not compressed".to_owned());
    }
    let o = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    Ok(match s.format {
        Format::Zip => {
            let mut opts = if s.level == Level::Store {
                "zip:compression=store".to_owned()
            } else {
                format!(
                    "zip:compression=deflate,zip:compression-level={}",
                    level(1, 3, 6, 9)
                )
            };
            match s.encryption {
                Some(Encryption::Aes256) => opts.push_str(",zip:encryption=aes256"),
                Some(Encryption::ZipCrypto) => opts.push_str(",zip:encryption=zipcrypt"),
                None => {}
            }
            vec!["--format".into(), "zip".into(), "--options".into(), opts]
        }
        Format::Tar => o(&["--format", "pax"]),
        Format::TarGz => vec![
            "--format".into(),
            "pax".into(),
            "--gzip".into(),
            "--options".into(),
            format!("gzip:compression-level={}", level(1, 3, 6, 9)),
        ],
        Format::TarXz => vec![
            "--format".into(),
            "pax".into(),
            "--xz".into(),
            "--options".into(),
            format!("xz:compression-level={}", level(0, 1, 3, 6)),
        ],
        Format::TarZst => vec![
            "--format".into(),
            "pax".into(),
            "--zstd".into(),
            "--options".into(),
            format!("zstd:compression-level={}", level(1, 3, 9, 19)),
        ],
        Format::TarBz2 => vec![
            "--format".into(),
            "pax".into(),
            "--bzip2".into(),
            "--options".into(),
            format!("bzip2:compression-level={}", level(1, 3, 6, 9)),
        ],
        Format::SevenZip => {
            let opts = if s.level == Level::Store {
                "7zip:compression=store".to_owned()
            } else {
                let method = match s.method.unwrap_or(Method::Lzma2) {
                    Method::Lzma2 => "lzma2",
                    Method::Lzma => "lzma1",
                    Method::Ppmd => "ppmd",
                    Method::Bzip2 => "bzip2",
                    Method::Deflate => "deflate",
                };
                let lzma = matches!(s.method, None | Some(Method::Lzma2 | Method::Lzma));
                let n = if lzma {
                    level(1, 2, 3, 6)
                } else {
                    level(1, 3, 6, 9)
                };
                format!("7zip:compression={method},7zip:compression-level={n}")
            };
            vec!["--format".into(), "7zip".into(), "--options".into(), opts]
        }
    })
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

/// The program that does a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tool {
    Bsdtar,
    /// 7-Zip, by the name it has on this machine (`7z` on Debian 13, `7zz` on Debian 12).
    SevenZip(String),
}

impl Tool {
    fn program(&self) -> &str {
        match self {
            Self::Bsdtar => "bsdtar",
            Self::SevenZip(p) => p,
        }
    }
}

/// A job: the program, its arguments, the folder it runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub tool: Tool,
    pub args: Vec<String>,
    pub cwd: Option<std::path::PathBuf>,
}

const SEARCH_PATH: [&str; 3] = ["/usr/local/bin", "/usr/bin", "/bin"];

/// 7-Zip, when it is installed.
#[must_use]
pub fn sevenzip() -> Option<String> {
    ["7z", "7zz"]
        .iter()
        .find(|p| SEARCH_PATH.iter().any(|d| Path::new(d).join(p).is_file()))
        .map(|p| (*p).to_owned())
}

fn command(id: &Identity, program: &str, args: &[String]) -> Command {
    let mut c = match (id.uid, id.gid) {
        (Some(uid), Some(gid)) => {
            // as the account, with nothing more than any account has: no capabilities, nothing to gain, and no network
            // (an archive is data: whatever it makes the tool do, it reaches nothing but the files of the account)
            let mut c = Command::new("unshare");
            c.args(["--net", "--ipc", "--uts", "--", "setpriv"])
                .arg(format!("--reuid={uid}"))
                .arg(format!("--regid={gid}"))
                .arg("--init-groups")
                .args(["--no-new-privs", "--inh-caps=-all", "--bounding-set=-all"])
                .arg("--")
                .arg(program);
            c
        }
        _ => Command::new(program),
    };
    c.args(args);
    c.env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8");
    c
}

/// A name of the folder to archive, written so that the tool takes it for a name: `bsdtar` reads `-C dir` and `@archive`
/// among the names even after `--`, and 7-Zip reads `@list`.
fn plain_name(name: &str) -> String {
    if name.starts_with(['-', '@']) {
        format!("./{name}")
    } else {
        name.to_owned()
    }
}

/// The arguments to make `output` with `names` of the folder `dir`.
///
/// # Errors
/// Settings the format does not have (see [`options`]).
pub fn create_args(
    settings: Settings,
    output: &Path,
    dir: &Path,
    names: &[String],
) -> Result<Vec<String>, String> {
    if settings.format == Format::SevenZip && settings.encryption.is_some() {
        return Err("a 7z archive with a password is made by 7-Zip".to_owned());
    }
    let mut a = vec!["-c".to_owned(), "-v".to_owned()];
    a.extend(options(settings)?);
    a.extend([
        "-f".to_owned(),
        output.display().to_string(),
        "-C".to_owned(),
        dir.display().to_string(),
        "--".to_owned(),
    ]);
    a.extend(names.iter().map(|n| plain_name(n)));
    Ok(a)
}

/// The job that makes `output` with `names` of the folder `dir`: `bsdtar`, or 7-Zip (`sevenzip`, its program) for a
/// 7z with a password.
///
/// # Errors
/// Settings the format does not have, or a 7z with a password without 7-Zip.
pub fn create_job(
    settings: Settings,
    output: &Path,
    dir: &Path,
    names: &[String],
    sevenzip: Option<&str>,
) -> Result<Job, String> {
    options(settings)?;
    if !(settings.format == Format::SevenZip && settings.encryption.is_some()) {
        return Ok(Job {
            tool: Tool::Bsdtar,
            args: create_args(settings, output, dir, names)?,
            cwd: None,
        });
    }
    let program =
        sevenzip.ok_or("a 7z archive with a password needs the tool 7-Zip (Settings, Services)")?;
    let mut a: Vec<String> = ["a", "-t7z", "-p", "-mmt=2"].map(str::to_owned).to_vec();
    match settings.level {
        Level::Store => a.push("-mx=0".to_owned()),
        level => {
            let (mx, small_dict) = match level {
                Level::Fastest => (1, false),
                Level::Fast => (3, false),
                _ if level == Level::Normal => (5, true),
                _ => (7, true),
            };
            let method = match settings.method.unwrap_or(Method::Lzma2) {
                // within the memory of a small NAS, as with bsdtar
                Method::Lzma2 if small_dict => "LZMA2:d=16m",
                Method::Lzma2 => "LZMA2",
                Method::Lzma if small_dict => "LZMA:d=16m",
                Method::Lzma => "LZMA",
                Method::Ppmd => "PPMd:mem=64m",
                Method::Bzip2 => "BZip2",
                Method::Deflate => "Deflate",
            };
            a.push(format!("-mx={mx}"));
            a.push(format!("-m0={method}"));
        }
    }
    if settings.hide_names {
        a.push("-mhe=on".to_owned());
    }
    // its lines on the error output (one "+ name" a file), no progress bar, names never taken for wildcards
    // -snl: a link is kept as a link, never replaced by what it points to
    a.extend(
        [
            "-snl", "-bb1", "-bso2", "-bse2", "-bsp0", "-y", "-spd", "--",
        ]
        .map(str::to_owned),
    );
    a.push(output.display().to_string());
    a.extend(names.iter().map(|n| plain_name(n)));
    Ok(Job {
        tool: Tool::SevenZip(program.to_owned()),
        args: a,
        cwd: Some(dir.to_path_buf()),
    })
}

/// Whether a file is a 7z archive, by its name.
#[must_use]
pub fn is_7z(archive: &Path) -> bool {
    archive
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("7z"))
}

/// The job that takes what `archive` holds out into `dest`: 7-Zip for a 7z when it is there (`bsdtar` cannot open a
/// 7z locked with a password), `bsdtar` for everything else.
#[must_use]
pub fn extract_job(archive: &Path, dest: &Path, replace: bool, sevenzip: Option<&str>) -> Job {
    match sevenzip {
        Some(program) if is_7z(archive) => {
            let mut a = vec![
                "x".to_owned(),
                format!("-o{}", dest.display()),
                if replace { "-aoa" } else { "-aos" }.to_owned(),
            ];
            a.extend(["-bb1", "-bso2", "-bse2", "-bsp0", "-y", "-spd", "--"].map(str::to_owned));
            a.push(archive.display().to_string());
            Job {
                tool: Tool::SevenZip(program.to_owned()),
                args: a,
                cwd: None,
            }
        }
        _ => Job {
            tool: Tool::Bsdtar,
            args: extract_args(archive, dest, replace),
            cwd: None,
        },
    }
}

/// Before a ZIP is opened by `bsdtar`: whether it needs a password and whether `password` is the right one, tried on
/// its first locked file read to nothing. `bsdtar` given a wrong password would leave empty files behind, which a
/// second try (keeping what is there) would then keep.
///
/// # Errors
/// [`JobError::Password`] when the password is missing or wrong; what running `bsdtar` may give.
pub fn check_zip_password(id: &Identity, archive: &Path, password: &str) -> Result<(), JobError> {
    let locked = std::fs::File::open(archive)
        .ok()
        .and_then(|mut f| crate::zipdir::first_locked(&mut f));
    let Some(name) = locked else {
        return Ok(());
    };
    if password.is_empty() {
        return Err(JobError::Password(false));
    }
    struct Quiet;
    impl Report for Quiet {
        fn progress(&self, _: u8) {}
        fn line(&self, _: &str) {}
        fn cancelled(&self) -> bool {
            false
        }
    }
    let job = Job {
        tool: Tool::Bsdtar,
        args: vec![
            "-x".to_owned(),
            "-O".to_owned(),
            "-f".to_owned(),
            archive.display().to_string(),
            "--".to_owned(),
            name,
        ],
        cwd: None,
    };
    let room = archive.parent().unwrap_or(Path::new("/"));
    match run(id, &job, Some(password), None, 0, room, &Quiet) {
        // the room left does not matter: nothing is written
        Ok(()) | Err(JobError::Full) => Ok(()),
        Err(e) => Err(e),
    }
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
    /// The archive is locked: no password was given (false), or a wrong one (true).
    Password(bool),
    /// `bsdtar` said no.
    Failed(String),
}

/// What a job locked by a password ends with (the explorer asks for the password when it reads it).
pub const PASSWORD_NEEDED: &str = "this archive is protected by a password";
/// What a job given a wrong password ends with.
pub const WRONG_PASSWORD: &str = "wrong password";

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(m) | Self::Failed(m) => f.write_str(m),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Full => f.write_str("stopped: the disk was filling up"),
            Self::Password(false) => f.write_str(PASSWORD_NEEDED),
            Self::Password(true) => f.write_str(WRONG_PASSWORD),
        }
    }
}

/// The same command in a session of its own whose terminal is `tty` (`setsid --ctty`): `bsdtar` asks for a password
/// only on its terminal, and a password never goes in the arguments, which every account of the machine can read.
fn on_terminal(c: &Command) -> Command {
    let mut t = Command::new("setsid");
    t.arg("--ctty")
        .arg("--")
        .arg(c.get_program())
        .args(c.get_args());
    t.env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("LC_ALL", "C.UTF-8");
    t
}

/// A new pseudo-terminal: its master side (to read what is asked and to answer) and its other side (given to the
/// command), which belongs to `uid` so that the account the command runs as can use it.
pub(crate) fn terminal(uid: Option<u32>) -> std::io::Result<(std::fs::File, std::os::fd::OwnedFd)> {
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let other = rustix::fs::open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    if let Some(uid) = uid {
        rustix::fs::fchown(&other, Some(rustix::fs::Uid::from_raw(uid)), None)?;
    }
    Ok((std::fs::File::from(master), other))
}

/// What the terminal of a job saw: no question, a question with no password to give, or the question asked again
/// after the password (a wrong one).
const ASKED_NOTHING: u8 = 0;
const ASKED_WITHOUT: u8 = 1;
const ASKED_AGAIN: u8 = 2;

/// Gives the password the first time the terminal asks for it ("Enter passphrase:"). Asked with no password to give,
/// or asked again (a wrong one), it hangs up: `bsdtar` would otherwise ask forever. What happened goes in `asked`.
fn answer(
    mut master: std::fs::File,
    password: String,
    asked: std::sync::Arc<std::sync::atomic::AtomicU8>,
) {
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;
    std::thread::spawn(move || {
        let mut seen = String::new();
        let mut answered = false;
        let mut buf = [0u8; 256];
        loop {
            match master.read(&mut buf) {
                Ok(0) | Err(_) => return,
                Ok(n) => {
                    seen.push_str(&String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase());
                    if !seen.contains("passphrase") {
                        // only the end can hold the start of the question
                        if seen.len() > 64 {
                            let cut = (seen.len() - 32..seen.len())
                                .find(|&i| seen.is_char_boundary(i))
                                .unwrap_or(0);
                            seen.drain(..cut);
                        }
                        continue;
                    }
                    seen.clear();
                    if !answered && !password.is_empty() {
                        if master
                            .write_all(format!("{password}\n").as_bytes())
                            .is_err()
                        {
                            return;
                        }
                        answered = true;
                        continue;
                    }
                    asked.store(
                        if answered { ASKED_AGAIN } else { ASKED_WITHOUT },
                        Ordering::SeqCst,
                    );
                    // the end of the terminal: the question fails, the job ends
                    return;
                }
            }
        }
    });
}

/// Runs a job as `id`, following it: progress from `reading` (the archive it reads, with its size) or from the lines
/// it writes out of `expected`, the room left where `room` is, a request to stop. `password`: typed on a terminal of
/// its own when `bsdtar` asks for it (an empty one: nothing to give, the job then ends saying it needs one), or given
/// on the standard input of 7-Zip.
///
/// # Errors
/// See [`JobError`].
pub fn run(
    id: &Identity,
    job: &Job,
    password: Option<&str>,
    reading: Option<(&Path, u64)>,
    expected: u64,
    room: &Path,
    report: &dyn Report,
) -> Result<(), JobError> {
    let program = job.tool.program();
    let mut give: Option<String> = None;
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(ASKED_NOTHING));
    let (mut cmd, stdin) = match (&job.tool, password) {
        (Tool::Bsdtar, Some(p)) => {
            let (master, other) =
                terminal(id.uid).map_err(|e| JobError::Failed(format!("no terminal: {e}")))?;
            answer(master, p.to_owned(), asked.clone());
            (
                on_terminal(&command(id, program, &job.args)),
                Stdio::from(other),
            )
        }
        (Tool::SevenZip(_), Some(p)) if !p.is_empty() => {
            give = Some(format!("{p}\n"));
            (command(id, program, &job.args), Stdio::piped())
        }
        _ => (command(id, program, &job.args), Stdio::null()),
    };
    if let Some(dir) = &job.cwd {
        cmd.current_dir(dir);
    }
    let spawned = cmd
        .stdin(stdin)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    // the command keeps the other side of the terminal: once only the child has it, the answers end with the child
    drop(cmd);
    let mut child: Child = spawned.map_err(|e| {
        JobError::Missing(match &job.tool {
            Tool::Bsdtar => format!(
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
            ),
            Tool::SevenZip(_) => format!("{program}: {e} (install 7zip)"),
        })
    })?;
    if let (Some(line), Some(mut input)) = (give, child.stdin.take()) {
        use std::io::Write;
        // read once, when 7-Zip needs it; then the end of the input (asked again, it gets nothing)
        let _ = input.write_all(line.as_bytes());
    }
    let pid = child.id();
    // the lines of the job: one per thing written ("a name", "x name"; with 7-Zip "+ name", "- name"), and its
    // messages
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
            if is_progress(&line) {
                done += 1;
            } else if worth_saying(&job.tool, &line) && messages.len() < 20 {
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
                    if !is_progress(&line) && worth_saying(&job.tool, &line) && messages.len() < 20
                    {
                        messages.push(line);
                    }
                }
                match asked.load(std::sync::atomic::Ordering::SeqCst) {
                    ASKED_WITHOUT => return Err(JobError::Password(false)),
                    ASKED_AGAIN => return Err(JobError::Password(true)),
                    _ => {}
                }
                if messages.iter().any(|m| about_password(m)) {
                    return Err(JobError::Password(password.is_some_and(|p| !p.is_empty())));
                }
                return Err(JobError::Failed(if messages.is_empty() {
                    format!("{program} failed")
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

fn is_progress(line: &str) -> bool {
    ["a ", "x ", "+ ", "- "].iter().any(|p| line.starts_with(p))
}

/// Whether a line of the job says something (7-Zip writes its name, the files it scans, a summary…).
fn worth_saying(tool: &Tool, line: &str) -> bool {
    let line = line.trim();
    if line.is_empty() {
        return false;
    }
    match tool {
        Tool::Bsdtar => true,
        Tool::SevenZip(_) => {
            let lower = line.to_ascii_lowercase();
            [
                "error",
                "warning",
                "cannot",
                "can't",
                "wrong password",
                "break signaled",
            ]
            .iter()
            .any(|w| lower.contains(w))
                && !lower.starts_with("enter password")
        }
    }
}

/// Whether a message says the archive is locked (by `bsdtar` or 7-Zip).
fn about_password(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("passphrase")
        || lower.contains("wrong password")
        || lower.contains("encrypted")
        || lower.contains("break signaled")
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
    args.extend(names.iter().map(|n| plain_name(n)));
    let mut child = command(id, "bsdtar", &args)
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
    fn a_name_that_looks_like_an_option_or_a_list_stays_a_name() {
        assert_eq!(plain_name("-C.."), "./-C..");
        assert_eq!(plain_name("@x"), "./@x");
        assert_eq!(plain_name("photos"), "photos");
        let args = create_args(
            Settings::of(Format::Zip),
            Path::new("/o.zip"),
            Path::new("/s"),
            &["-C..".to_owned(), "B".to_owned()],
        )
        .unwrap();
        assert_eq!(&args[args.len() - 2..], ["./-C..", "B"]);
    }

    #[test]
    fn the_commands_keep_names_apart_from_options_and_never_keep_owners() {
        let c = create_args(
            Settings::of(Format::Zip),
            Path::new("/s/.out.part"),
            Path::new("/s/dir"),
            &["-rf".to_owned(), "a b".to_owned()],
        )
        .unwrap();
        let dash = c.iter().position(|a| a == "--").unwrap();
        assert_eq!(&c[dash + 1..], ["./-rf", "a b"]);
        assert!(c.contains(&"zip".to_owned()));
        let tar = create_args(
            Settings::of(Format::Tar),
            Path::new("/s/.o"),
            Path::new("/s"),
            &["a".to_owned()],
        )
        .unwrap();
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
        let cmd = command(&id, "bsdtar", &x);
        assert_eq!(cmd.get_program(), "unshare");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            &args[..11],
            [
                "--net",
                "--ipc",
                "--uts",
                "--",
                "setpriv",
                "--reuid=1000",
                "--regid=1000",
                "--init-groups",
                "--no-new-privs",
                "--inh-caps=-all",
                "--bounding-set=-all"
            ]
        );
        assert_eq!(args[11..13], ["--", "bsdtar"]);
    }

    #[test]
    fn each_format_takes_only_the_settings_it_has() {
        let with = |format, level, method, encryption| {
            options(Settings {
                format,
                level,
                method,
                encryption,
                hide_names: false,
            })
            .map(|v| v.join(" "))
        };
        assert_eq!(
            with(Format::Zip, Level::Store, None, Some(Encryption::Aes256)).unwrap(),
            "--format zip --options zip:compression=store,zip:encryption=aes256"
        );
        assert!(
            with(
                Format::Zip,
                Level::Maximum,
                None,
                Some(Encryption::ZipCrypto)
            )
            .unwrap()
            .ends_with("zip:compression-level=9,zip:encryption=zipcrypt")
        );
        assert!(
            with(Format::SevenZip, Level::Maximum, None, None)
                .unwrap()
                .ends_with("7zip:compression=lzma2,7zip:compression-level=6"),
            "LZMA kept within the memory of a small NAS"
        );
        assert!(
            with(Format::SevenZip, Level::Maximum, Some(Method::Ppmd), None)
                .unwrap()
                .ends_with("7zip:compression=ppmd,7zip:compression-level=9")
        );
        assert!(
            with(Format::TarZst, Level::Maximum, None, None)
                .unwrap()
                .contains("--zstd --options zstd:compression-level=19")
        );
        assert!(with(Format::TarXz, Level::Store, None, None).is_err());
        assert!(with(Format::Tar, Level::Maximum, None, None).is_err());
        assert!(with(Format::Zip, Level::Normal, Some(Method::Lzma), None).is_err());
        assert!(
            with(
                Format::SevenZip,
                Level::Normal,
                None,
                Some(Encryption::Aes256)
            )
            .is_ok()
        );
        assert!(
            with(
                Format::SevenZip,
                Level::Normal,
                None,
                Some(Encryption::ZipCrypto)
            )
            .is_err()
        );
        assert!(with(Format::TarGz, Level::Normal, None, Some(Encryption::Aes256)).is_err());
        assert_eq!(Format::TarBz2.extension(), ".tar.bz2");
    }

    #[test]
    fn a_locked_7z_is_made_by_7zip_and_never_holds_the_password() {
        let locked = Settings {
            format: Format::SevenZip,
            level: Level::Maximum,
            method: None,
            encryption: Some(Encryption::Aes256),
            hide_names: true,
        };
        let names = ["-rf".to_owned(), "a*b".to_owned()];
        let out = Path::new("/s/.x.7z.part");
        assert!(
            create_job(locked, out, Path::new("/s/d"), &names, None).is_err(),
            "no 7-Zip"
        );
        let job = create_job(locked, out, Path::new("/s/d"), &names, Some("7zz")).unwrap();
        assert_eq!(job.tool, Tool::SevenZip("7zz".to_owned()));
        assert_eq!(job.cwd.as_deref(), Some(Path::new("/s/d")));
        for must in ["-p", "-mhe=on", "-mx=7", "-m0=LZMA2:d=16m", "-spd"] {
            assert!(
                job.args.contains(&must.to_owned()),
                "{must}: {:?}",
                job.args
            );
        }
        let dash = job.args.iter().position(|a| a == "--").unwrap();
        assert_eq!(&job.args[dash + 1..], ["/s/.x.7z.part", "./-rf", "a*b"]);
        // without a password, bsdtar as before; a ZIP with one too
        let plain = create_job(
            Settings::of(Format::SevenZip),
            out,
            Path::new("/s"),
            &names,
            Some("7z"),
        )
        .unwrap();
        assert_eq!(plain.tool, Tool::Bsdtar);
        let zip = Settings {
            encryption: Some(Encryption::ZipCrypto),
            ..Settings::of(Format::Zip)
        };
        assert_eq!(
            create_job(zip, out, Path::new("/s"), &names, Some("7z"))
                .unwrap()
                .tool,
            Tool::Bsdtar
        );
        // a 7z is opened by 7-Zip when it is there
        let x = extract_job(Path::new("/s/a.7Z"), Path::new("/s/a"), false, Some("7z"));
        assert_eq!(x.tool, Tool::SevenZip("7z".to_owned()));
        assert!(x.args.contains(&"-o/s/a".to_owned()) && x.args.contains(&"-aos".to_owned()));
        assert_eq!(x.args.last().unwrap(), "/s/a.7Z");
        assert_eq!(
            extract_job(Path::new("/s/a.7z"), Path::new("/s/a"), true, None).tool,
            Tool::Bsdtar
        );
        assert_eq!(
            extract_job(Path::new("/s/a.zip"), Path::new("/s/a"), true, Some("7z")).tool,
            Tool::Bsdtar
        );
    }

    #[test]
    fn the_messages_of_a_locked_archive_are_told_apart() {
        assert!(about_password(
            "a.txt: Too many incorrect passphrases: Unknown error -1"
        ));
        assert!(about_password(
            "ERROR: Data Error in encrypted file. Wrong password? : a.txt"
        ));
        assert!(!about_password("Damaged archive"));
        let sz = Tool::SevenZip("7z".to_owned());
        assert!(!worth_saying(
            &sz,
            "7-Zip (z) 26.02 (x64) : Copyright (c) 1999-2026 Igor Pavlov"
        ));
        assert!(!worth_saying(&sz, "Enter password (will not be echoed):"));
        assert!(worth_saying(&sz, "ERROR: /tmp/x.7z"));
        assert!(
            is_progress("+ src/a.txt")
                && is_progress("x a.txt")
                && !is_progress("Everything is Ok")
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
