//! iSCSI targets: a disk image of a volume, given over the network as a disk (a LUN) to one or several machines. The
//! iSCSI server is the one of the Linux kernel (LIO), driven with `targetcli` (`targetcli-fb` on Debian).
//!
//! Only image files are given, `/srv/volumes/VOLUME/iscsi/NAME.img`: never a disk, a partition or an array. The list is
//! kept in a private file of the state folder and applied to the kernel, which forgets everything when the machine
//! stops. The targets made by hand with `targetcli` are left alone.

use feroxd_sys::exec::Runner;
use std::fs;
use std::io;
use std::net::IpAddr;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// The port of iSCSI.
pub const PORT: u16 = 3260;
/// The unit that holds the targets of the machine: stopping it takes them all away.
const UNIT: &str = "rtslib-fb-targetctl";
const PROGRAM: &str = "/usr/bin/targetcli";
/// The folder of a volume that holds the images.
const FOLDER: &str = "iscsi";
const CONFIGFS: &str = "/sys/kernel/config/target";
const MODULES: [&str; 3] = ["target_core_mod", "target_core_file", "iscsi_target_mod"];
const MODULES_FILE: &str = "/etc/modules-load.d/feroxd-iscsi.conf";
const MAX_TARGETS: usize = 32;
const MAX_INITIATORS: usize = 32;
const MIB: u64 = 1024 * 1024;
const MAX_SIZE: u64 = 16 * 1024 * 1024 * MIB;
/// Windows takes secrets of 12 to 16 characters.
const SECRET_LENGTH: usize = 16;

/// One change at a time: two would undo each other's work in the kernel.
static CHANGES: Mutex<()> = Mutex::new(());

/// One target.
#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    /// `a-z`, `0-9` and `-`.
    pub name: String,
    /// Its name on the network.
    pub iqn: String,
    /// The image.
    pub file: PathBuf,
    /// The size of the disk, in bytes.
    pub size: u64,
    /// The serial number of the disk: machines recognise the disk by it, so it never changes.
    pub serial: String,
    /// The machines that may connect (their IQN). Empty: any machine that knows the password.
    pub initiators: Vec<String>,
    /// CHAP.
    pub user: String,
    pub secret: String,
    pub enabled: bool,
}

/// What is asked for a new target.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub name: String,
    pub volume: String,
    /// In bytes. Not used with `existing`.
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub initiators: Vec<String>,
    /// Lets any machine connect (with the password) when `initiators` is empty.
    #[serde(default)]
    pub allow_any: bool,
    /// The CHAP user (the name of the target if empty).
    #[serde(default)]
    pub user: String,
    /// Uses the image that is already there instead of making one.
    #[serde(default)]
    pub existing: bool,
}

/// What people see of a target: everything but its password.
#[derive(Debug, serde::Serialize)]
pub struct View {
    pub name: String,
    pub iqn: String,
    pub file: String,
    pub size: u64,
    /// The room the image takes on its volume (`None`: there is no image).
    pub used: Option<u64>,
    pub initiators: Vec<String>,
    pub user: String,
    pub enabled: bool,
    /// Is it served now?
    pub served: bool,
    /// The machines connected now.
    pub connected: Vec<String>,
}

/// What a change gave.
#[derive(Debug, Default, serde::Serialize)]
pub struct Made {
    pub iqn: String,
    pub user: String,
    /// The password, shown this once.
    pub secret: String,
    pub warning: Option<String>,
}

fn check_name(name: &str) -> Result<(), String> {
    let good = (1..=32).contains(&name.len())
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if good { Ok(()) } else { Err("the name is 1 to 32 characters: a-z, 0-9 and -".to_owned()) }
}

fn check_volume(volume: &str) -> Result<(), String> {
    let good = (1..=64).contains(&volume.len())
        && !volume.starts_with(['.', '-'])
        && volume.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if good { Ok(()) } else { Err(format!("{volume:?} is not the name of a volume")) }
}

