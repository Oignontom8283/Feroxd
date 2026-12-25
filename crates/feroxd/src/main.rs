//! The Feroxd program: the web interface (`feroxd run`) and the command line that does everything the
//! interface does.

mod accounts;
mod api;
mod appkeys;
mod backup;
mod archives;
mod auth;
mod certs;
mod cli;
mod confblock;
mod config;
mod configbackup;
mod dlna;
mod control;
mod daemon;
mod devices;
mod discovery;
mod fans;
mod files;
mod firewall;
mod fsutil;
mod ftp;
mod lan;
mod limits;
mod iscsi;
mod links;
mod machine;
mod metrics;
mod names;
mod nfs;
mod notify;
mod operations;
mod permissions;
mod power;
mod prompt;
mod qr;
mod quota;
mod random;
mod s3;
mod samba;
mod schedule;
mod serve;
mod smart;
mod snmp;
mod services;
mod rsync;
mod sftp;
mod sharelinks;
mod shares;
mod storage;
mod tar;
mod terminal;
mod thumbs;
mod timesync;
mod tls;
mod totp;
mod ui;
mod updates;
mod uploads;
mod ups;
mod usage;
mod versions;
mod webdav;
mod webusers;
mod wireguard;
mod wol;
mod zipdir;

use std::process::ExitCode;

fn main() -> ExitCode {
    // `feroxd disks | head`: the reader left, which is not a fault of the program
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let text = info.to_string();
        if text.contains("Broken pipe") {
            std::process::exit(0);
        }
        default(info);
    }));
    cli::main()
}
