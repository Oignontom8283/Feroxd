//! Fixtures shared by the tests of the Samba module and of the API.

use feroxd_sys::exec::Output;
use feroxd_sys::exec::fake::FakeRunner;
use std::fs;
use std::path::{Path, PathBuf};

pub const SMB_CONF: &str = "\
# Samba configuration
[global]
\tworkgroup = WORKGROUP
\tserver role = standalone server

# the public folder
[Public]
\tpath = /srv/public
\tread only = no
\tguest ok = yes
";

pub fn include_in(dir: &Path) -> PathBuf {
    dir.join("feroxd.conf")
}

pub fn main_in(dir: &Path) -> PathBuf {
    dir.join("smb.conf")
}

/// A fake `smbd` of the given version and a fake `testparm` that, like the real one, shows `smb.conf` with its
/// includes expanded, and refuses a file that contains the word BROKEN.
pub fn samba_runner(dir: &Path, version: &str) -> FakeRunner {
    samba_runner_reloading(dir, version, true)
}

/// The same, with a `smbcontrol` that cannot reach Samba when `reloads` is false.
pub fn samba_runner_reloading(dir: &Path, version: &str, reloads: bool) -> FakeRunner {
    let main = main_in(dir);
    let include = include_in(dir);
    FakeRunner::new()
        .on("smbd --version", 0, &format!("Version {version}\n"), "")
        .on_with("testparm", move |_| {
            let main_text = fs::read_to_string(&main).unwrap_or_default();
            let include_line = format!("include = {}", include.display());
            let mut shown = String::new();
            for line in main_text.lines() {
                if line.trim() == include_line {
                    shown.push_str(&fs::read_to_string(&include).unwrap_or_default());
                } else {
                    shown.push_str(line);
                }
                shown.push('\n');
            }
            if shown.contains("BROKEN") {
                Output {
                    code: Some(1),
                    stdout: String::new(),
                    stderr: "Unknown parameter encountered: \"BROKEN\"\nError loading services.\n"
                        .to_owned(),
                }
            } else {
                Output {
                    code: Some(0),
                    stdout: shown,
                    stderr: "Load smb config files from smb.conf\n".to_owned(),
                }
            }
        })
        .on(
            "smbcontrol all reload-config",
            if reloads { 0 } else { 1 },
            "",
            if reloads {
                ""
            } else {
                "Can't find pid for destination 'all'\n"
            },
        )
}