fn check_user(user: &str) -> Result<(), String> {
    let good = (1..=64).contains(&user.len())
        && user.bytes().all(|b| b.is_ascii_alphanumeric() || b".:-".contains(&b));
    if good { Ok(()) } else { Err("the CHAP user is 1 to 64 characters: a-z, A-Z, 0-9 and . : -".to_owned()) }
}

/// Checks the name of a machine (`iqn.2004-10.com.example:host`) and puts it in small letters.
fn check_initiator(text: &str) -> Result<String, String> {
    let iqn = text.trim().to_ascii_lowercase();
    let parts = iqn.strip_prefix("iqn.").and_then(|r| r.split_once('.'));
    let good = iqn.len() <= 223
        && iqn.bytes().all(|b| b.is_ascii_alphanumeric() || b".:-".contains(&b))
        && parts.is_some_and(|(date, rest)| {
            let d = date.as_bytes();
            d.len() == 7
                && d[4] == b'-'
                && d.iter().enumerate().all(|(i, b)| i == 4 || b.is_ascii_digit())
                && matches!(&date[5..], "01" | "02" | "03" | "04" | "05" | "06" | "07" | "08" | "09" | "10" | "11" | "12")
                // the kernel tools want a domain of two parts at least
                && rest.split_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        });
    if good { Ok(iqn) } else { Err(format!("{text:?} is not the name of an initiator (iqn.YYYY-MM.domain:name)")) }
}

/// Checks the list of the machines that may connect. An empty one needs `allow_any`.
fn check_initiators(list: &[String], allow_any: bool) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for one in list.iter().filter(|i| !i.trim().is_empty()) {
        let iqn = check_initiator(one)?;
        if !out.contains(&iqn) {
            out.push(iqn);
        }
    }
    if out.len() > MAX_INITIATORS {
        return Err(format!("{MAX_INITIATORS} initiators at most"));
    }
    if out.is_empty() && !allow_any {
        return Err("give the initiators that may connect, or allow any of them explicitly".to_owned());
    }
    if !out.is_empty() && allow_any {
        return Err("give a list of initiators or allow any of them, not both".to_owned());
    }
    Ok(out)
}

/// The name of a target on the network, from the name of the machine.
fn iqn_for(hostname: &str, name: &str) -> String {
    let clean: String = hostname
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .take(100)
        .collect();
    let mut labels: Vec<&str> = clean.split('.').map(|l| l.trim_matches('-')).filter(|l| !l.is_empty()).collect();
    if labels.is_empty() {
        labels.push("nas");
    }
    if labels.len() == 1 {
        labels.push("local");
    }
    labels.reverse();
    format!("iqn.2026-12.{}:{name}", labels.join("."))
}

fn new_secret() -> Result<String, String> {
    // no letters or digits that look alike: people copy it by hand
    const LETTERS: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let limit = 256 - 256 % LETTERS.len();
    let mut out = String::new();
    while out.len() < SECRET_LENGTH {
        let mut bytes = [0_u8; 32];
        crate::random::fill(&mut bytes)?;
        for b in bytes {
            if usize::from(b) < limit && out.len() < SECRET_LENGTH {
                out.push(char::from(LETTERS[usize::from(b) % LETTERS.len()]));
            }
        }
    }
    Ok(out)
}

fn new_serial() -> Result<String, String> {
    let mut b = [0_u8; 16];
    crate::random::fill(&mut b)?;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!("{}-{}-4{}-a{}-{}", &hex[..8], &hex[8..12], &hex[13..16], &hex[17..20], &hex[20..]))
}

/// The targets of this machine: the list, the images and the server.
pub struct Iscsi<'a> {
    runner: &'a dyn Runner,
    list: PathBuf,
    /// The private folder where `targetcli` keeps its preferences.
    home: PathBuf,
    volumes: PathBuf,
    bind: IpAddr,
    configfs: PathBuf,
}

impl<'a> Iscsi<'a> {
    #[must_use]
    pub fn new(runner: &'a dyn Runner, state_dir: &Path, volumes: &Path, bind: IpAddr) -> Self {
        Self {
            runner,
            list: state_dir.join("iscsi"),
            home: state_dir.join("targetcli"),
            volumes: volumes.to_owned(),
            bind,
            configfs: PathBuf::from(CONFIGFS),
        }
    }

    /// The targets, by name.
    #[must_use]
    pub fn targets(&self) -> Vec<Target> {
        self.read().unwrap_or_default()
    }

    /// Like `targets`, but a list that cannot be read is an error: it must not be replaced by an empty one.
    fn read(&self) -> Result<Vec<Target>, String> {
        let text = match fs::read_to_string(&self.list) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(format!("cannot read the iSCSI targets: {e}")),
        };
        let mut all: Vec<Target> = text
            .lines()
            .filter_map(|line| {
                let mut f = line.split('\t');
                Some(Target {
                    name: f.next()?.to_owned(),
                    iqn: f.next()?.to_owned(),
                    file: PathBuf::from(f.next()?),
                    size: f.next()?.parse().ok()?,
                    serial: f.next()?.to_owned(),
                    initiators: f.next()?.split(',').filter(|i| !i.is_empty()).map(str::to_owned).collect(),
                    user: f.next()?.to_owned(),
                    secret: f.next()?.to_owned(),
                    enabled: f.next()? == "1",
                })
            })
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    fn write(&self, all: &[Target]) -> Result<(), String> {
        let text: String = all
            .iter()
            .map(|t| {
                format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    t.name, t.iqn, t.file.display(), t.size, t.serial, t.initiators.join(","), t.user, t.secret, u8::from(t.enabled)
                )
            })
            .collect();
        crate::fsutil::write_private(&self.list, &text).map_err(|e| format!("cannot write the iSCSI targets: {e}"))
    }

    /// Is `targetcli` there?
    #[must_use]
    pub fn installed(&self) -> bool {
        if self.runner.is_real() {
            Path::new(PROGRAM).is_file()
        } else {
            self.runner.run("targetcli", &["--version"], Duration::from_secs(5)).is_ok()
        }
    }

    /// Is the server turned on?
    #[must_use]
    pub fn active(&self) -> bool {
        self.runner
            .run("systemctl", &["is-active", "--quiet", UNIT], Duration::from_secs(10))
            .is_ok_and(|o| o.success())
    }

    /// The volumes that can hold an image: those that are mounted.
    #[must_use]
    pub fn volumes(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.volumes)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| check_volume(n).is_ok() && self.mounted(n))
            .collect();
        names.sort();
        names
    }

    /// A volume that is not mounted is a plain folder of the system disk: nothing goes there.
    fn mounted(&self, volume: &str) -> bool {
        let Ok(inside) = fs::symlink_metadata(self.volumes.join(volume)) else {
            return false;
        };
        inside.is_dir()
            && (!self.runner.is_real() || fs::metadata(&self.volumes).is_ok_and(|above| above.dev() != inside.dev()))
    }

    /// The folder of the images of a volume belongs to root only: the accounts of the shares can neither read the
    /// images nor put a link in their place.
    fn check_folder(&self, folder: &Path) -> Result<(), String> {
        let meta = fs::symlink_metadata(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        if !meta.is_dir() || (self.runner.is_real() && (meta.uid() != 0 || meta.mode() & 0o022 != 0)) {
            return Err(format!("{}: it must be a folder that only root can change", folder.display()));
        }
        Ok(())
    }

    /// The image of a target, after checking that it is really one of ours.
    fn check_image(&self, target: &Target) -> Result<fs::Metadata, String> {
        let shown = target.file.display();
        let inside = target.file.strip_prefix(&self.volumes).map_err(|_| format!("{shown}: outside the volumes"))?;
        let parts: Vec<&str> = inside.iter().filter_map(|p| p.to_str()).collect();
        let [volume, FOLDER, file] = parts.as_slice() else {
            return Err(format!("{shown}: not an iSCSI image"));
        };
        check_volume(volume)?;
        if *file != format!("{}.img", target.name) {
            return Err(format!("{shown}: not the image of {}", target.name));
        }
        if !self.mounted(volume) {
            return Err(format!("the volume {volume} is not mounted"));
        }
        if let Some(folder) = target.file.parent() {
            self.check_folder(folder)?;
        }
        let meta = fs::symlink_metadata(&target.file).map_err(|e| format!("{shown}: {e}"))?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(format!("{shown}: not a plain file"));
        }
        Ok(meta)
    }

    fn make_image(&self, volume: &str, file: &Path, size: u64) -> Result<(), String> {
        if !(MIB..=MAX_SIZE).contains(&size) || size % MIB != 0 {
            return Err("the size is 1 MiB to 16 TiB, in whole MiB".to_owned());
        }
        let root = self.volumes.join(volume);
        let st = rustix::fs::statvfs(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        #[allow(clippy::unnecessary_cast)]
        let total = (st.f_blocks as u64).saturating_mul(st.f_frsize as u64);
        if size > total {
            return Err(format!("the disk would be larger than the volume {volume}"));
        }
        let folder = root.join(FOLDER);
        match fs::DirBuilder::new().mode(0o700).create(&folder) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(format!("{}: {e}", folder.display())),
            _ => {}
        }
        self.check_folder(&folder)?;
        let image = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(file)
            .map_err(|e| format!("{}: {e}", file.display()))?;
        image.set_len(size).and_then(|()| image.sync_all()).map_err(|e| {
            let _ = fs::remove_file(file);
            format!("{}: {e}", file.display())
        })
    }

    fn tpg(&self, target: &Target) -> PathBuf {
        self.configfs.join("iscsi").join(&target.iqn).join("tpgt_1")
    }

    fn portal(&self) -> String {
        match self.bind {
            IpAddr::V4(ip) => format!("{ip}:{PORT}"),
            IpAddr::V6(ip) => format!("[{ip}]:{PORT}"),
        }
    }

    /// Is this target served by the kernel now, on the address asked?
    fn served(&self, target: &Target) -> bool {
        let tpg = self.tpg(target);
        fs::read_to_string(tpg.join("enable")).is_ok_and(|t| t.trim() == "1") && tpg.join("np").join(self.portal()).is_dir()
    }

    fn has_backstore(&self, name: &str) -> bool {
        fs::read_dir(self.configfs.join("core"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("fileio_") && e.path().join(backstore(name)).is_dir())
    }

    fn connected(&self, target: &Target) -> Vec<String> {
        let tpg = self.tpg(target);
        let mut out: Vec<String> = fs::read_to_string(tpg.join("dynamic_sessions"))
            .unwrap_or_default()
            .split(['\n', '\0'])
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect();
        for iqn in &target.initiators {
            let info = fs::read_to_string(tpg.join("acls").join(iqn).join("info")).unwrap_or_default();
            if info.starts_with("InitiatorName:") && !out.contains(iqn) {
                out.push(iqn.clone());
            }
        }
        out
    }

    /// What people see of every target.
    #[must_use]
    pub fn views(&self) -> Vec<View> {
        self.targets()
            .into_iter()
            .map(|t| View {
                used: self.check_image(&t).ok().map(|m| m.blocks() * 512),
                served: self.served(&t),
                connected: self.connected(&t),
                file: t.file.display().to_string(),
                name: t.name,
                iqn: t.iqn,
                size: t.size,
                initiators: t.initiators,
                user: t.user,
                enabled: t.enabled,
            })
            .collect()
    }

    /// Runs commands of `targetcli`, given on its standard input: the arguments of a program can be read by every
    /// account of the machine, and there is a password among them.
    fn targetcli(&self, commands: &str, secret: &str) -> Result<(), String> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.home)
            .map_err(|e| format!("{}: {e}", self.home.display()))?;
        // its own preferences: nothing is written in its log (it would hold the password) nor in the configuration the
        // machine loads when it starts, and only what is asked is made
        let script = format!(
            "set global loglevel_file=critical\n\
             set global color_mode=false auto_save_on_exit=false auto_add_default_portal=false auto_enable_tpgt=false auto_add_mapped_luns=true auto_cd_after_create=false\n\
             {commands}exit\n"
        );
        let home = format!("TARGETCLI_HOME={}", self.home.display());
        let out = self
            .runner
            .run_with_input("env", &[&home, "targetcli"], Some(&script), Duration::from_secs(180))
            .map_err(|e| format!("targetcli: {e}"))?;
        // an error does not stop it nor change its exit code: it is only told
        let all = format!("{}\n{}", out.stderr, out.stdout);
        let hide = |text: &str| if secret.is_empty() { text.to_owned() } else { text.replace(secret, "***") };
        if let Some(line) = all.lines().find(|l| l.starts_with("Error:") || l.starts_with("Critical:")) {
            return Err(format!("targetcli: {}", hide(line)));
        }
        if !out.success() {
            let last = out.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it failed");
            return Err(format!("targetcli: {}", hide(last)));
        }
        Ok(())
    }

    /// The modules of the kernel are loaded by the service manager: Feroxd itself may not have the right to.
    fn load_modules(&self) -> Result<(), String> {
        let missing = || MODULES.iter().find(|m| !Path::new("/sys/module").join(m).exists());
        if !self.runner.is_real() || missing().is_none() {
            return Ok(());
        }
        let text = format!("# written by Feroxd (iSCSI)\n{}\n", MODULES.join("\n"));
        crate::fsutil::write_atomic(Path::new(MODULES_FILE), &text, 0o644).map_err(|e| format!("{MODULES_FILE}: {e}"))?;
        // its result is about all the modules of the machine: only ours matter
        let _ = self.runner.run("systemctl", &["restart", "systemd-modules-load"], Duration::from_secs(60));
        match missing() {
            Some(m) => Err(format!("the kernel of this machine has no iSCSI target (module {m})")),
            None => Ok(()),
        }
    }

    /// Takes a target away from the kernel. Its image stays.
    fn take_down(&self, target: &Target) -> Result<(), String> {
        let iqn_there = self.configfs.join("iscsi").join(&target.iqn).is_dir();
        let store_there = self.has_backstore(&target.name);
        let mut script = String::new();
        if iqn_there {
            script.push_str(&format!("/iscsi delete {}\n", target.iqn));
        }
        if store_there {
            script.push_str(&format!("/backstores/fileio delete {}\n", backstore(&target.name)));
        }
        if script.is_empty() {
            return Ok(());
        }
        self.targetcli(&script, "")?;
        if self.configfs.join("iscsi").join(&target.iqn).is_dir() || self.has_backstore(&target.name) {
            return Err(format!("the target {} is still in the kernel", target.name));
        }
        Ok(())
    }

    /// Gives a target to the kernel, in place of what it had of it. It accepts connections only once everything about
    /// it, its password first, was checked.
    fn put_up(&self, target: &Target) -> Result<(), String> {
        // first of all: if something is wrong with the new settings, the old ones must not stay in force
        self.take_down(target)?;
        let image = self.check_image(target)?;
        if image.len() != target.size {
            return Err(format!("{}: its size is not the one of the target", target.file.display()));
        }
        self.load_modules()?;
        let result = self.targetcli(&script(target, self.bind), &target.secret).and_then(|()| {
            let tpg = self.tpg(target);
            let is = |path: &str, wanted: &str| fs::read_to_string(tpg.join(path)).is_ok_and(|t| t.trim() == wanted);
            let holders: Vec<String> = if target.initiators.is_empty() {
                vec!["auth".to_owned()]
            } else {
                target.initiators.iter().map(|i| format!("acls/{i}/auth")).collect()
            };
            let closed = is("attrib/authentication", "1")
                && is("attrib/generate_node_acls", if target.initiators.is_empty() { "1" } else { "0" })
                && holders.iter().all(|h| is(&format!("{h}/userid"), &target.user) && is(&format!("{h}/password"), &target.secret));
            if !closed {
                return Err("the password of the target could not be set".to_owned());
            }
            fs::write(tpg.join("enable"), "1").map_err(|e| format!("cannot turn on the target: {e}"))?;
            if self.served(target) { Ok(()) } else { Err(format!("nothing listens on {}", self.portal())) }
        });
        if result.is_err() {
            let _ = self.take_down(target);
        }
        result
    }

    /// Applies one target. Gives a warning when it has to wait.
    fn apply(&self, target: &Target) -> Result<Option<String>, String> {
        if !target.enabled {
            return self.take_down(target).map(|()| None);
        }
        if !self.active() {
            return Ok(Some("the iSCSI service is stopped: the target will be served when it is started".to_owned()));
        }
        self.put_up(target).map(|()| None)
    }

    /// Makes the kernel serve what the list says (after a start of the machine, or of the service). What is already
    /// served is not disturbed. Gives what the journal should be told.
    pub fn sync(&self) -> Vec<String> {
        // nothing to run when everything is as it should be
        let wrong = |t: &Target| if t.enabled { !self.served(t) } else { self.configfs.join("iscsi").join(&t.iqn).is_dir() };
        if !self.targets().iter().any(wrong) {
            return Vec::new();
        }
        let _turn = turn();
        if !self.installed() || !self.active() {
            return Vec::new();
        }
        self.targets()
            .iter()
            .filter(|t| wrong(t))
            .filter_map(|t| {
                let done = if t.enabled { self.put_up(t) } else { self.take_down(t) };
                done.err().map(|e| format!("target {}: {e}", t.name))
            })
            .collect()
    }

    /// Makes a target, with its image and its password.
    ///
    /// # Errors
    /// If something asked is not acceptable, the image is already there (or not there, with `existing`), or the server
    /// refuses: nothing is left behind.
    pub fn create(&self, request: &Request, hostname: &str) -> Result<Made, String> {
        check_name(&request.name)?;
        check_volume(&request.volume)?;
        let initiators = check_initiators(&request.initiators, request.allow_any)?;
        let user = if request.user.is_empty() { request.name.clone() } else { request.user.clone() };
        check_user(&user)?;
        let _turn = turn();
        let mut all = self.read()?;
        if all.iter().any(|t| t.name == request.name) {
            return Err(format!("there is already a target called {}", request.name));
        }
        if all.len() >= MAX_TARGETS {
            return Err(format!("{MAX_TARGETS} targets at most"));
        }
        if !self.installed() {
            return Err("iSCSI is not installed (Settings, or apt install targetcli-fb)".to_owned());
        }
        if !self.mounted(&request.volume) {
            return Err(format!("the volume {} is not mounted", request.volume));
        }
        let mut target = Target {
            iqn: iqn_for(hostname, &request.name),
            file: self.volumes.join(&request.volume).join(FOLDER).join(format!("{}.img", request.name)),
            name: request.name.clone(),
            size: request.size,
            serial: new_serial()?,
            initiators,
            user,
            secret: new_secret()?,
            enabled: true,
        };
        if request.existing {
            target.size = self.check_image(&target)?.len();
            if target.size < MIB || target.size % 512 != 0 {
                return Err(format!("{}: not a disk image", target.file.display()));
            }
        } else {
            self.make_image(&request.volume, &target.file, request.size)?;
        }
        all.push(target.clone());
        let done = self.write(&all).and_then(|()| {
            self.apply(&target).inspect_err(|_| {
                all.retain(|t| t.name != target.name);
                let _ = self.write(&all);
            })
        });
        match done {
            Ok(warning) => Ok(Made { iqn: target.iqn, user: target.user, secret: target.secret, warning }),
            Err(e) => {
                // the image was made a moment ago and nobody was given it: nothing is lost
                if !request.existing && !self.has_backstore(&target.name) {
                    let _ = fs::remove_file(&target.file);
                }
                Err(e)
            }
        }
    }

    /// Changes a target and applies it: the machines connected to it are cut off for a moment.
    fn change(&self, name: &str, edit: impl FnOnce(&mut Target)) -> Result<(Target, Option<String>), String> {
        let _turn = turn();
        let mut all = self.read()?;
        let target = all.iter_mut().find(|t| t.name == name).ok_or_else(|| missing(name))?;
        let before = target.clone();
        edit(target);
        let after = target.clone();
        if after == before {
            return Ok((after, None));
        }
        // if the kernel keeps the old settings, so does the list
        self.take_down(&before)?;
        self.write(&all)?;
        let warning = self.apply(&after)?;
        Ok((after, warning))
    }

    /// Turns a target on or off.
    ///
    /// # Errors
    /// If there is no such target or the server refuses.
    pub fn enable(&self, name: &str, enabled: bool) -> Result<Option<String>, String> {
        self.change(name, |t| t.enabled = enabled).map(|(_, w)| w)
    }

    /// Replaces the list of the machines that may connect.
    ///
    /// # Errors
    /// If the list is not acceptable, there is no such target or the server refuses.
    pub fn allow(&self, name: &str, initiators: &[String], allow_any: bool) -> Result<Option<String>, String> {
        let list = check_initiators(initiators, allow_any)?;
        self.change(name, |t| t.initiators = list).map(|(_, w)| w)
    }

    /// Gives a target a new password.
    ///
    /// # Errors
    /// If there is no such target or the server refuses.
    pub fn renew_secret(&self, name: &str) -> Result<Made, String> {
        let secret = new_secret()?;
        let (t, warning) = self.change(name, |t| t.secret = secret)?;
        Ok(Made { iqn: t.iqn, user: t.user, secret: t.secret, warning })
    }

    /// Removes a target. Its image stays, unless `delete_image`.
    ///
    /// # Errors
    /// If there is no such target, the server keeps it, or the image cannot be deleted.
    pub fn remove(&self, name: &str, delete_image: bool) -> Result<(), String> {
        let _turn = turn();
        let mut all = self.read()?;
        let at = all.iter().position(|t| t.name == name).ok_or_else(|| missing(name))?;
        let target = all.remove(at);
        self.take_down(&target)?;
        if delete_image {
            match self.check_image(&target) {
                Ok(_) => fs::remove_file(&target.file).map_err(|e| format!("{}: {e}", target.file.display()))?,
                // already gone: there is nothing to delete
                Err(_) if self.mounted_of(&target) && fs::symlink_metadata(&target.file).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        self.write(&all)
    }

    fn mounted_of(&self, target: &Target) -> bool {
        target
            .file
            .strip_prefix(&self.volumes)
            .ok()
            .and_then(|p| p.iter().next())
            .and_then(|v| v.to_str())
            .is_some_and(|v| self.mounted(v))
    }
}

fn turn() -> std::sync::MutexGuard<'static, ()> {
    CHANGES.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn missing(name: &str) -> String {
    format!("no iSCSI target called {name}")
}

/// The name of the image in the kernel: it tells ours from those made by hand.
fn backstore(name: &str) -> String {
    format!("feroxd-{name}")
}

/// The commands that make a target, all but turning it on.
fn script(target: &Target, bind: IpAddr) -> String {
    let store = backstore(&target.name);
    let tpg = format!("/iscsi/{}/tpg1", target.iqn);
    let auth = format!("set auth userid={} password={}", target.user, target.secret);
    // the disk tells it has a cache, so the machines ask for it to be written when it matters
    let mut out = format!(
        "/backstores/fileio create name={store} file_or_dev={} wwn={} write_back=true\n/iscsi create {}\n",
        target.file.display(),
        target.serial,
        target.iqn
    );
    if target.initiators.is_empty() {
        out.push_str(&format!(
            "{tpg} {auth}\n{tpg} set attribute authentication=1 generate_node_acls=1 demo_mode_write_protect=0 cache_dynamic_acls=1\n"
        ));
    } else {
        // the others do not even see its name
        out.push_str(&format!("{tpg} set attribute authentication=1 generate_node_acls=0 demo_mode_discovery=0\n"));
    }
    out.push_str(&format!("{tpg}/luns create /backstores/fileio/{store}\n"));
    for iqn in &target.initiators {
        out.push_str(&format!("{tpg}/acls create {iqn}\n{tpg}/acls/{iqn} {auth}\n"));
    }
    out.push_str(&format!("{tpg}/portals create {bind} {PORT}\n"));
    out
}

#[cfg(test)]
#[path = "iscsi/tests.rs"]
mod tests;
