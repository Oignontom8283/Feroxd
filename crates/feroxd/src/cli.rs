//! The command line. Whatever the web interface can show or do, a command does too, with the same code and the
//! same guard: the interface and the commands cannot disagree.
//!
//! Results are printed for people, or as JSON with `--json`. The exit code is 0 on success, 1 when the request
//! was understood but refused or failed, and 2 when the command line itself is wrong.

use crate::accounts::{Accounts, GroupInfo, OtherInfo, UserInfo};
use crate::config::{self, Config, ConfigError, DEFAULT_CONFIG_PATH};
use crate::machine::{
    DiskDto, PlaceError, Summary, anchors_for, authorize_place, authorize_share_directory,
    collect_summary,
};
use crate::permissions;
use crate::samba::{Samba, Share};
use crate::webusers::{ADMIN, WebUsers};
use crate::{auth, serve};
use clap::{Parser, Subcommand};
use feroxd_sys::exec::RealRunner;
use feroxd_sys::source::RealFs;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

mod monitoring;

/// Feroxd, a small NAS manager.
#[derive(Parser, Debug)]
#[command(name = "feroxd", version, about, arg_required_else_help = true)]
pub struct Cli {
    /// Configuration file
    #[arg(
        short,
        long,
        global = true,
        value_name = "FILE",
        env = "FEROXD_CONFIG",
        default_value = DEFAULT_CONFIG_PATH
    )]
    pub config: PathBuf,
    /// Print the result as JSON, for scripts
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

/// What to do.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start the web interface (the service)
    Run,
    /// Decodes one picture for the explorer (used by the service, which runs it with no rights; not for people)
    #[command(hide = true)]
    ThumbWorker {
        /// jpeg, png, gif, webp, bmp or office
        kind: String,
    },
    /// Show what Feroxd sees of this machine
    Status,
    /// List the disks and tell which ones Feroxd refuses to alter
    Disks,
    /// The health of a disk (SMART): its verdict, temperature, attributes and self-tests; `--test short|long` starts a self-test
    Smart {
        /// The disk (`sda`)
        disk: String,
        /// Start a self-test (`short` or `long`) instead of reading the disk
        #[arg(long, value_name = "KIND")]
        test: Option<String>,
    },
    /// Tell whether Feroxd would accept to delete, replace or share a place
    CheckPath {
        /// A file or a directory
        path: String,
    },
    /// Set the administrator password in the configuration file (reads one line on the standard input)
    SetPassword,
    /// The account `admin` of the configuration file: turn it back on, or make a one-time link to choose a new password
    Admin {
        #[command(subcommand)]
        action: AdminAction,
    },
    /// Look at the configuration file
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Samba: what is installed, and preparing it for Feroxd
    Samba {
        #[command(subcommand)]
        action: SambaAction,
    },
    /// The certificates of HTTPS and the certificate authorities of the NAS
    Cert {
        #[command(subcommand)]
        action: CertAction,
    },
    /// SFTP: the accounts of the shares reach their shares through OpenSSH
    Sftp {
        #[command(subcommand)]
        action: SftpAction,
    },
    /// rsync: the shares served by the rsync daemon, who may connect, and the keys of the accounts
    Rsync {
        #[command(subcommand)]
        action: RsyncAction,
    },
    /// The shares Samba serves
    Share {
        #[command(subcommand)]
        action: ShareAction,
    },
    /// List what a user of the interface may be allowed to do
    Permissions,
    /// Tell the running service to read its files again (configuration, users, shares)
    Reload,
    /// What is under way for every account (copies, archives, disks, services, uploads), and stopping it
    Operations {
        #[command(subcommand)]
        action: OperationsAction,
    },
    /// Partition and format disks
    Disk {
        #[command(subcommand)]
        action: DiskAction,
    },
    /// RAID arrays
    Raid {
        #[command(subcommand)]
        action: RaidAction,
    },
    /// The volumes of Feroxd (a file system mounted in /srv/volumes)
    Volume {
        #[command(subcommand)]
        action: VolumeAction,
    },
    /// Links that give a file or a folder to whoever has the address
    Link {
        #[command(subcommand)]
        action: LinkAction,
    },
    /// Scheduled backups: a dated copy of a folder, the unchanged files shared between copies
    Backup {
        #[command(subcommand)]
        action: BackupAction,
    },
    /// Scheduled tasks: self-tests of the disks, checks of the arrays, backups, cleaning...
    Schedule {
        #[command(subcommand)]
        action: ScheduleAction,
    },
    /// The messages about what happens on the machine (web address, e-mail)
    Notify {
        #[command(subcommand)]
        action: NotifyAction,
    },
    /// The previous versions of a file or a folder of a share, kept by the backups
    Versions {
        /// The share
        share: String,
        /// The path in the share (the whole share if not given)
        #[arg(default_value = "")]
        path: String,
    },
    /// Put a previous version back
    RestoreVersion {
        /// The share
        share: String,
        /// The path in the share ("" for the whole share)
        path: String,
        /// The version, as `feroxd versions` lists it (JOB@SNAPSHOT, or SNAPSHOT alone)
        snapshot: String,
        /// Under a name of its own, beside what is there now
        #[arg(long)]
        beside: bool,
    },
    /// The devices of the local network: who is there, and what can be done with it
    Devices {
        #[command(subcommand)]
        action: DevicesAction,
    },
    /// The firewall: which services are reached, and from where
    Firewall {
        #[command(subcommand)]
        action: FirewallAction,
    },
    /// The VPN server (WireGuard) and its clients
    Vpn {
        #[command(subcommand)]
        action: VpnAction,
    },
    /// The UPS that keeps the machine running when the power fails
    Ups {
        #[command(subcommand)]
        action: monitoring::UpsAction,
    },
    /// SNMP: a monitoring program of the network reads the state of the machine
    Snmp {
        #[command(subcommand)]
        action: monitoring::SnmpAction,
    },
    /// The clock: its time zone, and the servers it follows
    Time {
        #[command(subcommand)]
        action: monitoring::TimeAction,
    },
    /// Wake-on-LAN: the network cards that wake this machine when it is off
    Wol {
        #[command(subcommand)]
        action: monitoring::WolAction,
    },
    /// iSCSI targets: a disk image of a volume, given over the network as a disk
    Iscsi {
        #[command(subcommand)]
        action: IscsiAction,
    },
    /// The automatic updates of the packages
    Update {
        #[command(subcommand)]
        action: UpdateAction,
    },
    /// The users who can use the shares
    User {
        #[command(subcommand)]
        action: UserAction,
    },
    /// The groups of users
    Group {
        #[command(subcommand)]
        action: GroupAction,
    },
}

/// What to do with users.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum UserAction {
    /// List the users Feroxd created (with --all, also the other accounts of the machine that people use)
    List {
        /// Also list the other accounts, and whether they can open shares
        #[arg(long)]
        all: bool,
    },
    /// Change what is asked of an account, beside its permissions: the level of its password
    Require {
        /// The user
        name: String,
        /// `medium` or `high` (at least that level), `exempt` (not the global level), or `none` (nothing more)
        #[arg(long, value_name = "LEVEL")]
        password_level: Option<String>,
        /// `required` (the one-time code is required of this account), `exempt` (not, though it is asked of everybody) or `none`
        #[arg(long, value_name = "RULE")]
        totp: Option<String>,
        /// `allowed` (the default) or `denied`: whether the account may use the web interface (Samba, SFTP, WebDAV and FTP are not concerned)
        #[arg(long, value_name = "WEB")]
        web: Option<String>,
    },
    /// Forget the one-time code of an account (it sets one up again at its next login). For a lost authenticator
    TotpReset {
        /// The user, or `admin`
        name: String,
    },
    /// List the WebDAV and FTP keys of an account
    KeyList {
        /// The user, or `admin`
        name: String,
    },
    /// Make a WebDAV and FTP key for an account: a long secret for a program that cannot ask for a one-time code. It is shown
    /// once
    KeyAdd {
        /// The user, or `admin`
        name: String,
        /// What it is for ("office computer")
        label: String,
    },
    /// Take back a WebDAV and FTP key
    KeyRemove {
        /// The user, or `admin`
        name: String,
        /// The key (as `key-list` shows it)
        id: String,
    },
    /// List the S3 keys of an account
    S3KeyList {
        /// The user, or `admin`
        name: String,
    },
    /// Make an S3 key for an account: an access key and its secret key, shown once
    S3KeyAdd {
        /// The user, or `admin`
        name: String,
        /// What it is for ("restic of the laptop")
        label: String,
    },
    /// Take back an S3 key
    S3KeyRemove {
        /// The user, or `admin`
        name: String,
        /// The access key (as `s3-key-list` shows it)
        id: String,
    },
    /// Show or change what a user may do in the interface (a new user may do nothing)
    Perms {
        /// The user
        name: String,
        /// Replace the permissions by these (repeat for several)
        #[arg(long = "set", value_name = "PERMISSION", conflicts_with_all = ["add", "remove", "none"])]
        set: Vec<String>,
        /// Give this permission (repeat for several)
        #[arg(long = "add", value_name = "PERMISSION")]
        add: Vec<String>,
        /// Take this permission away (repeat for several)
        #[arg(long = "remove", value_name = "PERMISSION")]
        remove: Vec<String>,
        /// Take every permission away
        #[arg(long, conflicts_with_all = ["add", "remove"])]
        none: bool,
    },
    /// Let an account that already exists on the machine open shares (gives it a Samba password; the account is
    /// not touched)
    Grant {
        /// The account
        name: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Take the Samba password of an account that already exists: it can no longer open shares
    Revoke {
        /// The account
        name: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Create a user (the password is asked, or read on the standard input)
    Add {
        /// The name: lowercase letters, digits, - and _
        name: String,
        /// A group to put the user in (repeat for several)
        #[arg(long = "group", value_name = "GROUP")]
        groups: Vec<String>,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Change the password of a user (asked, or read on the standard input)
    Passwd {
        /// The user
        name: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Delete a user and its password (its files are not touched)
    Remove {
        /// The user
        name: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
}

/// What to do with groups.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum GroupAction {
    /// List the groups Feroxd created and who is in them
    List,
    /// Create a group
    Add {
        /// The name: lowercase letters, digits, - and _
        name: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Delete a group
    Remove {
        /// The group
        name: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Put a user in a group
    Join {
        /// The group
        group: String,
        /// The user
        user: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Take a user out of a group
    Leave {
        /// The group
        group: String,
        /// The user
        user: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
}

/// What to do with disks.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum DiskAction {
    /// Wipe a disk and give it a new GPT partition table
    Partition {
        /// The disk (sdc)
        #[arg(value_parser = short_device)]
        disk: String,
        /// A partition: a size in MiB, or `rest` for what is left (repeat, in order; default: one partition)
        #[arg(long = "part", value_name = "MIB|rest")]
        parts: Vec<String>,
        /// Type the name of the disk to confirm that it is wiped
        #[arg(long, value_name = "NAME", value_parser = short_device)]
        confirm: String,
    },
    /// Add a partition in the unallocated space of a disk, without touching the partitions that exist
    AddPartition {
        /// The disk (sdc), which may carry the system
        #[arg(value_parser = short_device)]
        disk: String,
        /// The size in MiB, or `rest` for all of the room
        #[arg(long, value_name = "MIB|rest", default_value = "rest")]
        size: String,
        /// The first sector of the room to use (see `feroxd disks`); by default the first room that is big enough
        #[arg(long, value_name = "SECTOR")]
        at: Option<u64>,
    },
    /// Delete one partition that nothing uses (the others are not touched)
    /// Make a partition or a RAID array bigger (into the room right after it, even the system's, online) or a partition
    /// smaller (only when it is not in use; the file system shrinks first)
    Resize {
        /// The partition (sdc1) or the array (md1)
        #[arg(value_parser = short_device)]
        device: String,
        /// Its new size in MiB
        #[arg(long)]
        size: u64,
    },
    DeletePartition {
        /// The partition (sdc2)
        #[arg(value_parser = short_device)]
        partition: String,
        /// Type the name of the partition to confirm that it is deleted
        #[arg(long, value_name = "NAME", value_parser = short_device)]
        confirm: String,
    },
    /// Make an ext4 file system on a disk or partition, erasing it
    Format {
        /// The disk or partition (sdc1)
        #[arg(value_parser = short_device)]
        device: String,
        /// A label (up to 16 letters, digits, - and _)
        #[arg(long, default_value = "")]
        label: String,
        /// Type the name of the device to confirm that it is erased
        #[arg(long, value_name = "NAME", value_parser = short_device)]
        confirm: String,
    },
}

/// What to do with RAID arrays.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum RaidAction {
    /// Create an array from free disks or partitions, erasing them
    Create {
        /// The name of the array (md1)
        name: String,
        /// 0, 1, 5, 6 or 10
        #[arg(long)]
        level: String,
        /// The disks or partitions
        #[arg(required = true, value_parser = short_device)]
        devices: Vec<String>,
        /// Type the name of the array to confirm
        #[arg(long, value_name = "NAME", value_parser = short_device)]
        confirm: String,
    },
    /// Add a free disk to an array (a spare, or the replacement of a failed disk), erasing it
    Add {
        /// The array (md0)
        #[arg(value_parser = short_device)]
        array: String,
        /// The disk or partition
        #[arg(value_parser = short_device)]
        device: String,
        /// Type the name of the device to confirm that it is erased
        #[arg(long, value_name = "NAME", value_parser = short_device)]
        confirm: String,
    },
    /// Take an array apart: stop it and erase the RAID signature of its members, which are free again
    Dissolve {
        /// The array
        #[arg(value_parser = short_device)]
        array: String,
        /// Type the name of the array to confirm that what it holds is lost
        #[arg(long, value_name = "NAME", value_parser = short_device)]
        confirm: String,
    },
    /// Stop an array that nothing uses
    Stop {
        /// The array
        #[arg(value_parser = short_device)]
        array: String,
    },
}

/// What to do with volumes.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum VolumeAction {
    /// List the volumes of Feroxd
    List,
    /// Format a free disk or partition and mount it in /srv/volumes/NAME, now and at every start
    Create {
        /// The name of the volume
        name: String,
        /// The disk or partition
        #[arg(value_parser = short_device)]
        device: String,
        /// Keep the ext4 file system it holds and its files (a volume removed before): nothing is formatted
        #[arg(long)]
        keep: bool,
        /// Type the name of the device to confirm
        #[arg(long, value_name = "NAME", value_parser = short_device)]
        confirm: String,
    },
    /// Unmount a volume and forget it (the data stays on the disk)
    Remove {
        /// The name of the volume
        name: String,
    },
    /// Unmount a volume but keep it in the list (to resize its partition, for example); `mount` brings it back
    Unmount {
        /// The name of the volume
        name: String,
    },
    /// Mount a volume that was unmounted
    Mount {
        /// The name of the volume
        name: String,
    },
}

/// What to do with the links to share.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum LinkAction {
    /// The links, what went through each, and how they stand
    List,
    /// Make a link for an account: `/s/TOKEN` on the address of the interface
    Create {
        /// The account whose rights it uses
        owner: String,
        /// The share
        share: String,
        /// A file or a folder of the share (empty: the share)
        #[arg(default_value = "")]
        path: String,
        /// `read`, `upload` or `both`
        #[arg(long, default_value = "read")]
        mode: String,
        /// `simple` (a plain page) or `explorer` (the file explorer of the interface)
        #[arg(long, default_value = "simple")]
        view: String,
        #[arg(long, default_value = "")]
        label: String,
        /// It ends after this many days (0: never)
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// Downloads allowed in all (0: no limit)
        #[arg(long, default_value_t = 0)]
        max_downloads: u64,
        /// Downloads allowed to one address (0: no limit)
        #[arg(long, default_value_t = 0)]
        per_address: u64,
    },
    /// Remove a link
    Remove { token: String },
}

/// What to do with the scheduled backups.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum BackupAction {
    /// The backups, when they last ran and how it went
    List,
    /// Make or change a backup. It copies SOURCE into dated snapshots in DEST (both inside /srv/volumes)
    Add {
        /// Its name (a-z, 0-9, -)
        name: String,
        /// The folder to copy
        source: String,
        /// The folder the snapshots go to (empty, or the backups of this one)
        dest: String,
        /// Days between two backups
        #[arg(long, default_value_t = 1)]
        days: u32,
        /// The hour (UTC) it starts at
        #[arg(long, default_value_t = 3)]
        hour: u32,
        /// Snapshots to keep
        #[arg(long, default_value_t = 7)]
        keep: u32,
        /// Turned off: it only runs when asked
        #[arg(long)]
        disabled: bool,
    },
    /// Forget a backup (its snapshots stay)
    Remove { name: String },
    /// Run a backup now
    Run { name: String },
    /// The snapshots of a backup, oldest first
    Snapshots { name: String },
}

/// What to do with the scheduled tasks.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ScheduleAction {
    /// The tasks, when they run next and how they last went
    List,
    /// Make or change a task
    Add {
        /// Its name (a-z, 0-9, -)
        name: String,
        /// What it does
        #[arg(value_parser = ["smart-test", "smart-check", "backup", "scrub-raid", "empty-recycle", "cleanup-links", "update", "notify-test"])]
        action: String,
        /// The disk (smart-test, all by default), the backup or the array (md0) it is about
        #[arg(long, default_value = "")]
        target: String,
        /// The self-test of smart-test: short or long
        #[arg(long, default_value = "short", value_parser = ["short", "long"])]
        test: String,
        /// What is older than this many days goes (empty-recycle, cleanup-links)
        #[arg(long, value_name = "DAYS", default_value_t = 30)]
        older_than: u32,
        /// 30m, 6h, 2d, or days of the week (mon,thu)
        #[arg(long)]
        every: String,
        /// The time of the day (UTC), for days and days of the week
        #[arg(long, value_name = "HH:MM", default_value = "03:00")]
        at: String,
        /// Turned off: it only runs when asked
        #[arg(long)]
        disabled: bool,
    },
    /// Turn a task on
    Enable { name: String },
    /// Turn a task off (it still runs when asked)
    Disable { name: String },
    /// Forget a task
    Remove { name: String },
    /// Run a task now, and wait for its end
    Run { name: String },
}

/// What to do with the notifications.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum NotifyAction {
    /// Send a test message everywhere the configuration says
    Test,
}

/// What to do with the devices of the network. DEVICE is a hardware address, an IP address, or a name.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum DevicesAction {
    /// The devices, the ones that are there first
    List {
        /// Only the ones nobody has accepted
        #[arg(long)]
        unknown: bool,
        /// Only the ones that are there now
        #[arg(long)]
        online: bool,
        /// As a table for a spreadsheet
        #[arg(long, conflicts_with = "json")]
        csv: bool,
    },
    /// Everything known of a device
    Show { device: String },
    /// Add a device the scans cannot see
    Add {
        name: String,
        #[arg(long, default_value = "")]
        ip: String,
        /// Its hardware address, 00:1b:21:aa:bb:cc
        #[arg(long, default_value = "")]
        mac: String,
    },
    /// Change what is written about a device
    Set {
        device: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        notes: Option<String>,
        /// Its tags, separated by commas (they replace the ones it has)
        #[arg(long, value_delimiter = ',')]
        tags: Option<Vec<String>>,
        /// Accept it, or not
        #[arg(long, value_name = "true|false")]
        known: Option<bool>,
        /// Leave it out of the page
        #[arg(long, value_name = "true|false")]
        ignored: Option<bool>,
    },
    /// Remove a device from the list (it comes back if it is seen again)
    Forget { device: String },
    /// Accept every device of the list
    Accept,
    /// Look at the network now
    Scan,
    /// Wake a sleeping device (Wake-on-LAN)
    Wake { device: String },
    /// Does it answer, and how fast
    Ping {
        device: String,
        #[arg(long, default_value_t = 4)]
        count: u32,
    },
    /// Which ports are open
    Ports {
        device: String,
        /// 22,80,8000-8010
        #[arg(long, default_value = "1-1024")]
        ports: String,
        /// Look at more than 1024 ports
        #[arg(long)]
        confirm: bool,
    },
    /// The way to a device
    Trace { device: String },
}

/// What to do with the firewall.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum FirewallAction {
    /// Whether it is on, its rules, and what is always open
    Status,
    /// The services a rule can name, and their ports
    Services,
    /// The rules as the packet filter of the machine gets them
    Show,
    /// Add a rule at the end (the first rule that applies decides). Nothing changes before `apply`
    RuleAdd {
        /// A service (see `firewall services`)
        #[arg(long, conflicts_with = "ports", required_unless_present = "ports")]
        service: Option<String>,
        /// Or ports: 8080/tcp, 6000-6010/udp
        #[arg(long)]
        ports: Option<String>,
        /// any, lan (the local networks), or networks: 192.168.1.0/24,fd00::/8
        #[arg(long, default_value = "lan")]
        from: String,
        /// Refuse instead of letting in
        #[arg(long)]
        deny: bool,
        /// A note
        #[arg(long, default_value = "")]
        note: String,
    },
    /// Remove a rule
    RuleRemove { id: u32 },
    /// Turn a rule on
    RuleEnable { id: u32 },
    /// Turn a rule off
    RuleDisable { id: u32 },
    /// Move a rule one place up, or down
    RuleMove {
        id: u32,
        #[arg(value_parser = ["up", "down"])]
        to: String,
    },
    /// Change the settings
    Set {
        /// What happens to what is refused: nothing is answered (drop), or the other side is told (reject)
        #[arg(long)]
        refuse: Option<crate::firewall::Refuse>,
        /// Minutes an address that tries too many passwords is refused (0: never)
        #[arg(long)]
        ban_minutes: Option<u32>,
    },
    /// Turn the firewall on, or load the changed rules. Without a confirmation in time, what was in force comes back
    Apply {
        /// Seconds to run `feroxd firewall confirm`
        #[arg(long, default_value_t = crate::firewall::CONFIRM_WITHIN)]
        confirm_within: u32,
        /// Keep the rules at once, without a way back
        #[arg(long, conflicts_with = "confirm_within")]
        now: bool,
    },
    /// Keep the rules just loaded
    Confirm,
    /// Bring back the rules in force before, without waiting
    Revert,
    /// Turn the firewall off (its rules are kept)
    Off,
    /// Let an address refused for its wrong passwords come back
    Unban { address: std::net::IpAddr },
}

/// What to do with the VPN.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum VpnAction {
    /// The server, its clients and when they were last seen
    Status,
    /// Turn it on (its keys are made the first time)
    On,
    /// Turn it off
    Off,
    /// Change the settings
    Set {
        /// The UDP port it listens on
        #[arg(long)]
        port: Option<u16>,
        /// Its network (only without clients)
        #[arg(long)]
        subnet: Option<String>,
        /// The name or address the clients connect to, NAME or NAME:PORT (empty: the name of the machine)
        #[arg(long)]
        endpoint: Option<String>,
        /// The DNS servers given to the clients (empty: none)
        #[arg(long)]
        dns: Option<String>,
        /// Let clients reach the network, not only this machine
        #[arg(long)]
        route: bool,
        /// Keep all clients to this machine
        #[arg(long, conflicts_with = "route")]
        no_route: bool,
    },
    /// Add a client and print its file, once: its private key is not kept
    PeerAdd {
        /// Its name (a-z, 0-9, -)
        name: String,
        /// Whose it is
        #[arg(long, default_value = "")]
        account: String,
        /// Where it may go: nas (this machine), lan (its network too), full (all its traffic)
        #[arg(long, value_enum, default_value = "nas")]
        scope: crate::wireguard::Scope,
        /// Print a QR code too
        #[arg(long)]
        qr: bool,
    },
    /// Give a client new keys and print its new file, once
    PeerRenew {
        name: String,
        /// Print a QR code too
        #[arg(long)]
        qr: bool,
    },
    /// Print the file of a client without its private key
    PeerConfig { name: String },
    /// Let a client in again
    PeerEnable { name: String },
    /// Shut a client out, without removing it
    PeerDisable { name: String },
    /// Remove a client
    PeerRemove { name: String },
}

/// What to do with the iSCSI targets.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum IscsiAction {
    /// The targets, who may connect and who is connected
    List,
    /// Make a target and its image /srv/volumes/VOLUME/iscsi/NAME.img, and print its password (once)
    Create {
        /// Its name (a-z, 0-9, -)
        name: String,
        /// The volume that holds the image
        #[arg(long)]
        volume: String,
        /// The size of the disk (500M, 100G, 2T)
        #[arg(long, required_unless_present = "existing")]
        size: Option<String>,
        /// Use the image that is already there
        #[arg(long, conflicts_with = "size")]
        existing: bool,
        /// A machine that may connect, by its IQN (can be repeated)
        #[arg(long = "initiator", required_unless_present = "allow_any")]
        initiators: Vec<String>,
        /// Any machine that knows the password may connect
        #[arg(long, conflicts_with = "initiators")]
        allow_any: bool,
        /// The CHAP user (the name of the target if not given)
        #[arg(long, default_value = "")]
        user: String,
    },
    /// Serve a target again
    Enable { name: String },
    /// Stop serving a target (it is kept)
    Disable { name: String },
    /// Replace the list of the machines that may connect
    Allow {
        name: String,
        /// A machine that may connect, by its IQN (can be repeated)
        #[arg(long = "initiator", required_unless_present = "allow_any")]
        initiators: Vec<String>,
        /// Any machine that knows the password may connect
        #[arg(long, conflicts_with = "initiators")]
        allow_any: bool,
    },
    /// Give a target a new password, and print it (once)
    NewSecret { name: String },
    /// Remove a target. Its image stays, unless --delete-image
    Remove {
        name: String,
        /// Delete the image too: what the disk holds is lost
        #[arg(long)]
        delete_image: bool,
    },
}

/// What to do with the automatic updates.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum UpdateAction {
    /// Show whether updates are on, whether this machine can do them, and the last one
    Status,
    /// Update the packages now (apt, never the kernel, or the command set in the configuration)
    Run,
}

/// What to do with Samba itself.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum SambaAction {
    /// Show the version found, what Feroxd allows with it, and whether Samba is prepared
    Status,
    /// Make smb.conf include the file of the shares Feroxd manages (one line is added, a copy is kept)
    Enable {
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Change how Samba as a whole works (it always asks for SMB 3 at least)
    Set {
        /// Every exchange signed (about 40 % slower on an old processor; not while a guest share is served)
        #[arg(long, conflicts_with = "no_signing")]
        signing: bool,
        /// Exchanges not signed unless the client wants it
        #[arg(long)]
        no_signing: bool,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
}

/// What to do with certificates.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum CertAction {
    /// List the certificate authorities and the certificates
    List,
    /// Make a certificate authority (its certificate is what computers install to trust the NAS)
    Authority {
        /// Its name here (letters, digits, - _ .)
        name: String,
        /// The name computers show for it
        #[arg(long)]
        common_name: String,
        /// How many years it lives
        #[arg(long, default_value_t = 10)]
        years: u32,
    },
    /// Make a certificate for names and addresses, signed by an authority of the NAS
    Create {
        /// Its name here
        name: String,
        /// The authority that signs it
        #[arg(long)]
        authority: String,
        /// A name (nas.home.lan, *.home.lan) or an address (192.168.1.200) it is for (repeat)
        #[arg(long = "for", value_name = "NAME", required = true)]
        names: Vec<String>,
        /// How many days it lives (at most 825; renewed 30 days before its end)
        #[arg(long, default_value_t = crate::certs::MAX_DAYS)]
        days: u32,
    },
    /// Keep a certificate made elsewhere (PEM files)
    Import {
        /// Its name here
        name: String,
        /// The certificate, then the ones that vouch for it
        #[arg(long)]
        cert: PathBuf,
        /// Its private key (an authority may come without it)
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// Make again a certificate made here
    Renew { name: String },
    /// Remove a certificate and its key
    Remove { name: String },
    /// Serve HTTPS with this certificate (--none: plain HTTP only; starting or stopping HTTPS needs a restart)
    Use {
        name: Option<String>,
        #[arg(long, conflicts_with = "name")]
        none: bool,
    },
}

/// What to do with the rsync daemon.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum RsyncAction {
    /// Show whether rsync is there, the networks that may connect, and the shares it serves
    Status,
    /// Change the networks that may connect
    Set {
        /// An address, a network such as 192.168.1.0/24, or * for every computer (repeat it for several)
        #[arg(long = "network", value_name = "NETWORK", required_unless_present = "local_networks")]
        networks: Vec<String>,
        /// Go back to the private networks
        #[arg(long, conflicts_with = "networks")]
        local_networks: bool,
    },
    /// Show whether an account has an rsync key, make one (it replaces the one it had, and is shown once) or take it back
    Key {
        /// The account
        name: String,
        /// Make a key
        #[arg(long, conflicts_with = "remove")]
        make: bool,
        /// Take the key back
        #[arg(long)]
        remove: bool,
    },
}

/// What to do with SFTP.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum SftpAction {
    /// Show whether OpenSSH is there, how accounts log in, and the keys of this machine (to check a first connection)
    Status,
    /// Change how the accounts log in
    Set {
        /// With their password or a key
        #[arg(long, conflicts_with = "no_passwords")]
        passwords: bool,
        /// With a key only
        #[arg(long)]
        no_passwords: bool,
    },
    /// Show the SSH keys of a user, or replace them (with --set: the lines of an authorized_keys file, on the
    /// standard input; nothing removes them all)
    Keys {
        /// The user
        name: String,
        /// Replace the keys by the ones read on the standard input
        #[arg(long)]
        set: bool,
    },
}

/// What to do with shares.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ShareAction {
    /// List the shares of Feroxd (shares.toml), and the ones written in smb.conf by hand
    List,
    /// Share a folder
    Add {
        /// The name clients see
        name: String,
        /// The folder to share (it must exist and Feroxd must accept it); not needed with --volume
        #[arg(required_unless_present = "volume")]
        path: Option<String>,
        /// Share the folder NAME of this volume (/srv/volumes/VOLUME/NAME, made if needed)
        #[arg(long, conflicts_with = "path")]
        volume: Option<String>,
        /// With --volume: the name of the folder, when it is not the name of the share
        #[arg(long, requires = "volume")]
        folder: Option<String>,
        /// A description
        #[arg(long)]
        description: Option<String>,
        /// Who may do what: NAME=r or NAME=rw, @group=..., *=... for every account (repeat). Without it, nobody.
        #[arg(long = "allow", value_name = "WHO=r|rw")]
        allow: Vec<String>,
        /// A service that serves it (repeat; default: smb)
        #[arg(long = "service", value_name = "SERVICE")]
        services: Vec<String>,
        /// No password needed (Samba's guest access)
        #[arg(long)]
        guest: bool,
        /// SMB traffic not encrypted (faster on an old processor)
        #[arg(long)]
        no_smb_encrypt: bool,
        /// Macs may back up into it with Time Machine (SMB)
        #[arg(long)]
        time_machine: bool,
        /// NFS: a computer that may mount it, HOST=r or HOST=rw (an address, a network, a name, *; repeat)
        #[arg(long = "nfs-client", value_name = "HOST=r|rw")]
        nfs_clients: Vec<String>,
        /// NFS: what becomes of the accounts of the computers (none: their root stays root, for Proxmox)
        #[arg(long, value_enum, value_name = "root|none|all")]
        nfs_squash: Option<crate::nfs::Squash>,
        /// WebDAV on a port of its own, where this share alone is served
        #[arg(long, value_name = "PORT")]
        webdav_port: Option<u16>,
        /// The most the folder may hold, such as 500M or 100G (the volume needs project quotas)
        #[arg(long, value_name = "SIZE")]
        quota: Option<String>,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Change a share of Feroxd
    Set {
        /// The name of the share
        name: String,
        /// Another name for the share
        #[arg(long, value_name = "NAME")]
        rename: Option<String>,
        /// Another folder
        #[arg(long)]
        path: Option<String>,
        /// Give the folder of the share another name (a folder inside a volume; the files stay)
        #[arg(long, value_name = "NAME", conflicts_with = "path")]
        folder: Option<String>,
        /// The description (empty to remove it)
        #[arg(long)]
        description: Option<String>,
        /// Give a right: NAME=r or NAME=rw, @group=..., *=... (repeat)
        #[arg(long = "allow", value_name = "WHO=r|rw")]
        allow: Vec<String>,
        /// Take away every right of NAME, @group or * (repeat)
        #[arg(long = "deny", value_name = "WHO")]
        deny: Vec<String>,
        /// Nobody may use it any more (every right is taken away)
        #[arg(long, conflicts_with = "allow")]
        nobody: bool,
        /// The services that serve it (repeat; replaces the list)
        #[arg(long = "service", value_name = "SERVICE")]
        services: Vec<String>,
        /// No password needed
        #[arg(long, conflicts_with = "no_guest")]
        guest: bool,
        /// A password is needed
        #[arg(long)]
        no_guest: bool,
        /// SMB traffic encrypted (slow on an old processor)
        #[arg(long, conflicts_with = "no_smb_encrypt")]
        smb_encrypt: bool,
        /// SMB traffic not encrypted
        #[arg(long)]
        no_smb_encrypt: bool,
        /// Macs may back up into it with Time Machine (SMB)
        #[arg(long, conflicts_with = "no_time_machine")]
        time_machine: bool,
        /// No Time Machine
        #[arg(long)]
        no_time_machine: bool,
        /// NFS: let a computer mount it, HOST=r or HOST=rw (repeat)
        #[arg(long = "nfs-client", value_name = "HOST=r|rw")]
        nfs_clients: Vec<String>,
        /// NFS: a computer may no longer mount it (repeat)
        #[arg(long = "no-nfs-client", value_name = "HOST")]
        no_nfs_clients: Vec<String>,
        /// NFS: what becomes of the accounts of the computers
        #[arg(long, value_enum, value_name = "root|none|all")]
        nfs_squash: Option<crate::nfs::Squash>,
        /// WebDAV on a port of its own, where this share alone is served
        #[arg(long, value_name = "PORT", conflicts_with = "no_webdav_port")]
        webdav_port: Option<u16>,
        /// WebDAV back under /dav/ of the interface
        #[arg(long)]
        no_webdav_port: bool,
        /// The most the folder may hold, such as 500M or 100G (the volume needs project quotas)
        #[arg(long, value_name = "SIZE", conflicts_with = "no_quota")]
        quota: Option<String>,
        /// Take the size limit away
        #[arg(long)]
        no_quota: bool,
        /// Serve the share again
        #[arg(long, conflicts_with = "disable")]
        enable: bool,
        /// Close the share: nothing serves it, but it is kept (its volume can then be unmounted)
        #[arg(long)]
        disable: bool,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
    /// Give the folder of a share to the group of the shares, so that who may write in shares.toml can write in it
    Prepare {
        /// The name of the share
        name: String,
    },
    /// Stop sharing a folder (its files are not touched)
    Remove {
        /// The name of the share
        name: String,
        /// Accept to change a Samba newer than the tested versions
        #[arg(long)]
        confirm: bool,
    },
}

/// What to do with what is under way.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum OperationsAction {
    /// List what is under way
    List {
        /// Only this account's (the system's own: an empty name)
        #[arg(long)]
        user: Option<String>,
    },
    /// Stop what can be stopped: files, archives, uploads. Work on disks and packages is not stopped, and said
    Cancel {
        /// Everything of this account
        #[arg(long, conflicts_with_all = ["id", "all"])]
        user: Option<String>,
        /// One operation, by the id `list` gives
        #[arg(long, conflicts_with = "all")]
        id: Option<String>,
        /// Everything of every account
        #[arg(long)]
        all: bool,
    },
}

/// What to do with the configuration file.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ConfigAction {
    /// Print where the configuration file is
    Path,
    /// Print the settings in force (passwords are never printed)
    Show,
    /// Check that the file is acceptable
    Check,
    /// Create the file with a random administrator password if it does not exist
    Init,
    /// Save all the settings, shares, accounts, keys and certificates in one file (it holds secrets)
    Export {
        /// The file to write (`-`: print it)
        file: std::path::PathBuf,
    },
    /// Put back the files of such a copy; what is replaced is kept as NAME.before-restore
    Import {
        file: std::path::PathBuf,
    },
}

fn config_export(cli: &Cli, file: &std::path::Path) -> ExitCode {
    let done = load_config_quietly(&cli.config).and_then(|config| {
        let places = crate::configbackup::Places { config: &cli.config, state_dir: &config.state_dir };
        let text = crate::configbackup::export(&places)?;
        if file.as_os_str() == "-" {
            println!("{text}");
            return Ok(());
        }
        crate::fsutil::write_private(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    });
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}

fn config_import(cli: &Cli, file: &std::path::Path) -> ExitCode {
    let done = std::fs::read_to_string(file)
        .map_err(|e| format!("{}: {e}", file.display()))
        .and_then(|text| {
            // the state folder of the machine as it is now; a broken configuration can be repaired this way too
            let state_dir = load_config_quietly(&cli.config).unwrap_or_default().state_dir;
            crate::configbackup::restore(&crate::configbackup::Places { config: &cli.config, state_dir: &state_dir }, &text)
        });
    match done {
        Ok(files) => {
            println!("{} files put back. Restart the service (systemctl restart feroxd) for them to apply.", files.len());
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn load_config_quietly(path: &std::path::Path) -> Result<crate::config::Config, String> {
    crate::config::Config::load(path).map_err(|e| e.to_string())
}

/// Prints an error and returns the failure exit code.
pub fn fail(message: &str) -> ExitCode {
    eprintln!("feroxd: {message}");
    ExitCode::FAILURE
}

/// The number of the user the program runs as. Without a Unix system (only to develop on another one) it is root.
fn effective_user() -> u32 {
    #[cfg(unix)]
    {
        rustix::process::geteuid().as_raw()
    }
    #[cfg(not(unix))]
    {
        0
    }
}

/// Feroxd changes disks, shares and accounts, and reads a configuration only root can read: its commands are for the
/// administrator of the machine and nobody else.
fn check_root(user: u32) -> Result<(), String> {
    if user == 0 {
        Ok(())
    } else {
        Err("this command must be run as root (for example: sudo feroxd ...)".to_owned())
    }
}

/// Reads the arguments, runs the command and returns the exit code.
pub fn main() -> ExitCode {
    let cli = Cli::parse();
    // the picture worker runs with no rights at all, and touches nothing but its standard input and output
    if let Command::ThumbWorker { kind } = &cli.command {
        return crate::thumbs::worker(kind);
    }
    if let Err(message) = check_root(effective_user()) {
        return report_error(&cli, &message);
    }
    match &cli.command {
        Command::Run => serve::run(&cli.config),
        Command::ThumbWorker { .. } => ExitCode::FAILURE,
        Command::Status => status(&cli),
        Command::Disks => disks(&cli),
        Command::Smart { disk, test } => smart(&cli, disk, test.as_deref()),
        Command::CheckPath { path } => check_path(&cli, path),
        Command::SetPassword => set_password(&cli.config),
        Command::Admin { action } => match action {
            AdminAction::Enable => admin_enable(&cli),
            AdminAction::Link {
                minutes,
                base,
                reset_totp,
            } => admin_link(&cli, *minutes, base.as_deref(), *reset_totp),
        },
        Command::Config { action } => match action {
            ConfigAction::Path => {
                println!("{}", cli.config.display());
                ExitCode::SUCCESS
            }
            ConfigAction::Show => config_show(&cli),
            ConfigAction::Check => config_check(&cli),
            ConfigAction::Init => config_init(&cli),
            ConfigAction::Export { file } => config_export(&cli, file),
            ConfigAction::Import { file } => config_import(&cli, file),
        },
        Command::Samba { action } => match action {
            SambaAction::Status => samba_status(&cli),
            SambaAction::Enable { confirm } => samba_enable(&cli, *confirm),
            SambaAction::Set {
                signing,
                no_signing,
                confirm,
            } => samba_set(
                &cli,
                (*signing || *no_signing).then_some(*signing),
                *confirm,
            ),
        },
        Command::Cert { action } => cert_command(&cli, action),
        Command::Rsync { action } => match action {
            RsyncAction::Status => rsync_status(&cli),
            RsyncAction::Set { networks, .. } => rsync_set(&cli, networks),
            RsyncAction::Key { name, make, remove } => rsync_key(&cli, name, *make, *remove),
        },
        Command::Sftp { action } => match action {
            SftpAction::Status => sftp_status(&cli),
            SftpAction::Set {
                passwords,
                no_passwords,
            } => sftp_set(&cli, (*passwords || *no_passwords).then_some(*passwords)),
            SftpAction::Keys { name, set } => sftp_keys(&cli, name, *set),
        },
        Command::Share { action } => match action {
            ShareAction::List => share_list(&cli),
            ShareAction::Add {
                name,
                path,
                volume,
                folder,
                description,
                allow,
                services,
                guest,
                no_smb_encrypt,
                time_machine,
                nfs_clients,
                nfs_squash,
                webdav_port,
                quota,
                confirm,
            } => {
                let mut nfs = std::collections::BTreeMap::new();
                for item in nfs_clients {
                    match parse_nfs_client(item) {
                        Ok((who, right)) => {
                            nfs.insert(who, right);
                        }
                        Err(e) => return report_error(&cli, &e),
                    }
                }
                let quota = match quota.as_deref().map(crate::quota::parse_size).transpose() {
                    Ok(q) => q,
                    Err(e) => return report_error(&cli, &e),
                };
                share_add(
                    &cli,
                    name,
                    path.as_deref()
                        .or(volume.as_deref().map(|_| ""))
                        .unwrap_or(""),
                    volume.as_deref().map(|v| (v, folder.as_deref())),
                    description.as_deref(),
                    allow,
                    services,
                    (*guest, !*no_smb_encrypt, *webdav_port, quota),
                    (*time_machine, nfs, nfs_squash.unwrap_or_default()),
                    *confirm,
                )
            }
            ShareAction::Set {
                name,
                rename,
                path,
                folder,
                description,
                allow,
                deny,
                nobody,
                services,
                guest,
                no_guest,
                smb_encrypt,
                no_smb_encrypt,
                time_machine,
                no_time_machine,
                nfs_clients,
                no_nfs_clients,
                nfs_squash,
                webdav_port,
                no_webdav_port,
                quota,
                no_quota,
                enable,
                disable,
                confirm,
            } => {
                let quota = match quota.as_deref().map(crate::quota::parse_size).transpose() {
                    Ok(q) => q,
                    Err(e) => return report_error(&cli, &e),
                };
                let change = ShareEdit {
                    rename: rename.clone(),
                    folder: folder.clone(),
                    path: path.clone(),
                    description: description.clone(),
                    allow: allow.clone(),
                    deny: deny.clone(),
                    nobody: *nobody,
                    services: services.clone(),
                    guest: (*guest || *no_guest).then_some(*guest),
                    smb_encrypt: (*smb_encrypt || *no_smb_encrypt).then_some(*smb_encrypt),
                    time_machine: (*time_machine || *no_time_machine).then_some(*time_machine),
                    nfs_clients: nfs_clients.clone(),
                    no_nfs_clients: no_nfs_clients.clone(),
                    nfs_squash: *nfs_squash,
                    webdav_port: if *no_webdav_port {
                        Some(None)
                    } else {
                        webdav_port.map(Some)
                    },
                    enabled: (*enable || *disable).then_some(*enable),
                    quota: if *no_quota {
                        Some(None)
                    } else {
                        quota.map(Some)
                    },
                };
                share_set(&cli, name, &change, *confirm)
            }
            ShareAction::Remove { name, confirm } => share_remove(&cli, name, *confirm),
            ShareAction::Prepare { name } => share_prepare(&cli, name),
        },
        Command::Reload => reload(&cli),
        Command::Operations { action } => operations(&cli, action),
        Command::Permissions => permissions_list(&cli),
        Command::Disk { action } => match action {
            DiskAction::Partition {
                disk,
                parts,
                confirm,
            } => disk_partition(&cli, disk, parts, confirm),
            DiskAction::AddPartition { disk, size, at } => {
                disk_add_partition(&cli, disk, size, *at)
            }
            DiskAction::DeletePartition { partition, confirm } => {
                partition_delete(&cli, partition, confirm)
            }
            DiskAction::Resize { device, size } => disk_resize(&cli, device, *size),
            DiskAction::Format {
                device,
                label,
                confirm,
            } => storage_command(
                &cli,
                &format!("Format {device}"),
                device,
                confirm,
                |s, free, t| s.format(free, label, t),
            ),
        },
        Command::Raid { action } => match action {
            RaidAction::Create {
                name,
                level,
                devices,
                confirm,
            } => raid_create(&cli, name, level, devices, confirm),
            RaidAction::Add {
                array,
                device,
                confirm,
            } => storage_command(
                &cli,
                &format!("Add {device} to {array}"),
                device,
                confirm,
                |s, free, t| s.raid_add(array, free, t),
            ),
            RaidAction::Dissolve { array, confirm } => raid_dissolve(&cli, array, confirm),
            RaidAction::Stop { array } => storage_command(
                &cli,
                &format!("Stop RAID {array}"),
                array,
                array,
                |s, free, t| s.raid_stop(free, t),
            ),
        },
        Command::Volume { action } => match action {
            VolumeAction::List => volume_list(&cli),
            VolumeAction::Create {
                name,
                device,
                keep,
                confirm,
            } => storage_command(
                &cli,
                &format!("Create volume {name}"),
                device,
                confirm,
                |s, free, t| s.volume_create(name, free, *keep, t).map(|_| ()),
            ),
            VolumeAction::Remove { name } => volume_remove(&cli, name),
            VolumeAction::Unmount { name } => volume_unmount(&cli, name),
            VolumeAction::Mount { name } => {
                run_task(&cli, &format!("Mount volume {name}"), |s, t| {
                    s.volume_mount(name, t)
                })
            }
        },
        Command::Backup { action } => backup_command(&cli, action),
        Command::Iscsi { action } => iscsi_command(&cli, action),
        Command::Link { action } => link_command(&cli, action),
        Command::Schedule { action } => schedule_command(&cli, action),
        Command::Notify { action: NotifyAction::Test } => notify_test(&cli),
        Command::Versions { share, path } => versions_list(&cli, share, path),
        Command::RestoreVersion { share, path, snapshot, beside } => {
            version_restore(&cli, share, path, snapshot, *beside)
        }
        Command::Devices { action } => devices_command(&cli, action),
        Command::Firewall { action } => firewall_command(&cli, action),
        Command::Vpn { action } => vpn_command(&cli, action),
        Command::Ups { action } => monitoring::ups(&cli, action),
        Command::Snmp { action } => monitoring::snmp(&cli, action),
        Command::Time { action } => monitoring::time(&cli, action),
        Command::Wol { action } => monitoring::wol(&cli, action),
        Command::Update { action } => match action {
            UpdateAction::Status => update_status(&cli),
            UpdateAction::Run => update_run(&cli),
        },
        Command::User { action } => match action {
            UserAction::List { all } => user_list(&cli, *all),
            UserAction::Grant { name, confirm } => user_grant(&cli, name, *confirm),
            UserAction::Perms {
                name,
                set,
                add,
                remove,
                none,
            } => user_perms(&cli, name, set, add, remove, *none),
            UserAction::Require {
                name,
                password_level,
                totp,
                web,
            } => user_require(
                &cli,
                name,
                password_level.as_deref(),
                totp.as_deref(),
                web.as_deref(),
            ),
            UserAction::TotpReset { name } => user_totp_reset(&cli, name),
            UserAction::KeyList { name } => user_key(&cli, name, &KeyDo::List),
            UserAction::KeyAdd { name, label } => user_key(&cli, name, &KeyDo::Add(label)),
            UserAction::KeyRemove { name, id } => user_key(&cli, name, &KeyDo::Remove(id)),
            UserAction::S3KeyList { name } => user_s3_key(&cli, name, &KeyDo::List),
            UserAction::S3KeyAdd { name, label } => user_s3_key(&cli, name, &KeyDo::Add(label)),
            UserAction::S3KeyRemove { name, id } => user_s3_key(&cli, name, &KeyDo::Remove(id)),
            UserAction::Revoke { name, confirm } => {
                let code = account_change(
                    &cli,
                    &format!("account {name} can no longer open shares"),
                    |a| a.revoke_access(name, *confirm),
                );
                if code == ExitCode::SUCCESS {
                    let _ = crate::rsync::Keys::beside(share_file(&cli).path()).revoke(name);
                }
                code
            }
            UserAction::Add {
                name,
                groups,
                confirm,
            } => user_add(&cli, name, groups, *confirm),
            UserAction::Passwd { name, confirm } => user_passwd(&cli, name, *confirm),
            UserAction::Remove { name, confirm } => {
                let code = account_change(&cli, &format!("user {name} removed"), |a| {
                    a.remove_user(name, *confirm)
                });
                if code == ExitCode::SUCCESS
                    && let Ok(config) = Config::load(&cli.config)
                {
                    let _ = crate::appkeys::AppKeys::in_dir(&config.state_dir).revoke_all(name);
                    let _ = crate::rsync::Keys::beside(share_file(&cli).path()).revoke(name);
                    let _ = crate::s3::keys::S3Keys::in_dir(&config.state_dir).revoke_all(name);
                    crate::sharelinks::Store::in_dir(&config.state_dir).remove_of(name);
                }
                code
            }
        },
        Command::Group { action } => match action {
            GroupAction::List => group_list(&cli),
            GroupAction::Add { name, confirm } => {
                account_change(&cli, &format!("group {name} created"), |a| {
                    a.add_group(name, *confirm)
                })
            }
            GroupAction::Remove { name, confirm } => {
                account_change(&cli, &format!("group {name} removed"), |a| {
                    a.remove_group(name, *confirm)
                })
            }
            GroupAction::Join {
                group,
                user,
                confirm,
            } => account_change(&cli, &format!("user {user} added to group {group}"), |a| {
                a.set_member(group, user, true, *confirm)
            }),
            GroupAction::Leave {
                group,
                user,
                confirm,
            } => account_change(
                &cli,
                &format!("user {user} removed from group {group}"),
                |a| a.set_member(group, user, false, *confirm),
            ),
        },
    }
}

fn print_json<T: Serialize>(value: &T) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(e) => println!("{{\"error\": \"{e}\"}}"),
    }
}

/// The error text, with the usual cause of a refused read spelled out.
fn describe(error: &ConfigError) -> String {
    match error {
        ConfigError::Read(_, e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            format!("{error} (the file can only be read by root: run the command as root)")
        }
        _ => error.to_string(),
    }
}

fn load_config(path: &Path) -> Result<Config, ExitCode> {
    Config::load(path).map_err(|e| fail(&describe(&e)))
}

// ---------------------------------------------------------------------------------------------- numbers

/// A size in bytes written for people (`465.8 GiB`).
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn human_duration(seconds: u64) -> String {
    let (days, hours, minutes) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
    );
    if days > 0 {
        format!("{days} d {hours} h {minutes} min")
    } else if hours > 0 {
        format!("{hours} h {minutes} min")
    } else {
        format!("{minutes} min {} s", seconds % 60)
    }
}

// --------------------------------------------------------------------------------------------- machine

fn summary_of(cli: &Cli) -> Result<Summary, ExitCode> {
    let config = load_config(&cli.config)?;
    Ok(collect_summary(
        &RealFs::new(),
        Duration::ZERO,
        &anchors_for(&config, &cli.config),
    ))
}

fn status(cli: &Cli) -> ExitCode {
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    if cli.json {
        print_json(&summary);
    } else {
        print!("{}", format_status(&summary));
    }
    ExitCode::SUCCESS
}

fn format_status(s: &Summary) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} (Feroxd {})",
        s.hostname.as_deref().unwrap_or("unknown host"),
        s.version
    );
    if let Some(up) = s.uptime_seconds {
        let _ = writeln!(out, "Uptime:  {}", human_duration(up));
    }
    if let Some([one, five, fifteen]) = s.load {
        let _ = writeln!(out, "Load:    {one:.2} {five:.2} {fifteen:.2}");
    }
    if let Some(m) = &s.memory {
        let _ = writeln!(
            out,
            "Memory:  {} used of {} (swap: {} used of {})",
            human_size(m.used_kib * 1024),
            human_size(m.total_kib * 1024),
            human_size(m.swap_used_kib * 1024),
            human_size(m.swap_total_kib * 1024)
        );
    }
    for v in &s.volumes {
        let percent = (v.used_bytes * 100)
            .checked_div(v.used_bytes + v.available_bytes)
            .unwrap_or(0);
        let _ = writeln!(
            out,
            "Volume:  {} ({}) {} used of {} ({percent}%)",
            v.mount_point,
            v.fs_type,
            human_size(v.used_bytes),
            human_size(v.total_bytes)
        );
    }
    let protected = s.disks.iter().filter(|d| d.protected).count();
    let _ = writeln!(
        out,
        "Disks:   {} ({protected} protected, {} free) - see `feroxd disks`",
        s.disks.len(),
        s.disks.len() - protected
    );
    if !s.warnings.is_empty() {
        let _ = writeln!(out, "Warnings:");
        for w in &s.warnings {
            let _ = writeln!(out, "  - {w}");
        }
    }
    out
}

fn disks(cli: &Cli) -> ExitCode {
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    if cli.json {
        print_json(&summary.disks);
    } else {
        print!("{}", format_disks(&summary.disks));
        for w in &summary.warnings {
            eprintln!("feroxd: warning: {w}");
        }
    }
    ExitCode::SUCCESS
}

fn smart(cli: &Cli, disk: &str, test: Option<&str>) -> ExitCode {
    let runner = feroxd_sys::exec::RealRunner::new();
    if let Some(kind) = test {
        return match crate::smart::start_test(&runner, disk, kind) {
            Ok(()) => {
                if let Some(j) = journal_of(cli) {
                    j.info("disks", &format!("a {kind} self-test of {disk} was started (command line)"));
                }
                print_applied(cli, &format!("a {kind} self-test of {disk} started"), None, serde_json::json!({}));
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        };
    }
    match crate::smart::read(&runner, disk) {
        Ok(r) => {
            if cli.json {
                print_json(&r);
            } else {
                println!("{} {} ({}), {}", r.device, r.model, r.serial, match r.passed {
                    Some(true) => "health: passed",
                    Some(false) => "health: FAILING",
                    None => "health: unknown",
                });
                if let Some(t) = r.temperature {
                    println!("temperature: {t} °C");
                }
                if let Some(h) = r.hours {
                    println!("power on: {h} hours");
                }
                for a in &r.attributes {
                    println!("{:>3} {:<28} {:>3} (worst {:>3}, threshold {:>3}) raw {}", a.id, a.name, a.value, a.worst, a.threshold, a.raw);
                }
                for t in &r.tests {
                    println!("test: {} at {} h: {}", t.kind, t.hours, t.status);
                }
                for w in &r.warnings {
                    println!("WARNING: {w}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    }
}

fn format_disks(disks: &[DiskDto]) -> String {
    use std::fmt::Write;
    if disks.is_empty() {
        return "no disk found\n".to_owned();
    }
    let mut out = String::new();
    let _ = writeln!(out, "{:<12} {:<8} {:>10}  STATE", "NAME", "TYPE", "SIZE");
    for d in disks {
        let state = if d.protected { "PROTECTED" } else { "free" };
        let model = d.model.as_deref().unwrap_or("");
        let _ = writeln!(
            out,
            "{:<12} {:<8} {:>10}  {state}  {model}",
            d.name,
            d.kind,
            human_size(d.size_bytes)
        );
        for reason in &d.protected_reasons {
            let _ = writeln!(out, "    - {reason}");
        }
        for p in &d.partitions {
            let state = if p.protected { "in use" } else { "free" };
            let _ = writeln!(
                out,
                "  {:<10} {:<8} {:>10}  {state}  {}",
                p.name,
                "part",
                human_size(p.size_sectors.saturating_mul(512)),
                p.mounted_at.join(" ")
            );
        }
        for r in &d.free_regions {
            let _ = writeln!(
                out,
                "  {:<10} {:<8} {:>10}  unallocated, starts at sector {}",
                "(room)",
                "free",
                human_size(r.size_sectors.saturating_mul(512)),
                r.start_sector
            );
        }
    }
    out
}

#[derive(Serialize)]
struct PathVerdict<'a> {
    path: &'a str,
    allowed: bool,
    reasons: Vec<String>,
}

fn check_path(cli: &Cli, target: &str) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let anchors = anchors_for(&config, &cli.config);
    let (allowed, path, reasons) = match authorize_place(&RealFs::new(), &anchors, target) {
        Ok(place) => (true, place.path().to_owned(), Vec::new()),
        Err(PlaceError::Refused { path, reasons }) => (false, path, reasons),
        Err(e) => return fail(&e.to_string()),
    };
    if cli.json {
        print_json(&PathVerdict {
            path: &path,
            allowed,
            reasons,
        });
    } else if allowed {
        println!("{path}: allowed");
    } else {
        println!("{path}: REFUSED");
        for reason in &reasons {
            println!("  - {reason}");
        }
    }
    if allowed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

// ------------------------------------------------------------------------------------------------ Samba

/// Prints a failure: as JSON with `--json`, as a sentence otherwise.
fn report_error(cli: &Cli, message: &str) -> ExitCode {
    if cli.json {
        print_json(&serde_json::json!({ "ok": false, "error": message }));
        ExitCode::FAILURE
    } else {
        fail(message)
    }
}

fn samba_status(cli: &Cli) -> ExitCode {
    let runner = RealRunner::new();
    let status = Samba::standard(&runner).status();
    if cli.json {
        print_json(&status);
    } else {
        if status.installed {
            println!(
                "Samba:   version {}",
                status.version.as_deref().unwrap_or("not readable")
            );
        } else {
            println!("Samba:   not installed");
        }
        println!("Support: {} - {}", status.support, status.explanation);
        println!("Config:  {}", status.config_file);
        println!(
            "Shares:  managed in {} ({})",
            status.include_file,
            if status.include_enabled {
                "included by the configuration"
            } else {
                "NOT included yet: run `feroxd samba enable`"
            }
        );
    }
    ExitCode::SUCCESS
}

fn print_applied(cli: &Cli, text: &str, warning: Option<&String>, extra: serde_json::Value) {
    if cli.json {
        let mut value = serde_json::json!({ "ok": true, "warning": warning });
        if let (Some(base), Some(more)) = (value.as_object_mut(), extra.as_object()) {
            base.extend(more.clone());
        }
        print_json(&value);
    } else {
        println!("{text}");
        if let Some(w) = warning {
            eprintln!("feroxd: warning: {w}");
        }
    }
}

fn journal_of(cli: &Cli) -> Option<feroxd_core::journal::Journal> {
    Config::load(&cli.config)
        .ok()
        .map(|c| serve::open_journal(&c))
}

fn samba_enable(cli: &Cli, confirm: bool) -> ExitCode {
    let runner = RealRunner::new();
    let samba = Samba::standard(&runner);
    match samba.enable(confirm) {
        Ok(applied) => {
            if let Some(journal) = journal_of(cli) {
                journal.info(
                    "samba",
                    "smb.conf now includes the shares managed by Feroxd",
                );
            }
            print_applied(
                cli,
                "smb.conf includes the shares managed by Feroxd (a copy of the original is kept beside it)",
                applied.warning.as_ref(),
                serde_json::json!({}),
            );
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e.message),
    }
}

fn samba_set(cli: &Cli, signing: Option<bool>, confirm: bool) -> ExitCode {
    let Some(signing) = signing else {
        return report_error(cli, "nothing to change: give --signing or --no-signing");
    };
    let file = share_file(cli);
    let mut settings = match file.smb() {
        Ok(s) => s,
        Err(e) => return report_error(cli, &e),
    };
    settings.signing = signing;
    if let Err(e) = file.set_smb(settings) {
        return report_error(cli, &e);
    }
    let done = if signing {
        "Samba signs every exchange"
    } else {
        "Samba signs only when the client wants it"
    };
    change_shares(cli, done, confirm, |_| Ok(()))
}

fn cert_command(cli: &Cli, action: &CertAction) -> ExitCode {
    let store = crate::certs::Store::new(crate::certs::dir_beside(&cli.config));
    let now = feroxd_core::time::now();
    let made = |r: Result<crate::certs::Info, String>, what: &str| match r {
        Ok(info) => {
            if let Some(journal) = journal_of(cli) {
                journal.info(
                    "certificates",
                    &format!("{what} {} (command line)", info.name),
                );
            }
            tell_service_of(cli);
            print_applied(
                cli,
                &format!("{what} {}", info.name),
                None,
                serde_json::to_value(&info).unwrap_or_default(),
            );
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    };
    match action {
        CertAction::List => {
            let list = store.list();
            if cli.json {
                print_json(&list);
            } else if list.is_empty() {
                println!("no certificate");
            } else {
                for c in list {
                    println!(
                        "{:<20} {:<11} {} (until {}){}",
                        c.name,
                        if c.authority {
                            "authority"
                        } else {
                            "certificate"
                        },
                        if c.names.is_empty() {
                            c.subject.clone()
                        } else {
                            c.names.join(", ")
                        },
                        feroxd_core::time::UtcTime::from_unix(
                            u64::try_from(c.not_after).unwrap_or(0)
                        )
                        .date_string(),
                        if c.made.is_some() { ", made here" } else { "" }
                    );
                }
            }
            ExitCode::SUCCESS
        }
        CertAction::Authority {
            name,
            common_name,
            years,
        } => made(
            store.create_authority(name, common_name, *years, now),
            "made the certificate authority",
        ),
        CertAction::Create {
            name,
            authority,
            names,
            days,
        } => made(
            store.create_certificate(name, authority, names, *days, now),
            "made the certificate",
        ),
        CertAction::Import { name, cert, key } => {
            let read = |p: &PathBuf| {
                std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
            };
            let r = read(cert).and_then(|c| {
                let k = key.as_ref().map(read).transpose()?;
                store.import(name, &c, k.as_deref())
            });
            made(r, "imported the certificate")
        }
        CertAction::Renew { name } => made(store.renew(name, now), "renewed the certificate"),
        CertAction::Remove { name } => match store.remove(name) {
            Ok(()) => {
                print_applied(
                    cli,
                    &format!("removed the certificate {name}"),
                    None,
                    serde_json::json!({}),
                );
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
        CertAction::Use { name, none } => {
            if name.is_none() && !none {
                return report_error(cli, "give the name of a certificate, or --none");
            }
            let mut change = serde_json::Map::new();
            change.insert(
                "certificate".to_owned(),
                name.clone()
                    .map_or(serde_json::Value::Null, serde_json::Value::String),
            );
            match crate::config::store_settings(&cli.config, &change) {
                Ok(_) => {
                    tell_service_of(cli);
                    print_applied(
                        cli,
                        &format!(
                            "HTTPS uses {} (restart Feroxd if HTTPS starts or stops)",
                            name.as_deref().unwrap_or("no certificate")
                        ),
                        None,
                        serde_json::json!({}),
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => report_error(cli, &e.to_string()),
            }
        }
    }
}

fn rsync_status(cli: &Cli) -> ExitCode {
    let file = share_file(cli);
    let (settings, shares) = match file.rsync().and_then(|s| file.all().map(|a| (s, a))) {
        Ok(x) => x,
        Err(e) => return report_error(cli, &e),
    };
    let o = crate::rsync::overview(&settings);
    let served: Vec<&str> = shares
        .iter()
        .filter(|s| s.served_by("rsync"))
        .map(|s| s.name.as_str())
        .collect();
    if cli.json {
        print_json(&serde_json::json!({
            "installed": o.installed, "networks": o.networks, "default": o.default, "shares": served,
        }));
        return ExitCode::SUCCESS;
    }
    println!(
        "rsync:     {}",
        if o.installed {
            "installed"
        } else {
            "not installed (package rsync)"
        }
    );
    println!("Networks:  {}", o.networks.join(" "));
    for name in served {
        println!("Share:     {name}");
    }
    ExitCode::SUCCESS
}

fn rsync_set(cli: &Cli, networks: &[String]) -> ExitCode {
    let settings = crate::rsync::RsyncSettings {
        networks: networks.to_vec(),
    };
    if let Err(e) = share_file(cli).set_rsync(&settings) {
        return report_error(cli, &e);
    }
    let done = format!("rsync accepts connections from {}", settings.allowed().join(" "));
    change_shares(cli, &done, false, |_| Ok(()))
}

fn rsync_key(cli: &Cli, name: &str, make: bool, remove: bool) -> ExitCode {
    let keys = crate::rsync::Keys::beside(share_file(cli).path());
    let note = |text: &str| {
        if let Some(j) = journal_of(cli) {
            j.info("login", text);
        }
    };
    if make {
        let passwd = std::fs::read_to_string(crate::accounts::DEFAULT_PASSWD).unwrap_or_default();
        if !crate::rsync::can_have_key(&passwd, name) {
            return report_error(
                cli,
                &format!("{name} is not an account of this machine that can have an rsync key"),
            );
        }
        return match keys.make(name, auth::unix_now()) {
            Ok(secret) => {
                note(&format!("an rsync key of {name} was made (command line)"));
                if cli.json {
                    print_json(&serde_json::json!({ "secret": secret }));
                } else {
                    println!("{secret}");
                    eprintln!("Shown this once: it is the password of {name} for rsync.");
                }
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        };
    }
    if remove {
        return match keys.revoke(name) {
            Ok(true) => {
                note(&format!("the rsync key of {name} was taken back (command line)"));
                print_applied(
                    cli,
                    &format!("the rsync key of {name} is taken back"),
                    None,
                    serde_json::json!({}),
                );
                ExitCode::SUCCESS
            }
            Ok(false) => report_error(cli, &format!("{name} has no rsync key")),
            Err(e) => report_error(cli, &e),
        };
    }
    let created = keys.created(name);
    if cli.json {
        print_json(&serde_json::json!({ "created": created }));
    } else {
        println!(
            "{name} has {} rsync key",
            if created.is_some() { "an" } else { "no" }
        );
    }
    ExitCode::SUCCESS
}

fn sftp_status(cli: &Cli) -> ExitCode {
    let settings = match share_file(cli).sftp() {
        Ok(s) => s,
        Err(e) => return report_error(cli, &e),
    };
    let o = crate::sftp::overview(settings);
    if cli.json {
        print_json(&o);
        return ExitCode::SUCCESS;
    }
    println!(
        "OpenSSH:   {}",
        if o.installed {
            "installed"
        } else {
            "not installed (package openssh-server)"
        }
    );
    println!(
        "Log in:    {}",
        if o.settings.passwords {
            "password or key"
        } else {
            "key only"
        }
    );
    for k in &o.host_keys {
        println!("Host key:  {} {}", k.fingerprint, k.kind);
    }
    if let Some(p) = &o.problem {
        println!("Problem:   {p}");
    }
    ExitCode::SUCCESS
}

fn sftp_set(cli: &Cli, passwords: Option<bool>) -> ExitCode {
    let Some(passwords) = passwords else {
        return report_error(cli, "nothing to change: give --passwords or --no-passwords");
    };
    if let Err(e) = share_file(cli).set_sftp(crate::sftp::SftpSettings { passwords }) {
        return report_error(cli, &e);
    }
    let done = if passwords {
        "SFTP accepts passwords and keys"
    } else {
        "SFTP accepts keys only"
    };
    change_shares(cli, done, false, |_| Ok(()))
}

fn sftp_keys(cli: &Cli, name: &str, set: bool) -> ExitCode {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let known = crate::accounts::feroxd_accounts(
        &read(crate::accounts::DEFAULT_PASSWD),
        &read(crate::accounts::DEFAULT_GROUP),
    )
    .is_ok_and(|l| l.iter().any(|(n, _)| n == name));
    if !known {
        return report_error(
            cli,
            &format!("{name} is not a user created by Feroxd: SFTP keys are for those only"),
        );
    }
    if set {
        let mut text = String::new();
        if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut text) {
            return report_error(cli, &format!("cannot read the standard input: {e}"));
        }
        return match crate::sftp::set_keys(name, &text) {
            Ok(n) => {
                if let Some(journal) = journal_of(cli) {
                    journal.info(
                        "sftp",
                        &format!("{n} SSH key(s) of {name} set from the command line"),
                    );
                }
                print_applied(
                    cli,
                    &format!("{n} key(s) of {name} kept"),
                    None,
                    serde_json::json!({ "keys": n }),
                );
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        };
    }
    let keys: Vec<crate::sftp::PublicKey> = crate::sftp::keys_of(name)
        .lines()
        .filter_map(|l| crate::sftp::read_key(l).ok())
        .collect();
    if cli.json {
        print_json(&keys);
    } else if keys.is_empty() {
        println!("{name} has no SSH key");
    } else {
        for k in keys {
            println!("{} {} {}", k.fingerprint, k.kind, k.comment);
        }
    }
    ExitCode::SUCCESS
}

fn share_file(cli: &Cli) -> crate::shares::ShareFile {
    crate::shares::ShareFile::new(crate::shares::ShareFile::beside(&cli.config))
}

/// Parses `WHO=r` or `WHO=rw`.
fn parse_allow(item: &str) -> Result<(String, crate::shares::Right), String> {
    let (who, right) = item
        .rsplit_once('=')
        .ok_or_else(|| format!("{item:?}: write WHO=r or WHO=rw"))?;
    let right = match right {
        "r" => crate::shares::Right::Read,
        "rw" => crate::shares::Right::Write,
        _ => {
            return Err(format!(
                "{item:?}: the right is r (read) or rw (read and write)"
            ));
        }
    };
    Ok((who.trim().to_owned(), right))
}

/// `HOST=r` or `HOST=rw` of `--nfs-client`.
fn parse_nfs_client(item: &str) -> Result<(String, crate::shares::Right), String> {
    let (who, right) =
        parse_allow(item).map_err(|_| format!("{item:?}: write HOST=r or HOST=rw"))?;
    crate::nfs::check_client(&who)?;
    Ok((who, right))
}

/// Runs a change of the shares: the file, then Samba; then the running service is told to read the file again.
fn change_shares(
    cli: &Cli,
    done: &str,
    confirm: bool,
    change: impl FnOnce(&mut Vec<crate::shares::ShareDef>) -> Result<(), crate::samba::SambaError>,
) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let anchors = anchors_for(&config, &cli.config);
    let source = RealFs::new();
    let check = |path: &str| {
        authorize_share_directory(&source, &anchors, path)
            .map(|a| a.path().to_owned())
            .map_err(|e| e.to_string())
    };
    let runner = RealRunner::new();
    let samba = Samba::standard(&runner);
    let file = share_file(cli);
    let journal = serve::open_journal(&config);
    let manager = crate::shares::Manager::new(&file, &samba, &check);
    match manager.change(confirm, change) {
        Ok(mut outcome) => {
            journal.info("shares", done);
            let by_ftp = |list: Vec<crate::shares::ShareDef>| {
                list.iter().any(|s| s.served_by("ftp"))
            };
            if file.all().is_ok_and(by_ftp) {
                let certificate = config
                    .cert_files(&cli.config)
                    .is_some_and(|(c, k)| crate::tls::load_into_slot(&c, &k).is_ok());
                outcome
                    .warnings
                    .extend(crate::ftp::problem(&config, certificate).map(str::to_owned));
            }
            let warning = (!outcome.warnings.is_empty()).then(|| outcome.warnings.join(" "));
            tell_service(cli, &config);
            print_applied(cli, done, warning.as_ref(), serde_json::json!({}));
            ExitCode::SUCCESS
        }
        Err(e) => {
            journal.warn("shares", &format!("{done}: not done: {e}"));
            report_error(cli, &e.message)
        }
    }
}

/// Tells the running service that a file changed, when the configuration can be read.
fn tell_service_of(cli: &Cli) {
    if let Ok(config) = Config::load(&cli.config) {
        tell_service(cli, &config);
    }
}

/// Tells the running service that a file changed, so that it reads it again.
fn tell_service(cli: &Cli, config: &Config) {
    if let Err(e) = crate::daemon::ask_reload(&config.state_dir) {
        if !cli.json {
            eprintln!("feroxd: {e}: run `feroxd reload` or restart the service");
        }
    }
}

/// `feroxd operations`: asks the running service.
fn operations(cli: &Cli, action: &OperationsAction) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let request = match action {
        OperationsAction::List { user } => serde_json::json!({ "op": "list", "user": user }),
        OperationsAction::Cancel { user, id, all } => {
            if user.is_none() && id.is_none() && !*all {
                return report_error(cli, "say what to stop: --user NAME, --id ID or --all");
            }
            serde_json::json!({ "op": "cancel", "user": user, "id": id, "all": all })
        }
    };
    let answer = match crate::control::ask(&config.state_dir, &request) {
        Ok(a) => a,
        Err(e) => return report_error(cli, &e),
    };
    if cli.json {
        print_json(&answer);
        return ExitCode::SUCCESS;
    }
    match action {
        OperationsAction::List { .. } => {
            let list = answer.as_array().cloned().unwrap_or_default();
            if list.is_empty() {
                println!("nothing is under way");
            }
            for op in list {
                let text = |k: &str| op.get(k).and_then(|v| v.as_str()).unwrap_or("").to_owned();
                let progress = op
                    .get("progress")
                    .and_then(serde_json::Value::as_u64)
                    .map_or_else(|| "   ".to_owned(), |p| format!("{p:>2}%"));
                let user = text("user");
                let stoppable =
                    op.get("cancellable").and_then(serde_json::Value::as_bool) == Some(true);
                println!(
                    "{:<14} {:<10} {progress}  {}{}",
                    text("id"),
                    if user.is_empty() { "(system)" } else { &user },
                    text("title"),
                    if stoppable {
                        ""
                    } else {
                        "  [cannot be stopped]"
                    }
                );
            }
        }
        OperationsAction::Cancel { .. } => {
            let names = |k: &str| -> Vec<String> {
                answer
                    .get(k)
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let (stopped, kept) = (names("cancelled"), names("kept"));
            println!("{} stopped", stopped.len());
            for s in &stopped {
                println!("  {s}");
            }
            if !kept.is_empty() {
                println!("{} cannot be stopped without harm and go on:", kept.len());
                for k in &kept {
                    println!("  {k}");
                }
            }
        }
    }
    ExitCode::SUCCESS
}

fn reload(cli: &Cli) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    // the files are checked here first, so that a mistake is said where it was made
    if let Err(e) = share_file(cli).reload() {
        return report_error(cli, &e);
    }
    if let Err(e) = web_of(cli).reload() {
        return report_error(cli, &e);
    }
    match crate::daemon::ask_reload(&config.state_dir) {
        Ok(crate::daemon::Reached::Told(pid)) => {
            print_applied(
                cli,
                &format!(
                    "the service ({pid}) reads its files again (see the journal for what it says)"
                ),
                None,
                serde_json::json!({ "pid": pid }),
            );
            ExitCode::SUCCESS
        }
        Ok(crate::daemon::Reached::NotRunning) => report_error(
            cli,
            "the service is not running: the files will be read when it starts",
        ),
        Err(e) => report_error(cli, &e),
    }
}

fn share_list(cli: &Cli) -> ExitCode {
    let shares = match share_file(cli).all() {
        Ok(s) => s,
        Err(e) => return report_error(cli, &e),
    };
    let runner = RealRunner::new();
    let foreign = Samba::standard(&runner)
        .foreign_shares()
        .unwrap_or_default();
    if cli.json {
        print_json(&serde_json::json!({ "shares": shares, "foreign": foreign }));
    } else {
        print!("{}", format_shares(&shares, &foreign));
    }
    ExitCode::SUCCESS
}

fn format_shares(shares: &[crate::shares::ShareDef], foreign: &[Share]) -> String {
    use std::fmt::Write;
    if shares.is_empty() && foreign.is_empty() {
        return "no share\n".to_owned();
    }
    let mut out = String::new();
    let _ = writeln!(out, "{:<20} {:<32} SERVICES", "NAME", "PATH");
    for s in shares {
        let services = if s.services.is_empty() {
            "none".to_owned()
        } else {
            s.services.join(", ")
        };
        let _ = writeln!(
            out,
            "{:<20} {:<32} {services}{}",
            s.name,
            s.path,
            if s.guest { " (guest)" } else { "" }
        );
        let who: Vec<String> = s
            .access
            .iter()
            .map(|(who, r)| {
                format!(
                    "{}={}",
                    if who == crate::shares::EVERYONE {
                        "everyone"
                    } else {
                        who
                    },
                    if *r == crate::shares::Right::Write {
                        "rw"
                    } else {
                        "r"
                    }
                )
            })
            .collect();
        let _ = writeln!(
            out,
            "    access: {}",
            if who.is_empty() {
                "nobody (not served)".to_owned()
            } else {
                who.join(" ")
            }
        );
        if !s.description.is_empty() {
            let _ = writeln!(out, "    {}", s.description);
        }
    }
    for s in foreign {
        let _ = writeln!(
            out,
            "{:<20} {:<32} smb (written in smb.conf, left alone)",
            s.name, s.path
        );
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn share_add(
    cli: &Cli,
    name: &str,
    path: &str,
    volume: Option<(&str, Option<&str>)>,
    description: Option<&str>,
    allow: &[String],
    services: &[String],
    (guest, smb_encrypt, webdav_port, quota): (bool, bool, Option<u16>, Option<u64>),
    (time_machine, nfs_clients, nfs_squash): (
        bool,
        std::collections::BTreeMap<String, crate::shares::Right>,
        crate::nfs::Squash,
    ),
    confirm: bool,
) -> ExitCode {
    let mut access = std::collections::BTreeMap::new();
    for item in allow {
        match parse_allow(item) {
            Ok((who, right)) => {
                access.insert(who, right);
            }
            Err(e) => return report_error(cli, &e),
        }
    }
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let path = match volume {
        Some((volume, folder)) => {
            match crate::shares::volume_folder(
                std::path::Path::new(crate::storage::VOLUMES_DIR),
                volume,
                folder.unwrap_or(name).trim(),
            ) {
                Ok(folder) => folder,
                Err(e) => return report_error(cli, &e),
            }
        }
        None => path.to_owned(),
    };
    let place = match authorize_share_directory(
        &RealFs::new(),
        &anchors_for(&config, &cli.config),
        &path,
    ) {
        Ok(place) => place,
        Err(e) => return report_error(cli, &e.to_string()),
    };
    let def = crate::shares::ShareDef {
        name: name.trim().to_owned(),
        path: place.path().to_owned(),
        description: description.unwrap_or("").trim().to_owned(),
        services: if services.is_empty() {
            vec!["smb".to_owned()]
        } else {
            services.to_vec()
        },
        guest,
        access,
        recycle: true,
        smb_encrypt,
        time_machine,
        nfs_clients,
        nfs_squash,
        webdav_port,
        enabled: true,
        quota,
    };
    let done = format!("share {} created on {}", def.name, def.path);
    change_shares(cli, &done, confirm, move |list| {
        if list.iter().any(|s| s.name.eq_ignore_ascii_case(&def.name)) {
            return Err(crate::samba::SambaError::new(
                crate::samba::ErrorKind::Conflict,
                format!("a share named {:?} already exists", def.name),
            ));
        }
        list.push(def);
        Ok(())
    })
}

/// What `feroxd share set` changes; what is empty or `None` stays.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShareEdit {
    rename: Option<String>,
    folder: Option<String>,
    path: Option<String>,
    description: Option<String>,
    allow: Vec<String>,
    deny: Vec<String>,
    nobody: bool,
    services: Vec<String>,
    guest: Option<bool>,
    smb_encrypt: Option<bool>,
    time_machine: Option<bool>,
    /// HOST=r|rw given (or changed).
    nfs_clients: Vec<String>,
    /// Hosts taken away.
    no_nfs_clients: Vec<String>,
    nfs_squash: Option<crate::nfs::Squash>,
    /// `Some(None)` takes the port away.
    webdav_port: Option<Option<u16>>,
    enabled: Option<bool>,
    /// `Some(None)` takes the limit away.
    quota: Option<Option<u64>>,
}

fn share_prepare(cli: &Cli, name: &str) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let Some(share) = share_file(cli)
        .all()
        .ok()
        .and_then(|list| list.into_iter().find(|s| s.name.eq_ignore_ascii_case(name)))
    else {
        return report_error(
            cli,
            &format!("there is no share named {name:?} in the shares of Feroxd"),
        );
    };
    let place = match authorize_share_directory(
        &RealFs::new(),
        &anchors_for(&config, &cli.config),
        &share.path,
    ) {
        Ok(p) => p,
        Err(e) => return report_error(cli, &e.to_string()),
    };
    let runner = RealRunner::new();
    let quiet = cli.json;
    let log = |line: &str| {
        if !quiet {
            println!("  {line}");
        }
    };
    if let Err(e) = crate::shares::prepare_folder(&runner, place.path(), &log) {
        return report_error(cli, &e);
    }
    // Samba works as the group from now on: write its file again and tell the service
    change_shares(
        cli,
        &format!("folder of share {} prepared", share.name),
        false,
        |_| Ok(()),
    )
}

fn share_remove(cli: &Cli, name: &str, confirm: bool) -> ExitCode {
    let wanted = name.to_owned();
    change_shares(
        cli,
        &format!("share {name} removed (its files are untouched)"),
        confirm,
        move |list| {
            let before = list.len();
            list.retain(|s| !s.name.eq_ignore_ascii_case(&wanted));
            if list.len() == before {
                return Err(crate::samba::SambaError::new(
                    crate::samba::ErrorKind::NotFound,
                    format!("there is no share named {wanted:?} in the shares of Feroxd"),
                ));
            }
            Ok(())
        },
    )
}

// ---------------------------------------------------------------------------------------------- accounts

/// The file of the users of the interface that goes with the configuration file in use.
/// The rule for the length of passwords in the configuration of this command.
fn policy_of(cli: &Cli) -> auth::PasswordPolicy {
    Config::load(&cli.config)
        .map(|c| c.password_policy())
        .unwrap_or_default()
}

fn web_of(cli: &Cli) -> WebUsers {
    WebUsers::new(WebUsers::beside(&cli.config))
}

fn print_tables<T: Serialize>(cli: &Cli, value: &T, text: &str) {
    if cli.json {
        print_json(value);
    } else {
        print!("{text}");
    }
}

fn format_users(users: &[UserInfo]) -> String {
    use std::fmt::Write;
    if users.is_empty() {
        return "no user\n".to_owned();
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<16} {:>7}  {:<6} {:<6} {:<18} PERMISSIONS",
        "NAME", "NUMBER", "SAMBA", "LOGIN", "GROUPS"
    );
    for u in users {
        let samba = match u.samba {
            Some(true) => "yes",
            Some(false) => "NO",
            None => "?",
        };
        let _ = writeln!(
            out,
            "{:<16} {:>7}  {:<6} {:<6} {:<18} {}",
            u.name,
            u.uid,
            samba,
            if u.web_login { "yes" } else { "no" },
            u.groups.join(", "),
            if u.permissions.is_empty() {
                "-".to_owned()
            } else {
                u.permissions.join(", ")
            }
        );
    }
    out
}

fn format_groups(groups: &[GroupInfo]) -> String {
    use std::fmt::Write;
    if groups.is_empty() {
        return "no group\n".to_owned();
    }
    let mut out = String::new();
    let _ = writeln!(out, "{:<20} {:>7}  MEMBERS", "NAME", "NUMBER");
    for g in groups {
        let _ = writeln!(out, "{:<20} {:>7}  {}", g.name, g.gid, g.members.join(", "));
    }
    out
}

fn format_others(others: &[OtherInfo]) -> String {
    use std::fmt::Write;
    if others.is_empty() {
        return "no other account\n".to_owned();
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<20} {:>7}  {:<8} CAN OPEN SHARES",
        "NAME", "NUMBER", "LOGIN"
    );
    for o in others {
        let samba = match o.samba {
            Some(true) => "yes",
            Some(false) => "no",
            None => "?",
        };
        let _ = writeln!(
            out,
            "{:<20} {:>7}  {:<8} {samba}",
            o.name,
            o.uid,
            if o.login { "yes" } else { "no" }
        );
    }
    out
}

fn user_list(cli: &Cli, all: bool) -> ExitCode {
    let runner = RealRunner::new();
    let samba = Samba::standard(&runner);
    let web = web_of(cli);
    match Accounts::standard(&runner, &samba, &web).overview() {
        Ok(o) if all && cli.json => {
            print_json(&serde_json::json!({ "users": o.users, "others": o.others }));
            ExitCode::SUCCESS
        }
        Ok(o) if all => {
            print!("{}", format_users(&o.users));
            println!("\nOther accounts of this machine:");
            print!("{}", format_others(&o.others));
            ExitCode::SUCCESS
        }
        Ok(o) => {
            print_tables(cli, &o.users, &format_users(&o.users));
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e.message),
    }
}

fn group_list(cli: &Cli) -> ExitCode {
    let runner = RealRunner::new();
    let samba = Samba::standard(&runner);
    let web = web_of(cli);
    match Accounts::standard(&runner, &samba, &web).overview() {
        Ok(o) => {
            print_tables(cli, &o.groups, &format_groups(&o.groups));
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e.message),
    }
}

/// Runs one change of the accounts, records it in the journal and says what was done.
fn account_change(
    cli: &Cli,
    done: &str,
    change: impl FnOnce(&Accounts<'_>) -> Result<(), crate::samba::SambaError>,
) -> ExitCode {
    account_change_with(cli, done, false, change)
}

/// Like [`account_change`], telling whether the one-time code is required of everybody.
fn account_change_with(
    cli: &Cli,
    done: &str,
    require_totp: bool,
    change: impl FnOnce(&Accounts<'_>) -> Result<(), crate::samba::SambaError>,
) -> ExitCode {
    let runner = RealRunner::new();
    let samba = Samba::standard(&runner);
    let web = web_of(cli);
    let accounts = Accounts::standard(&runner, &samba, &web)
        .with_policy(policy_of(cli))
        .with_require_totp(require_totp);
    let journal = journal_of(cli);
    match change(&accounts) {
        Ok(()) => {
            if let Some(j) = &journal {
                j.info("accounts", done);
            }
            tell_service_of(cli);
            print_applied(cli, done, None, serde_json::json!({}));
            ExitCode::SUCCESS
        }
        Err(e) => {
            if let Some(j) = &journal {
                j.warn("accounts", &format!("not done ({done}): {e}"));
            }
            report_error(cli, &e.message)
        }
    }
}

fn user_add(cli: &Cli, name: &str, groups: &[String], confirm: bool) -> ExitCode {
    let password = match crate::prompt::new_password(&format!(
        "Password of {name} (at least {} characters): ",
        policy_of(cli).min
    )) {
        Ok(p) => p,
        Err(e) => return report_error(cli, &e),
    };
    account_change(cli, &format!("user {name} created"), |a| {
        a.add_user(name, &password, groups, confirm)
    })
}

// ------------------------------------------------------------------------------------------------ storage

/// Runs an operation on the disks as a task, prints what it did and says how it ended.
fn run_task(
    cli: &Cli,
    title: &str,
    work: impl FnOnce(
        &crate::storage::Storage<'_>,
        &feroxd_core::tasks::TaskHandle,
    ) -> Result<(), crate::storage::StorageError>,
) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let journal = serve::open_journal(&config);
    let registry = feroxd_core::tasks::TaskRegistry::new(journal);
    let task = registry.start(title);
    let runner = RealRunner::new();
    let storage = crate::storage::Storage::standard(&runner)
        .with_backups(config.state_dir.join("partition-backups"));
    let result = work(&storage, &task);
    let lines = registry
        .list()
        .into_iter()
        .flat_map(|t| t.lines)
        .collect::<Vec<_>>();
    match result {
        Ok(()) => {
            task.succeed();
            if cli.json {
                print_json(&serde_json::json!({ "ok": true, "title": title, "lines": lines }));
            } else {
                for line in &lines {
                    println!("  {line}");
                }
                println!("{title}: done");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            task.fail(&e.message);
            report_error(cli, &e.message)
        }
    }
}

/// A device may be given as `sdc` or `/dev/sdc`.
#[allow(clippy::unnecessary_wraps)] // the shape clap asks for
fn short_device(given: &str) -> Result<String, std::convert::Infallible> {
    Ok(given.strip_prefix("/dev/").unwrap_or(given).to_owned())
}

fn checked_confirmation(given: &str, expected: &str) -> Result<(), String> {
    if given == expected {
        Ok(())
    } else {
        Err(format!(
            "to confirm, give the name {expected:?} with --confirm {expected}"
        ))
    }
}

/// An operation on one free device: the confirmation is the name of the device.
fn storage_command(
    cli: &Cli,
    title: &str,
    device: &str,
    confirm: &str,
    work: impl FnOnce(
        &crate::storage::Storage<'_>,
        &crate::storage::Free,
        &feroxd_core::tasks::TaskHandle,
    ) -> Result<(), crate::storage::StorageError>,
) -> ExitCode {
    if let Err(m) = checked_confirmation(confirm, device) {
        return report_error(cli, &m);
    }
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let free = match crate::storage::free_device(&summary, device) {
        Ok(f) => f,
        Err(e) => return report_error(cli, &e.message),
    };
    run_task(cli, title, |s, t| work(s, &free, t))
}

fn disk_partition(cli: &Cli, disk: &str, parts: &[String], confirm: &str) -> ExitCode {
    let mut specs = Vec::new();
    let default_parts = ["rest".to_owned()];
    for part in if parts.is_empty() {
        &default_parts[..]
    } else {
        parts
    } {
        match part.as_str() {
            "rest" => specs.push(crate::storage::PartitionSpec { size_mib: None }),
            n => match n.parse::<u64>() {
                Ok(mib) if mib > 0 => specs.push(crate::storage::PartitionSpec {
                    size_mib: Some(mib),
                }),
                _ => return report_error(cli, &format!("{n:?} is not a size in MiB (or `rest`)")),
            },
        }
    }
    storage_command(
        cli,
        &format!("Partition {disk}"),
        disk,
        confirm,
        |s, free, t| s.partition(free, &specs, t),
    )
}

fn disk_add_partition(cli: &Cli, disk: &str, size: &str, at: Option<u64>) -> ExitCode {
    let size_mib = match size {
        "rest" => None,
        n => match n.parse::<u64>() {
            Ok(mib) if mib > 0 => Some(mib),
            _ => return report_error(cli, &format!("{n:?} is not a size in MiB (or `rest`)")),
        },
    };
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let start = match at {
        Some(start) => start,
        None => {
            let wanted = size_mib.map_or(0, |m| m.saturating_mul(crate::machine::ALIGN_SECTORS));
            match summary
                .disks
                .iter()
                .find(|d| d.name == disk)
                .and_then(|d| d.free_regions.iter().find(|r| r.size_sectors >= wanted))
            {
                Some(r) => r.start_sector,
                None => {
                    return report_error(
                        cli,
                        &format!(
                            "there is no unallocated space on {disk} that is big enough (see `feroxd disks`)"
                        ),
                    );
                }
            }
        }
    };
    let room = match crate::storage::free_room(&summary, disk, start) {
        Ok(r) => r,
        Err(e) => return report_error(cli, &e.message),
    };
    run_task(cli, &format!("Add a partition to {disk}"), |s, t| {
        s.add_partition(&room, size_mib, t)
    })
}

fn partition_delete(cli: &Cli, name: &str, confirm: &str) -> ExitCode {
    if let Err(m) = checked_confirmation(confirm, name) {
        return report_error(cli, &m);
    }
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let partition = match crate::storage::free_partition(&summary, name) {
        Ok(p) => p,
        Err(e) => return report_error(cli, &e.message),
    };
    run_task(cli, &format!("Delete {name}"), |s, t| {
        s.delete_partition(&partition, t)
    })
}

fn disk_resize(cli: &Cli, device: &str, size_mib: u64) -> ExitCode {
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let plan = match crate::storage::plan_resize(&summary, device, size_mib) {
        Ok(p) => p,
        Err(e) => return report_error(cli, &e.message),
    };
    run_task(
        cli,
        &format!("Resize {device} to {size_mib} MiB"),
        |s, t| s.resize(&plan, t),
    )
}

fn raid_dissolve(cli: &Cli, array: &str, confirm: &str) -> ExitCode {
    if let Err(m) = checked_confirmation(confirm, array) {
        return report_error(cli, &m);
    }
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let Some(found) = summary.raids.iter().find(|r| r.name == array) else {
        return report_error(cli, &format!("there is no array named {array:?}"));
    };
    let members: Vec<String> = found.members.iter().map(|m| m.device.clone()).collect();
    let device = match crate::storage::free_device(&summary, array) {
        Ok(f) => f,
        Err(e) => return report_error(cli, &e.message),
    };
    run_task(cli, &format!("Take {array} apart"), |s, t| {
        s.raid_dissolve(&device, &members, t)
    })
}

fn raid_create(cli: &Cli, name: &str, level: &str, devices: &[String], confirm: &str) -> ExitCode {
    if let Err(m) = checked_confirmation(confirm, name) {
        return report_error(cli, &m);
    }
    if let Err(e) = crate::storage::check_raid_request(name, level, devices.len()) {
        return report_error(cli, &e.message);
    }
    let summary = match summary_of(cli) {
        Ok(s) => s,
        Err(code) => return code,
    };
    if summary.disks.iter().any(|d| d.name == name) {
        return report_error(cli, &format!("{name} already exists"));
    }
    let mut members = Vec::new();
    for d in devices {
        match crate::storage::free_device(&summary, d) {
            Ok(f) => members.push(f),
            Err(e) => return report_error(cli, &e.message),
        }
    }
    run_task(cli, &format!("Create RAID {name}"), |s, t| {
        s.raid_create(name, level, &members, t)
    })
}

fn volume_list(cli: &Cli) -> ExitCode {
    let runner = RealRunner::new();
    let storage = crate::storage::Storage::standard(&runner);
    match storage.volumes() {
        Ok(volumes) => {
            if cli.json {
                let rows: Vec<_> = volumes
                    .iter()
                    .map(
                        |(n, d, m)| serde_json::json!({ "name": n, "device": d, "mount_point": m }),
                    )
                    .collect();
                print_json(&rows);
            } else if volumes.is_empty() {
                println!("no volume");
            } else {
                println!("{:<18} {:<48} MOUNTED AT", "NAME", "DEVICE");
                for (n, d, m) in &volumes {
                    println!("{n:<18} {d:<48} {m}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e.message),
    }
}

fn volume_remove(cli: &Cli, name: &str) -> ExitCode {
    run_task(cli, &format!("Remove volume {name}"), |s, t| {
        s.volume_remove(name, t)
    })
}

/// Unmounts a volume, unless a share that is served lives in it (it has to be disabled first).
fn volume_unmount(cli: &Cli, name: &str) -> ExitCode {
    let mount = std::path::Path::new(crate::storage::VOLUMES_DIR).join(name);
    let busy: Vec<String> = share_file(cli)
        .all()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.enabled && std::path::Path::new(&s.path).starts_with(&mount))
        .map(|s| s.name)
        .collect();
    if !busy.is_empty() {
        return report_error(
            cli,
            &format!(
                "the share {} uses the volume {name}: disable it first (feroxd share set NAME --disable)",
                busy.join(", ")
            ),
        );
    }
    run_task(cli, &format!("Unmount volume {name}"), |s, t| {
        s.volume_unmount(name, t)
    })
}

fn update_status(cli: &Cli) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let runner = RealRunner::new();
    let status = crate::updates::Updater::new(&runner, &config.state_dir).status(&config.updates);
    if cli.json {
        print_json(&status);
        return ExitCode::SUCCESS;
    }
    println!("Updates:  {}", if status.enabled { "on" } else { "off" });
    println!(
        "Method:   {}{}",
        status.method,
        if status.command.is_empty() {
            String::new()
        } else {
            format!(" ({})", status.command.join(" "))
        }
    );
    println!("Capable:  {}", status.problem.as_deref().unwrap_or("yes"));
    println!(
        "Every:    {} days, at {:02}:00 UTC",
        status.interval_days, status.hour
    );
    match &status.last {
        Some(last) => println!(
            "Last:     {} - {}",
            if last.ok { "ok" } else { "FAILED" },
            last.summary
        ),
        None => println!("Last:     never"),
    }
    ExitCode::SUCCESS
}

fn link_command(cli: &Cli, action: &LinkAction) -> ExitCode {
    use crate::sharelinks::{Link, Mode, Store};
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let store = Store::in_dir(&config.state_dir);
    let journal = serve::open_journal(&config);
    match action {
        LinkAction::List => {
            let now = feroxd_core::time::now();
            let rows: Vec<_> = store
                .list()
                .into_iter()
                .map(|l| {
                    let stats = store.stats(&l.token);
                    let state = l.state(&stats, now);
                    (l, stats, state)
                })
                .collect();
            if cli.json {
                let all: Vec<_> = rows.iter().map(|(l, s, st)| serde_json::json!({"link": l, "stats": s, "state": st})).collect();
                print_json(&all);
            } else if rows.is_empty() {
                println!("no link");
            }
            for (l, s, st) in rows.iter().filter(|_| !cli.json) {
                println!(
                    "/s/{} {}/{} by {} ({:?}, {st:?}): {} download(s) from {} address(es), {} file(s) received",
                    l.token, l.share, l.path, l.owner, l.mode, s.downloads, s.addresses, s.uploads
                );
            }
            ExitCode::SUCCESS
        }
        LinkAction::Create { owner, share, path, mode, view, label, days, max_downloads, per_address } => {
            let mode = match mode.as_str() {
                "read" => Mode::Read,
                "upload" => Mode::Upload,
                "both" => Mode::Both,
                _ => return report_error(cli, "the mode is read, upload or both"),
            };
            let now = feroxd_core::time::now();
            let link = Link {
                token: String::new(),
                owner: owner.clone(),
                share: share.clone(),
                path: path.trim_matches('/').to_owned(),
                label: label.clone(),
                mode,
                created: now,
                expires: if *days == 0 { 0 } else { now + i64::from(*days) * 86_400 },
                max_downloads: *max_downloads,
                per_address: *per_address,
                enabled: true,
                view: if view == "explorer" { crate::sharelinks::View::Explorer } else { crate::sharelinks::View::Simple },
            };
            match store.create(&link) {
                Ok(made) => {
                    journal.info("links", &format!("a link to {share}/{path} was made for {owner} (command line)"));
                    print_applied(cli, &format!("/s/{}", made.token), None, serde_json::json!({ "token": made.token }));
                    ExitCode::SUCCESS
                }
                Err(e) => report_error(cli, &e),
            }
        }
        LinkAction::Remove { token } => match store.remove(token) {
            Ok(()) => {
                journal.info("links", "a link was removed (command line)");
                print_applied(cli, "link removed", None, serde_json::json!({}));
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
    }
}

fn backup_command(cli: &Cli, action: &BackupAction) -> ExitCode {
    use crate::backup::{Job, Store};
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let store = Store::in_dir(&config.state_dir);
    let journal = serve::open_journal(&config);
    let known = |name: &str| store.get(name).ok_or_else(|| format!("no backup called {name}"));
    match action {
        BackupAction::List => {
            let runs = store.runs();
            let jobs = store.list();
            if cli.json {
                let all: Vec<_> = jobs
                    .iter()
                    .map(|j| serde_json::json!({"job": j, "last": runs.iter().find(|(n, _)| *n == j.name).map(|(_, r)| r), "snapshots": crate::backup::snapshots(j).len()}))
                    .collect();
                print_json(&all);
            } else if jobs.is_empty() {
                println!("no backup");
            }
            for j in jobs.iter().filter(|_| !cli.json) {
                let last = runs.iter().find(|(n, _)| *n == j.name).map_or_else(
                    || "never run".to_owned(),
                    |(_, r)| format!("{} {}", if r.ok { "ok" } else { "FAILED" }, r.summary),
                );
                println!(
                    "{}: {} -> {} every {} day(s) at {:02}:00 UTC, keep {}{}; {} snapshot(s); {last}",
                    j.name, j.source, j.dest, j.days, j.hour, j.keep,
                    if j.enabled { "" } else { " (off)" },
                    crate::backup::snapshots(j).len()
                );
            }
            ExitCode::SUCCESS
        }
        BackupAction::Add { name, source, dest, days, hour, keep, disabled } => {
            let job = Job { name: name.clone(), source: source.clone(), dest: dest.clone(), days: *days, hour: *hour, keep: *keep, enabled: !*disabled };
            match store.save(&job) {
                Ok(()) => {
                    journal.info("backups", &format!("the backup {name} was saved (command line)"));
                    print_applied(cli, &format!("backup {name} saved"), None, serde_json::json!({}));
                    ExitCode::SUCCESS
                }
                Err(e) => report_error(cli, &e),
            }
        }
        BackupAction::Remove { name } => match store.remove(name) {
            Ok(()) => {
                journal.info("backups", &format!("the backup {name} was removed (command line)"));
                print_applied(cli, &format!("backup {name} removed"), None, serde_json::json!({}));
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
        BackupAction::Run { name } => {
            let job = match known(name) {
                Ok(j) => j,
                Err(e) => return report_error(cli, &e),
            };
            let registry = feroxd_core::tasks::TaskRegistry::new(journal);
            let run = crate::backup::run_recorded(&store, &job, registry.start(&format!("Backup {name}")), feroxd_core::time::now());
            let (event, title, text) = crate::backup::news(&job, &run);
            for problem in crate::notify::tell(&RealRunner::new(), &config.notify(), event, &title, text) {
                eprintln!("feroxd: warning: {problem}");
            }
            if cli.json {
                print_json(&run);
            } else {
                println!("{}: {}", if run.ok { "backup done" } else { "backup FAILED" }, run.summary);
            }
            if run.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        BackupAction::Snapshots { name } => match known(name) {
            Ok(job) => {
                let list = crate::backup::snapshots(&job);
                if cli.json {
                    print_json(&list);
                } else {
                    for s in &list {
                        println!("{}/{s}", job.dest);
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
    }
}

fn schedule_command(cli: &Cli, action: &ScheduleAction) -> ExitCode {
    use crate::schedule::{Action, Entry, Every, Store, at_text, parse_at};
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let store = Store::in_dir(&config.state_dir);
    let journal = serve::open_journal(&config);
    let now = feroxd_core::time::now();
    let known = |name: &str| store.get(name).ok_or_else(|| format!("no scheduled task called {name}"));
    let applied = |result: Result<(), String>, name: &str, done: &str| match result {
        Ok(()) => {
            journal.info("schedule", &format!("the task {name} was {done} (command line)"));
            print_applied(cli, &format!("task {name} {done}"), None, serde_json::json!({}));
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    };
    let date = |t: i64| feroxd_core::time::UtcTime::from_unix(u64::try_from(t).unwrap_or(0)).to_rfc3339();
    match action {
        ScheduleAction::List => {
            let entries = store.list();
            if cli.json {
                let all: Vec<_> = entries
                    .iter()
                    .map(|e| {
                        let last = store.last(&e.name);
                        serde_json::json!({ "task": e, "next": e.next(last.fired, now), "last": (last.time != 0).then_some(last) })
                    })
                    .collect();
                print_json(&all);
                return ExitCode::SUCCESS;
            }
            if entries.is_empty() {
                println!("no scheduled task");
            }
            for e in &entries {
                let last = store.last(&e.name);
                let what: Vec<String> = [e.target.clone(), e.test.clone()]
                    .into_iter()
                    .filter(|t| !t.is_empty())
                    .chain((e.older_than > 0).then(|| format!("older than {} days", e.older_than)))
                    .collect();
                println!(
                    "{}: {}{}{}, every {}{}; {}; {}",
                    e.name,
                    e.action.word(),
                    if what.is_empty() { "" } else { " " },
                    what.join(" "),
                    e.every.text(),
                    if e.every.has_time() { format!(" at {} UTC", at_text(e.at)) } else { String::new() },
                    e.next(last.fired, now).map_or_else(|| "off".to_owned(), |t| format!("next {}", date(t))),
                    if last.time == 0 {
                        "never run".to_owned()
                    } else {
                        format!("last {} {}: {}", date(last.time), if last.ok { "ok" } else { "FAILED" }, last.summary)
                    },
                );
            }
            ExitCode::SUCCESS
        }
        ScheduleAction::Add { name, action, target, test, older_than, every, at, disabled } => {
            let made = Action::from_word(action)
                .ok_or_else(|| format!("{action} is not an action"))
                .and_then(|action| {
                    let entry = Entry {
                        name: name.clone(),
                        action,
                        target: target.clone(),
                        test: test.clone(),
                        older_than: *older_than,
                        every: Every::parse(every)?,
                        at: parse_at(at)?,
                        enabled: !*disabled,
                        since: now,
                    };
                    store.save(entry, now)
                });
            applied(made, name, "saved")
        }
        ScheduleAction::Enable { name } | ScheduleAction::Disable { name } => {
            let enabled = matches!(action, ScheduleAction::Enable { .. });
            let result = known(name).and_then(|e| store.save(Entry { enabled, ..e }, now));
            applied(result, name, if enabled { "turned on" } else { "turned off" })
        }
        ScheduleAction::Remove { name } => applied(store.remove(name), name, "removed"),
        ScheduleAction::Run { name } => {
            let entry = match known(name) {
                Ok(e) => e,
                Err(e) => return report_error(cli, &e),
            };
            let (runner, source, shares) = (RealRunner::new(), RealFs::new(), share_file(cli));
            let registry = feroxd_core::tasks::TaskRegistry::new(journal.clone());
            let machine = crate::schedule::Machine {
                runner: &runner,
                source: &source,
                journal: &journal,
                shares: &shares,
                updates: &config.updates,
                notify: config.notify(),
                state_dir: &config.state_dir,
                poll: Duration::from_secs(10),
            };
            let run = machine.run(&entry, registry.start(&crate::schedule::title(&entry)), now);
            if cli.json {
                print_json(&run);
            } else {
                for line in registry.list().iter().flat_map(|t| &t.lines) {
                    println!("  {line}");
                }
                println!("{}: {}", if run.ok { "task done" } else { "task FAILED" }, run.summary);
            }
            if run.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
    }
}

fn notify_test(cli: &Cli) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    match crate::notify::test(&RealRunner::new(), &config.notify()) {
        Ok(()) => {
            print_applied(cli, "test message sent", None, serde_json::json!({}));
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    }
}

/// A share, its folder opened, and the backups that may hold versions of it.
fn versions_place(
    cli: &Cli,
    config: &Config,
    name: &str,
) -> Result<(crate::shares::ShareDef, crate::files::Share, Vec<crate::backup::Job>), String> {
    let def = share_file(cli)
        .all()?
        .into_iter()
        .find(|s| s.name.eq_ignore_ascii_case(name))
        .ok_or_else(|| format!("no share called {name}"))?;
    let live = crate::files::Share::open(&def.path).map_err(|e| e.to_string())?;
    Ok((def, live, crate::backup::Store::in_dir(&config.state_dir).list()))
}

fn versions_list(cli: &Cli, share: &str, path: &str) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let found = versions_place(cli, &config, share).and_then(|(def, live, jobs)| {
        crate::versions::Versions {
            volumes: Path::new(crate::storage::VOLUMES_DIR),
            jobs: &jobs,
            folder: &def.path,
        }
        .list(&live, path)
        .map_err(|e| e.to_string())
    });
    let list = match found {
        Ok(l) => l,
        Err(e) => return report_error(cli, &e),
    };
    if cli.json {
        print_json(&list);
    } else if list.is_empty() {
        println!("no previous version");
    }
    for v in list.iter().filter(|_| !cli.json) {
        let what = match v.kind {
            None => "not present".to_owned(),
            Some("file") => format!("{} bytes{}", v.size, if v.same { ", same as now" } else { "" }),
            Some("dir") => "folder".to_owned(),
            Some(other) => other.to_owned(),
        };
        println!("{}  {what}", v.id);
    }
    ExitCode::SUCCESS
}

fn version_restore(cli: &Cli, share: &str, path: &str, snapshot: &str, beside: bool) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let result = versions_place(cli, &config, share).and_then(|(def, live, jobs)| {
        let version = crate::versions::Versions {
            volumes: Path::new(crate::storage::VOLUMES_DIR),
            jobs: &jobs,
            folder: &def.path,
        }
        .open(&live, path, snapshot)
        .map_err(|e| e.to_string())?;
        let to = crate::versions::target(&live, path, &version, beside).map_err(|e| e.to_string())?;
        let done = crate::versions::Restore {
            live: &live,
            owner: crate::files::Owner { uid: None },
            bin: def.recycle.then_some(crate::webusers::ADMIN),
            watch: &mut |_| true,
        }
        .run(&version, &to)
        .map_err(|e| e.to_string())?;
        Ok((format!("{}/{to}", def.name), done))
    });
    match result {
        Ok((place, done)) => {
            serve::open_journal(&config).info(
                "files",
                &format!("{place} was restored from {snapshot}: {} file(s) (command line)", done.restored),
            );
            if let Some(problem) = done.problem() {
                return report_error(cli, &problem);
            }
            print_applied(
                cli,
                &format!("{place}: {} file(s) restored, {} already the same", done.restored, done.same),
                None,
                serde_json::json!({ "path": place, "restored": done.restored, "same": done.same }),
            );
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    }
}

fn devices_command(cli: &Cli, action: &DevicesAction) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    match devices_do(cli, &config, action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => report_error(cli, &e),
    }
}

/// One line per device: there or not, address, hardware address, name, and what it is.
fn device_line(d: &serde_json::Value) -> String {
    let text = |k: &str| d.get(k).and_then(|v| v.as_str()).unwrap_or_default();
    let is = |k: &str| d.get(k).and_then(serde_json::Value::as_bool) == Some(true);
    let ip = d.pointer("/ips/0").and_then(|v| v.as_str()).unwrap_or("-");
    let latency = d
        .get("latency_ms")
        .and_then(serde_json::Value::as_f64)
        .map(|l| format!("{l:.1} ms"))
        .unwrap_or_default();
    let mac = if text("mac").is_empty() { "-" } else { text("mac") };
    format!(
        "{:<8} {ip:<16} {mac:<18} {:<28} {latency:>9}  {}{}",
        if is("online") { "online" } else { "offline" },
        text("title"),
        text("vendor"),
        if is("known") { "" } else { "  [unknown]" }
    )
}

fn devices_do(cli: &Cli, config: &Config, action: &DevicesAction) -> Result<(), String> {
    use crate::devices::{Action, Change, New, Registry, tools};
    let state_dir = &config.state_dir;
    // the service holds the list while it runs: it is asked; else the file is read and written here
    let registry = (!crate::control::is_running(state_dir)).then(Registry::default);
    let act = |action: &Action| match &registry {
        Some(r) => r.act(state_dir, action),
        None => crate::control::ask(state_dir, &serde_json::json!({ "op": "devices", "action": action })),
    };
    let runner = RealRunner::new();
    let wait = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(4)
            .build()
            .map_err(|e| e.to_string())
    };
    let show = |device: &str| act(&Action::Show { device: device.to_owned() });
    let address = |device: &str| -> Result<(String, std::net::IpAddr), String> {
        let shown = show(device)?;
        let id = shown.pointer("/device/id").and_then(|v| v.as_str()).unwrap_or(device);
        let ip = shown
            .pointer("/device/ips/0")
            .and_then(|v| v.as_str())
            .and_then(|t| t.parse().ok())
            .ok_or("no address is known for this device")?;
        Ok((id.to_owned(), ip))
    };
    let journal = |text: &str| serve::open_journal(config).info("devices", &format!("{text} (command line)"));
    let say = |text: &str, value: serde_json::Value| {
        print_applied(cli, text, None, value);
        Ok(())
    };
    match action {
        DevicesAction::List { unknown, online, csv } => {
            let mut all = act(&Action::List)?;
            let is = |d: &serde_json::Value, k: &str| d.get(k).and_then(serde_json::Value::as_bool) == Some(true);
            if let Some(list) = all.get_mut("devices").and_then(|d| d.as_array_mut()) {
                list.retain(|d| (!*unknown || !is(d, "known")) && (!*online || is(d, "online")));
                list.sort_by_key(|d| (!is(d, "online"), d.pointer("/ips/0").and_then(|v| v.as_str()).and_then(|t| t.parse::<std::net::IpAddr>().ok())));
            }
            let list = all.get("devices").and_then(|d| d.as_array()).cloned().unwrap_or_default();
            if *csv {
                print!("{}", crate::devices::csv_of(&list));
            } else if cli.json {
                print_json(&all);
            } else if list.is_empty() {
                println!("no device (feroxd devices scan looks at the network)");
            } else {
                list.iter().for_each(|d| println!("{}", device_line(d)));
            }
            Ok(())
        }
        DevicesAction::Show { device } => {
            let shown = show(device)?;
            if cli.json {
                print_json(&shown);
                return Ok(());
            }
            let d = shown.get("device").cloned().unwrap_or_default();
            println!("{}", device_line(&d));
            for key in ["hostname", "label", "model", "kind", "ips", "ports", "services", "tags", "day", "week", "notes"] {
                let value = match d.get(key) {
                    Some(serde_json::Value::String(s)) => s.clone(),
                    Some(serde_json::Value::Array(l)) => l.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect::<Vec<_>>().join(", "),
                    Some(serde_json::Value::Number(n)) => format!("{:.1} %", n.as_f64().unwrap_or(0.0) * 100.0),
                    _ => String::new(),
                };
                if !value.is_empty() {
                    println!("  {key:<10} {value}");
                }
            }
            Ok(())
        }
        DevicesAction::Add { name, ip, mac } => {
            let new = New { name: name.clone(), ip: ip.clone(), mac: mac.clone(), ..New::default() };
            let view = act(&Action::Add { new })?;
            journal(&format!("{name} was added"));
            say(&format!("{name} added"), serde_json::json!({ "device": view }))
        }
        DevicesAction::Set { device, name, notes, tags, known, ignored } => {
            let change = Change { name: name.clone(), notes: notes.clone(), tags: tags.clone(), known: *known, ignored: *ignored };
            if change == Change::default() {
                return Err("say what to change: --name, --notes, --tags, --known or --ignored".to_owned());
            }
            let view = act(&Action::Set { device: device.clone(), change })?;
            say(&device_line(&view), serde_json::json!({ "device": view }))
        }
        DevicesAction::Forget { device } => {
            act(&Action::Forget { device: device.clone() })?;
            journal(&format!("{device} was removed from the list"));
            say(&format!("{device} removed from the list"), serde_json::json!({}))
        }
        DevicesAction::Accept => {
            let done = act(&Action::Accept)?;
            journal("every device was accepted");
            say("every device of the list is accepted", done)
        }
        DevicesAction::Scan => {
            match &registry {
                Some(r) => {
                    let new = wait()?.block_on(r.scan_here(state_dir, std::sync::Arc::new(runner), config.device_ports()))?;
                    if !cli.json {
                        new.iter().for_each(|n| println!("new: {n}"));
                    }
                }
                None => {
                    act(&Action::Scan)?;
                    let end = std::time::Instant::now() + Duration::from_secs(180);
                    loop {
                        std::thread::sleep(Duration::from_secs(1));
                        let busy = act(&Action::List)?.get("scanning").and_then(serde_json::Value::as_bool) == Some(true);
                        if !busy {
                            break;
                        }
                        if std::time::Instant::now() > end {
                            return Err("the scan is still under way".to_owned());
                        }
                    }
                }
            }
            devices_do(cli, config, &DevicesAction::List { unknown: false, online: true, csv: false })
        }
        DevicesAction::Wake { device } => {
            let shown = show(device)?;
            let mac = shown
                .pointer("/device/mac")
                .and_then(|v| v.as_str())
                .and_then(|t| t.parse().ok())
                .ok_or("the hardware address of this device is not known")?;
            let ips: Vec<std::net::IpAddr> = shown
                .pointer("/device/ips")
                .and_then(|v| v.as_array())
                .map(|l| l.iter().filter_map(|v| v.as_str()?.parse().ok()).collect())
                .unwrap_or_default();
            let networks = tools::wake(&runner, mac, &ips)?;
            journal(&format!("{device} was woken"));
            say(&format!("the packet that wakes {device} was sent"), serde_json::json!({ "networks": networks }))
        }
        DevicesAction::Ping { device, count } => {
            let (_, ip) = address(device)?;
            let p = match tools::ping(&runner, ip, *count) {
                Ok(p) => p,
                Err(_) => wait()?.block_on(tools::ping_tcp(ip, *count, &[])),
            };
            if cli.json {
                print_json(&p);
            } else {
                p.times.iter().for_each(|t| println!("{ip}: {t} ms"));
                println!("{} sent, {} received", p.sent, p.received);
            }
            if p.received == 0 { Err(format!("{device} does not answer")) } else { Ok(()) }
        }
        DevicesAction::Ports { device, ports, confirm } => {
            let list = tools::parse_ports(ports, tools::MAX_PORTS)?;
            if list.len() > tools::WIDE && !*confirm {
                return Err(format!("{} ports: add --confirm to look at them all", list.len()));
            }
            let (id, ip) = address(device)?;
            let open = wait()?.block_on(tools::open_ports(ip, &list))?;
            journal(&format!("{} ports of {device} were looked at", list.len()));
            act(&Action::Ports { device: id, looked: ports.clone(), open: open.iter().copied().take(256).collect() })?;
            let text = open.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ");
            say(
                &if open.is_empty() { "no port is open".to_owned() } else { format!("open: {text}") },
                serde_json::json!({ "looked": list.len(), "open": open }),
            )
        }
        DevicesAction::Trace { device } => {
            let (_, ip) = address(device)?;
            let hops = tools::trace(&runner, ip)?;
            if cli.json {
                print_json(&hops);
            } else {
                for h in &hops {
                    println!("{:>2}  {:<40} {}", h.step, h.address.as_deref().unwrap_or("*"), h.time);
                }
            }
            Ok(())
        }
    }
}

fn firewall_command(cli: &Cli, action: &FirewallAction) -> ExitCode {
    use crate::firewall::{Action, Firewall, Rule, SERVICES, net, now_ms};
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let runner = RealRunner::new();
    let firewall = Firewall::new(&runner, &config.state_dir, &cli.config);
    // what was done, for the journal and the person
    let result: Result<String, String> = match action {
        FirewallAction::Status => return shown(cli, firewall_status(cli, &firewall)),
        FirewallAction::Services => {
            let env = firewall.env();
            if cli.json {
                print_json(&SERVICES.iter().map(|s| serde_json::json!({"id": s.id, "label": s.label, "ports": net::list(&env.ports(s.id))})).collect::<Vec<_>>());
            } else {
                for s in SERVICES {
                    println!("{:<10} {:<34} {}", s.id, s.label, net::list(&env.ports(s.id)));
                }
            }
            return ExitCode::SUCCESS;
        }
        FirewallAction::Show => {
            return shown(
                cli,
                firewall.preview().map(|text| {
                    if cli.json { print_json(&serde_json::json!({ "text": text })) } else { print!("{text}") }
                }),
            );
        }
        FirewallAction::RuleAdd { service, ports, from, deny, note } => {
            let rule = Rule {
                id: 0,
                service: service.clone().unwrap_or_default(),
                ports: ports.clone().unwrap_or_default(),
                source: from.clone(),
                action: if *deny { Action::Deny } else { Action::Allow },
                label: note.clone(),
                enabled: true,
            };
            firewall.edit(|c| c.put(&rule)).map(|id| format!("rule {id} added"))
        }
        FirewallAction::RuleRemove { id } => firewall.edit(|c| c.remove(*id)).map(|()| format!("rule {id} removed")),
        FirewallAction::RuleEnable { id } | FirewallAction::RuleDisable { id } => {
            let on = matches!(action, FirewallAction::RuleEnable { .. });
            firewall
                .edit(|c| c.enable(*id, on))
                .map(|()| format!("rule {id} turned {}", if on { "on" } else { "off" }))
        }
        FirewallAction::RuleMove { id, to } => firewall.edit(|c| c.shift(*id, to == "up")).map(|()| format!("rule {id} moved {to}")),
        FirewallAction::Set { refuse, ban_minutes } => firewall
            .edit(|c| c.set(refuse.unwrap_or(c.refuse), ban_minutes.unwrap_or(c.ban_minutes)))
            .map(|()| "settings saved".to_owned()),
        FirewallAction::Apply { now: true, .. } => firewall.apply_now().map(|()| "the rules are in force".to_owned()),
        FirewallAction::Apply { confirm_within, .. } => {
            // the service takes the rules back: a command would die with the connection it cut
            if crate::daemon::running(&config.state_dir).is_none() {
                Err("the service is not running: nothing would bring the old rules back. Start it, or use --now".to_owned())
            } else {
                firewall.apply(*confirm_within).map(|p| {
                    format!(
                        "the rules are loaded for {} s: open a NEW connection to this machine and run `feroxd firewall confirm` there",
                        p.seconds_left(now_ms())
                    )
                })
            }
        }
        FirewallAction::Confirm => match firewall.pending() {
            Some(p) => firewall.confirm(&p.id).map(|()| "the rules are in force".to_owned()),
            None => Err("nothing waits to be confirmed".to_owned()),
        },
        FirewallAction::Revert => firewall.revert().map(|()| "the rules in force before are back".to_owned()),
        FirewallAction::Off => firewall.off().map(|()| "the firewall is off".to_owned()),
        FirewallAction::Unban { address } => firewall.unban(*address).map(|()| format!("{address} may come back")),
    };
    match result {
        Ok(text) => {
            serve::open_journal(&config).info("firewall", &format!("{text} (command line)"));
            let edited = matches!(
                action,
                FirewallAction::RuleAdd { .. }
                    | FirewallAction::RuleRemove { .. }
                    | FirewallAction::RuleEnable { .. }
                    | FirewallAction::RuleDisable { .. }
                    | FirewallAction::RuleMove { .. }
                    | FirewallAction::Set { .. }
            );
            let hint = edited.then(|| "nothing changes before `feroxd firewall apply`".to_owned());
            print_applied(cli, &text, hint.as_ref(), serde_json::json!({}));
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    }
}

fn shown(cli: &Cli, result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => report_error(cli, &e),
    }
}

fn firewall_status(cli: &Cli, firewall: &crate::firewall::Firewall) -> Result<(), String> {
    use crate::firewall::{Action, Refuse, net, now_ms};
    let (config, active, env) = (firewall.config()?, firewall.active()?, firewall.env());
    let changed = active.as_ref().is_some_and(|a| *a != config);
    let pending = firewall.pending().map(|p| p.seconds_left(now_ms()));
    let banned = firewall.banned();
    if cli.json {
        print_json(&serde_json::json!({
            "installed": firewall.available(), "on": active.is_some(), "changed": changed, "seconds_to_confirm": pending,
            "refuse": config.refuse, "ban_minutes": config.ban_minutes, "rules": config.rules,
            "lan": env.lan.iter().map(ToString::to_string).collect::<Vec<_>>(), "always": net::list(&env.guard().ports), "banned": banned,
        }));
        return Ok(());
    }
    println!("firewall: {}{}", if active.is_some() { "on" } else { "off" }, if firewall.available() { "" } else { " (its program is not installed)" });
    if let Some(seconds) = pending {
        println!("new rules wait to be confirmed: {seconds} s left");
    }
    if changed {
        println!("the rules below are not all in force: run `feroxd firewall apply`");
    }
    println!("always open to the private networks: {}", net::list(&env.guard().ports));
    println!("local networks (lan): {}", net::list(&env.lan));
    println!("what is refused: {}", if config.refuse == Refuse::Drop { "drop" } else { "reject" });
    if config.ban_minutes > 0 {
        println!("too many wrong passwords: refused for {} min ({} now)", config.ban_minutes, banned.len());
        banned.iter().for_each(|ip| println!("  {ip}"));
    }
    for r in &config.rules {
        println!(
            "{:>3} {} {} from {}{}{}",
            r.id,
            if r.action == Action::Allow { "allow" } else { "deny " },
            if r.service.is_empty() { &r.ports } else { &r.service },
            r.source,
            if r.enabled { "" } else { " (off)" },
            if r.label.is_empty() { String::new() } else { format!("  # {}", r.label) }
        );
    }
    Ok(())
}

fn vpn_command(cli: &Cli, action: &VpnAction) -> ExitCode {
    use crate::wireguard::{Change, Made, Vpn};
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let runner = RealRunner::new();
    let vpn = Vpn::new(&runner, &config.state_dir, &cli.config);
    let change = |edit: &dyn Fn(&mut Change)| -> Result<(String, Option<String>), String> {
        let mut c = Change::from(&vpn.state()?.server);
        edit(&mut c);
        let warning = vpn.set(&c)?;
        Ok((format!("the VPN is {}", if c.enabled { "on" } else { "off" }), warning))
    };
    // its file goes to the standard output alone, so that it can be sent to a file
    let made = |name: &str, what: &str, qr: bool, made: Made| -> Result<(String, Option<String>), String> {
        if cli.json {
            print_json(&serde_json::json!({ "ok": true, "name": name, "address": made.address, "config": made.config }));
        } else {
            print!("{}", made.config);
            if qr {
                eprint!("{}", crate::qr::qr_text(&made.config)?);
            }
        }
        Ok((format!("client {name} {what}"), None))
    };
    let result = match action {
        VpnAction::Status => return shown(cli, vpn_status(cli, &vpn)),
        VpnAction::PeerConfig { name } => {
            return shown(
                cli,
                vpn.config_of(name).map(|text| {
                    if cli.json { print_json(&serde_json::json!({ "config": text })) } else { print!("{text}") }
                }),
            );
        }
        VpnAction::On => change(&|c| c.enabled = true),
        VpnAction::Off => change(&|c| c.enabled = false),
        VpnAction::Set { port, subnet, endpoint, dns, route, no_route } => change(&|c| {
            c.port = port.unwrap_or(c.port);
            c.route = if *route || *no_route { *route } else { c.route };
            for (new, old) in [(subnet, &mut c.subnet), (endpoint, &mut c.endpoint), (dns, &mut c.dns)] {
                if let Some(new) = new {
                    old.clone_from(new);
                }
            }
        }),
        VpnAction::PeerAdd { name, account, scope, qr } => vpn.add(name, account, *scope).and_then(|m| made(name, "added", *qr, m)),
        VpnAction::PeerRenew { name, qr } => vpn.renew(name).and_then(|m| made(name, "renewed", *qr, m)),
        VpnAction::PeerEnable { name } => vpn.enable(name, true).map(|()| (format!("client {name} let in"), None)),
        VpnAction::PeerDisable { name } => vpn.enable(name, false).map(|()| (format!("client {name} shut out"), None)),
        VpnAction::PeerRemove { name } => vpn.remove(name).map(|()| (format!("client {name} removed"), None)),
    };
    match result {
        Ok((text, warning)) => {
            serve::open_journal(&config).info("vpn", &format!("{text} (command line)"));
            if matches!(action, VpnAction::PeerAdd { .. } | VpnAction::PeerRenew { .. }) {
                eprintln!("{text}: this file is not shown again");
            } else {
                print_applied(cli, &text, warning.as_ref(), serde_json::json!({}));
            }
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    }
}

fn vpn_status(cli: &Cli, vpn: &crate::wireguard::Vpn) -> Result<(), String> {
    let state = vpn.state()?;
    let live = vpn.live();
    let s = &state.server;
    let of = |public: &str| live.iter().flatten().find(|l| l.public == public);
    if cli.json {
        let peers: Vec<_> = state
            .peers
            .iter()
            .map(|p| {
                let l = of(&p.public);
                serde_json::json!({
                    "name": p.name, "account": p.account, "scope": p.scope, "address": p.address, "enabled": p.enabled,
                    "endpoint": l.and_then(|l| l.endpoint.clone()), "handshake": l.and_then(|l| l.handshake),
                    "received": l.map_or(0, |l| l.received), "sent": l.map_or(0, |l| l.sent),
                })
            })
            .collect();
        print_json(&serde_json::json!({
            "installed": vpn.available(), "enabled": s.enabled, "running": live.is_some(), "port": s.port,
            "subnet": s.subnet.to_string(), "endpoint": s.endpoint, "dns": s.dns, "route": s.route, "public": s.public, "peers": peers,
        }));
        return Ok(());
    }
    let how = match (s.enabled, live.is_some()) {
        (false, _) => "off",
        (true, true) => "on",
        (true, false) => "on, but its interface is down",
    };
    println!("VPN: {how}{}", if vpn.available() { "" } else { " (wg is not installed)" });
    println!("port {}/udp, network {}, clients connect to {}", s.port, s.subnet, if s.endpoint.is_empty() { vpn.hostname() } else { s.endpoint.clone() });
    println!("clients reach: {}", if s.route { "what each is let to" } else { "this machine only" });
    for p in &state.peers {
        let l = of(&p.public);
        let seen = l.and_then(|l| l.handshake).map_or_else(
            || "never seen".to_owned(),
            |t| format!("seen {} ago", human_duration(u64::try_from(feroxd_core::time::now() - t).unwrap_or(0))),
        );
        println!(
            "{:<20} {:<15} {:?}{}  {seen}  received {}, sent {}",
            p.name,
            p.address,
            p.scope,
            if p.enabled { "" } else { " (off)" },
            human_size(l.map_or(0, |l| l.received)),
            human_size(l.map_or(0, |l| l.sent))
        );
    }
    Ok(())
}

fn iscsi_command(cli: &Cli, action: &IscsiAction) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let runner = RealRunner::new();
    let volumes = Path::new(crate::storage::VOLUMES_DIR);
    let iscsi = crate::iscsi::Iscsi::new(&runner, &config.state_dir, volumes, config.iscsi_bind);
    let journal = serve::open_journal(&config);
    let done = |text: &str, warning: Option<String>| {
        journal.info("iscsi", &format!("{text} (command line)"));
        print_applied(cli, text, warning.as_ref(), serde_json::json!({}));
        ExitCode::SUCCESS
    };
    let password = |text: &str, made: &crate::iscsi::Made| {
        journal.info("iscsi", &format!("{text} (command line)"));
        let shown = format!("{text}\naddress:  {}\nuser:     {}\npassword: {}", made.iqn, made.user, made.secret);
        let extra = serde_json::json!({ "iqn": made.iqn, "user": made.user, "secret": made.secret });
        print_applied(cli, &shown, made.warning.as_ref(), extra);
        ExitCode::SUCCESS
    };
    let result = match action {
        IscsiAction::List => {
            let all = iscsi.views();
            if cli.json {
                print_json(&all);
                return ExitCode::SUCCESS;
            }
            if all.is_empty() {
                println!("no iSCSI target");
            }
            for t in &all {
                println!(
                    "{}: {} {} ({} used), {}; {}{}",
                    t.name,
                    t.iqn,
                    human_size(t.size),
                    t.used.map_or_else(|| "NO IMAGE".to_owned(), human_size),
                    if !t.enabled { "off" } else if t.served { "served" } else { "NOT SERVED" },
                    if t.initiators.is_empty() { "any initiator".to_owned() } else { t.initiators.join(", ") },
                    if t.connected.is_empty() { String::new() } else { format!("; connected: {}", t.connected.join(", ")) },
                );
            }
            return ExitCode::SUCCESS;
        }
        IscsiAction::Create { name, volume, size, existing, initiators, allow_any, user } => {
            let size = match size.as_deref().map(crate::quota::parse_size).transpose() {
                Ok(s) => s.unwrap_or(0),
                Err(e) => return report_error(cli, &e),
            };
            let request = crate::iscsi::Request {
                name: name.clone(),
                volume: volume.clone(),
                size,
                initiators: initiators.clone(),
                allow_any: *allow_any,
                user: user.clone(),
                existing: *existing,
            };
            let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
            iscsi.create(&request, &host).map(|m| password(&format!("iSCSI target {name} created"), &m))
        }
        IscsiAction::Enable { name } => {
            iscsi.enable(name, true).map(|w| done(&format!("iSCSI target {name} turned on"), w))
        }
        IscsiAction::Disable { name } => {
            iscsi.enable(name, false).map(|w| done(&format!("iSCSI target {name} turned off"), w))
        }
        IscsiAction::Allow { name, initiators, allow_any } => iscsi
            .allow(name, initiators, *allow_any)
            .map(|w| done(&format!("initiators of the iSCSI target {name} changed"), w)),
        IscsiAction::NewSecret { name } => {
            iscsi.renew_secret(name).map(|m| password(&format!("new password for the iSCSI target {name}"), &m))
        }
        IscsiAction::Remove { name, delete_image } => iscsi.remove(name, *delete_image).map(|()| {
            let image = if *delete_image { "with its image" } else { "its image stays" };
            done(&format!("iSCSI target {name} removed, {image}"), None)
        }),
    };
    result.unwrap_or_else(|e| report_error(cli, &e))
}

fn update_run(cli: &Cli) -> ExitCode {
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let runner = RealRunner::new();
    let updater = crate::updates::Updater::new(&runner, &config.state_dir);
    let status = updater.status(&config.updates);
    if !status.capable {
        return report_error(
            cli,
            status
                .problem
                .as_deref()
                .unwrap_or("this machine cannot update"),
        );
    }
    let journal = serve::open_journal(&config);
    let registry = feroxd_core::tasks::TaskRegistry::new(journal);
    let task = registry.start("Package update");
    let run = match updater.run(&config.updates, task, crate::updates::now()) {
        Ok(run) => run,
        Err(message) => return report_error(cli, &message),
    };
    if !run.ok {
        for problem in crate::notify::tell(&runner, &config.notify(), crate::notify::Event::UpdateFailed, "Package update failed", &run.summary) {
            eprintln!("feroxd: warning: {problem}");
        }
    }
    if cli.json {
        print_json(&run);
    } else {
        for task in registry.list() {
            for line in &task.lines {
                println!("  {line}");
            }
        }
        println!(
            "{}: {}",
            if run.ok {
                "update done"
            } else {
                "update FAILED"
            },
            run.summary
        );
    }
    if run.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn permissions_list(cli: &Cli) -> ExitCode {
    if cli.json {
        print_json(&permissions::CATALOG);
    } else {
        println!("{:<16} INCLUDES", "PERMISSION");
        println!("{:<16} everything", permissions::ALL);
        for p in permissions::CATALOG {
            println!("{:<16} {}", p.id, p.includes.join(", "));
        }
        println!("\n`group.*` stands for every permission of a group, for example `shares.*`.");
    }
    ExitCode::SUCCESS
}

fn user_require(
    cli: &Cli,
    name: &str,
    password_level: Option<&str>,
    totp: Option<&str>,
    web_access: Option<&str>,
) -> ExitCode {
    let web = web_of(cli);
    let Some(current) = web.get(name).ok().flatten() else {
        return report_error(cli, &format!("{name} has no login for the interface"));
    };
    // what is not given stays as it is
    let level = match password_level {
        None => current.password_level,
        Some("none") => None,
        Some("weak") => Some(crate::auth::LevelRule::Weak),
        Some("medium") => Some(crate::auth::LevelRule::Medium),
        Some("high") => Some(crate::auth::LevelRule::High),
        Some("exempt") => Some(crate::auth::LevelRule::Exempt),
        Some(other) => {
            return report_error(
                cli,
                &format!("{other:?} is not a level: none, medium, high or exempt"),
            );
        }
    };
    let totp = match totp {
        None => current.totp,
        Some("none") => None,
        Some("required") => Some(crate::webusers::TotpRule::Required),
        Some("exempt") => Some(crate::webusers::TotpRule::Exempt),
        Some(other) => {
            return report_error(
                cli,
                &format!("{other:?} is not a rule: none, required or exempt"),
            );
        }
    };
    let allowed = match web_access {
        None => !current.web_disabled,
        Some("allowed") => true,
        Some("denied") => false,
        Some(other) => {
            return report_error(cli, &format!("{other:?} is not a choice: allowed or denied"));
        }
    };
    let global = load_config(&cli.config).is_ok_and(|c| c.require_totp);
    account_change_with(
        cli,
        &format!("what is asked of {name} changed"),
        global,
        |a| a.set_requirements(ADMIN, name, level, totp, allowed),
    )
}

enum KeyDo<'a> {
    List,
    Add(&'a str),
    Remove(&'a str),
}

/// The WebDAV keys of an account (the same as My account in the interface).
fn user_key(cli: &Cli, name: &str, what: &KeyDo) -> ExitCode {
    let config = match Config::load(&cli.config) {
        Ok(c) => c,
        Err(e) => return fail(&describe(&e)),
    };
    if name != ADMIN && web_of(cli).get(name).ok().flatten().is_none() {
        return report_error(cli, &format!("{name} has no login for the interface"));
    }
    let keys = crate::appkeys::AppKeys::in_dir(&config.state_dir);
    let note = |text: &str| {
        if let Some(j) = journal_of(cli) {
            j.info("login", text);
        }
        tell_service_of(cli);
    };
    match what {
        KeyDo::List => {
            let list = keys.list(name);
            if cli.json {
                print_json(&serde_json::json!(
                    list.iter()
                        .map(|k| serde_json::json!({"id": k.id, "label": k.label, "created": k.created}))
                        .collect::<Vec<_>>()
                ));
            } else if list.is_empty() {
                println!("{name} has no WebDAV key");
            } else {
                for k in list {
                    println!("{}  {}", k.id, k.label);
                }
            }
            ExitCode::SUCCESS
        }
        KeyDo::Add(label) => match keys.create(name, label, auth::unix_now()) {
            Ok((key, secret)) => {
                note(&format!(
                    "the WebDAV key \"{}\" of {name} was made (command line)",
                    key.label
                ));
                if cli.json {
                    print_json(&serde_json::json!({"id": key.id, "label": key.label, "secret": secret}));
                } else {
                    println!("{secret}");
                    eprintln!("Shown this once: use it as the password of {name} in the WebDAV or FTP client.");
                }
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
        KeyDo::Remove(id) => match keys.revoke(name, id) {
            Ok(true) => {
                note(&format!("a WebDAV key of {name} was taken back (command line)"));
                print_applied(cli, &format!("the key {id} of {name} is taken back"), None, serde_json::json!({}));
                ExitCode::SUCCESS
            }
            Ok(false) => report_error(cli, &format!("{name} has no key {id}")),
            Err(e) => report_error(cli, &e),
        },
    }
}

/// The S3 keys of an account (the same as My account in the interface).
fn user_s3_key(cli: &Cli, name: &str, what: &KeyDo) -> ExitCode {
    let config = match Config::load(&cli.config) {
        Ok(c) => c,
        Err(e) => return fail(&describe(&e)),
    };
    if name != ADMIN && web_of(cli).get(name).ok().flatten().is_none() {
        return report_error(cli, &format!("{name} has no login for the interface"));
    }
    let keys = crate::s3::keys::S3Keys::in_dir(&config.state_dir);
    let note = |text: &str| {
        if let Some(j) = journal_of(cli) {
            j.info("login", text);
        }
    };
    match what {
        KeyDo::List => {
            let list = keys.list(name);
            if cli.json {
                print_json(&serde_json::json!(
                    list.iter()
                        .map(|k| serde_json::json!({"id": k.id, "label": k.label, "created": k.created}))
                        .collect::<Vec<_>>()
                ));
            } else if list.is_empty() {
                println!("{name} has no S3 key");
            } else {
                for k in list {
                    println!("{}  {}", k.id, k.label);
                }
            }
            ExitCode::SUCCESS
        }
        KeyDo::Add(label) => match keys.create(name, label, auth::unix_now()) {
            Ok((key, secret)) => {
                note(&format!(
                    "the S3 key {} \"{}\" of {name} was made (command line)",
                    key.id, key.label
                ));
                if cli.json {
                    print_json(&serde_json::json!({"id": key.id, "label": key.label, "secret": secret}));
                } else {
                    println!("access key: {}\nsecret key: {secret}", key.id);
                    eprintln!("The secret key is shown this once.");
                    if config.s3_bind.is_empty() {
                        eprintln!("The S3 service is off: set s3_bind in the configuration file.");
                    }
                }
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
        KeyDo::Remove(id) => match keys.revoke(name, id) {
            Ok(true) => {
                note(&format!("the S3 key {id} of {name} was taken back (command line)"));
                print_applied(cli, &format!("the key {id} of {name} is taken back"), None, serde_json::json!({}));
                ExitCode::SUCCESS
            }
            Ok(false) => report_error(cli, &format!("{name} has no key {id}")),
            Err(e) => report_error(cli, &e),
        },
    }
}

fn user_totp_reset(cli: &Cli, name: &str) -> ExitCode {
    let web = web_of(cli);
    if name != ADMIN && web.get(name).ok().flatten().is_none() {
        return report_error(cli, &format!("{name} has no login for the interface"));
    }
    match web.set_second_step(name, |s| *s = crate::webusers::SecondStep::default()) {
        Ok(()) => {
            if let Some(j) = journal_of(cli) {
                j.warn(
                    "accounts",
                    &format!("the one-time code of {name} was forgotten (command line)"),
                );
            }
            tell_service_of(cli);
            print_applied(
                cli,
                &format!("the one-time code of {name} is forgotten"),
                None,
                serde_json::json!({}),
            );
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    }
}

fn user_perms(
    cli: &Cli,
    name: &str,
    set: &[String],
    add: &[String],
    remove: &[String],
    none: bool,
) -> ExitCode {
    let runner = RealRunner::new();
    let samba = Samba::standard(&runner);
    let web = web_of(cli);
    let current = match web.get(name) {
        Ok(Some(record)) => record.permissions,
        Ok(None) => return report_error(cli, &format!("{name} has no login for the interface")),
        Err(e) => return report_error(cli, &e),
    };
    let changing = none || !set.is_empty() || !add.is_empty() || !remove.is_empty();
    let wanted: Vec<String> = if none {
        Vec::new()
    } else if !set.is_empty() {
        set.to_vec()
    } else {
        let mut list = current.clone();
        list.extend(add.iter().cloned());
        list.retain(|p| !remove.contains(p));
        list
    };
    if changing {
        // run from the command line, as root: the administrator, who may give anything
        let accounts = Accounts::standard(&runner, &samba, &web);
        let all = vec![permissions::ALL.to_owned()];
        match accounts.set_permissions(ADMIN, &all, name, &wanted) {
            Ok(()) => {
                if let Some(j) = journal_of(cli) {
                    j.info("accounts", &format!("permissions of {name} changed"));
                }
                tell_service_of(cli);
            }
            Err(e) => return report_error(cli, &e.message),
        }
    }
    let now = web
        .get(name)
        .ok()
        .flatten()
        .map(|r| r.permissions)
        .unwrap_or(wanted);
    if cli.json {
        print_json(&serde_json::json!({ "name": name, "permissions": now }));
    } else if now.is_empty() {
        println!("{name} may do nothing in the interface");
    } else {
        println!("{name} may: {}", now.join(", "));
    }
    ExitCode::SUCCESS
}

fn user_grant(cli: &Cli, name: &str, confirm: bool) -> ExitCode {
    let password = match crate::prompt::new_password(&format!(
        "Password of {name} for the shares (at least {} characters): ",
        policy_of(cli).min
    )) {
        Ok(p) => p,
        Err(e) => return report_error(cli, &e),
    };
    account_change(cli, &format!("account {name} can now open shares"), |a| {
        a.grant_access(name, &password, confirm)
    })
}

fn user_passwd(cli: &Cli, name: &str, confirm: bool) -> ExitCode {
    let password = match crate::prompt::new_password(&format!(
        "New password of {name} (at least {} characters): ",
        policy_of(cli).min
    )) {
        Ok(p) => p,
        Err(e) => return report_error(cli, &e),
    };
    account_change(cli, &format!("password of user {name} changed"), |a| {
        a.set_password(name, &password, confirm)
    })
}

fn share_set(cli: &Cli, name: &str, change: &ShareEdit, confirm: bool) -> ExitCode {
    if *change == ShareEdit::default() {
        return report_error(
            cli,
            "nothing to change: give --path, --description, --allow, --deny, --nobody, --service, --guest, --no-guest, --smb-encrypt or --no-smb-encrypt",
        );
    }
    let mut grants = Vec::new();
    for item in &change.allow {
        match parse_allow(item) {
            Ok(g) => grants.push(g),
            Err(e) => return report_error(cli, &e),
        }
    }
    let mut nfs_grants = Vec::new();
    for item in &change.nfs_clients {
        match parse_nfs_client(item) {
            Ok(g) => nfs_grants.push(g),
            Err(e) => return report_error(cli, &e),
        }
    }
    let path = match &change.path {
        Some(p) => {
            let config = match load_config(&cli.config) {
                Ok(c) => c,
                Err(code) => return code,
            };
            match authorize_share_directory(&RealFs::new(), &anchors_for(&config, &cli.config), p) {
                Ok(place) => Some(place.path().to_owned()),
                Err(e) => return report_error(cli, &e.to_string()),
            }
        }
        None => None,
    };
    let change = change.clone();
    let wanted = name.to_owned();
    // the folder is renamed first (the services are given its new place), and gets its name back if that fails
    let mut renamed = None;
    let mut path = path;
    if let Some(folder) = &change.folder {
        let list = match share_file(cli).all() {
            Ok(l) => l,
            Err(e) => return report_error(cli, &e),
        };
        let volumes = std::path::Path::new(crate::storage::VOLUMES_DIR);
        renamed = match crate::shares::rename_folder(volumes, &list, name, folder) {
            Ok(r) => r,
            Err(e) => return report_error(cli, &e),
        };
        path = renamed.as_ref().map(|(_, new)| new.display().to_string());
    }
    let code = change_shares(
        cli,
        &format!("share {name} changed"),
        confirm,
        move |list| {
            if let Some(new) = &change.rename
                && list.iter().any(|s| {
                    s.name.eq_ignore_ascii_case(new) && !s.name.eq_ignore_ascii_case(&wanted)
                })
            {
                return Err(crate::samba::SambaError::new(
                    crate::samba::ErrorKind::Conflict,
                    format!("a share named {new:?} already exists"),
                ));
            }
            let Some(share) = list
                .iter_mut()
                .find(|s| s.name.eq_ignore_ascii_case(&wanted))
            else {
                return Err(crate::samba::SambaError::new(
                    crate::samba::ErrorKind::NotFound,
                    format!("there is no share named {wanted:?} in the shares of Feroxd"),
                ));
            };
            if let Some(new) = change.rename {
                share.name = new.trim().to_owned();
            }
            if let Some(p) = path {
                share.path = p;
            }
            if let Some(d) = change.description {
                share.description = d.trim().to_owned();
            }
            if change.nobody {
                share.access.clear();
            }
            for who in &change.deny {
                share.access.remove(who);
            }
            for (who, right) in grants {
                share.access.insert(who, right);
            }
            if !change.services.is_empty() {
                share.services = change.services;
            }
            if let Some(g) = change.guest {
                share.guest = g;
            }
            if let Some(e) = change.smb_encrypt {
                share.smb_encrypt = e;
            }
            if let Some(on) = change.time_machine {
                share.time_machine = on;
            }
            for who in &change.no_nfs_clients {
                share.nfs_clients.remove(who);
            }
            for (who, right) in &nfs_grants {
                share.nfs_clients.insert(who.clone(), *right);
            }
            if let Some(squash) = change.nfs_squash {
                share.nfs_squash = squash;
            }
            if let Some(port) = change.webdav_port {
                share.webdav_port = port;
            }
            if let Some(on) = change.enabled {
                share.enabled = on;
            }
            if let Some(size) = change.quota {
                share.quota = size;
            }
            Ok(())
        },
    );
    if let Some((old, new)) = renamed {
        let taken = share_file(cli)
            .all()
            .is_ok_and(|list| list.iter().any(|s| std::path::Path::new(&s.path) == new));
        if !taken {
            let _ = std::fs::rename(new, old);
        }
    }
    code
}

// ---------------------------------------------------------------------------------------- configuration

/// What `feroxd admin` does.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum AdminAction {
    /// Turn the account admin back on (`admin_enabled` in the configuration file), after it was turned off
    Enable,
    /// Make a one-time link that lets whoever opens it choose a new administrator password (and, with
    /// --reset-totp, forget the one-time code). The account must be turned on first
    Link {
        /// How long the link works, in minutes (15 by default, a week at most)
        #[arg(long, default_value_t = crate::links::DEFAULT_MINUTES)]
        minutes: u32,
        /// The address of the interface as it is reached (https://nas.example.org); by default this machine's name
        #[arg(long)]
        base: Option<String>,
        /// Also forget the one-time code of the account
        #[arg(long)]
        reset_totp: bool,
    },
}

fn admin_enable(cli: &Cli) -> ExitCode {
    if let Err(e) = config::store_admin_enabled(&cli.config) {
        return fail(&describe(&e));
    }
    tell_service_of(cli);
    print_applied(
        cli,
        "the account admin is turned on",
        None,
        serde_json::json!({}),
    );
    ExitCode::SUCCESS
}

/// Where the interface is reached, as best the machine knows: its name, and the port of HTTPS or of plain HTTP.
fn default_base(config: &Config, config_path: &Path) -> String {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "localhost".to_owned());
    let https = config.cert_files(config_path).is_some();
    let addr = if https {
        config.https_addr().ok()
    } else {
        config.bind_addr().ok()
    };
    let port = addr.map_or(80, |a| a.port());
    let scheme = if https { "https" } else { "http" };
    if (https && port == 443) || (!https && port == 80) {
        format!("{scheme}://{name}")
    } else {
        format!("{scheme}://{name}:{port}")
    }
}

fn admin_link(cli: &Cli, minutes: u32, base: Option<&str>, reset_totp: bool) -> ExitCode {
    let config = match Config::load(&cli.config) {
        Ok(c) => c,
        Err(e) => return fail(&describe(&e)),
    };
    if !config.admin_enabled {
        return fail(&format!(
            "the account admin is turned off: run `feroxd --config {} admin enable` first",
            cli.config.display()
        ));
    }
    let base = match crate::api::check_link_base(
        &base.map_or_else(|| default_base(&config, &cli.config), str::to_owned),
    ) {
        Ok(b) => b,
        Err(e) => return fail(&e),
    };
    let links = crate::links::Links::in_dir(&config.state_dir);
    match links.create(ADMIN, minutes, reset_totp, auth::unix_now()) {
        Ok((token, expires)) => {
            if let Some(j) = journal_of(cli) {
                j.warn(
                    "accounts",
                    &format!(
                        "a one-time link for admin was made on the machine ({minutes} minutes)"
                    ),
                );
            }
            let url = crate::api::link_url(&base, &token);
            if cli.json {
                print_json(&serde_json::json!({ "url": url, "expires": expires }));
            } else {
                println!("{url}");
                eprintln!("It works once, for {minutes} minutes.");
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(&e),
    }
}

fn set_password(config_path: &Path) -> ExitCode {
    // The file must be understood before it is modified.
    let policy = match Config::load(config_path) {
        Ok(c) => c.password_policy(),
        Err(e) => return fail(&describe(&e)),
    };
    let password = match crate::prompt::new_password(&format!(
        "New administrator password (at least {} characters): ",
        policy.min
    )) {
        Ok(p) => p,
        Err(e) => return fail(&e),
    };
    let result = policy
        .check(&password)
        .and_then(|()| auth::hash_password(&password))
        .map_err(|e| e.to_string())
        .and_then(|hash| {
            config::store_hashed_password(config_path, &hash).map_err(|e| describe(&e))
        });
    if let Err(e) = result {
        return fail(&e);
    }
    // the same password opens the shares (Samba, SFTP)
    if let Err(e) =
        crate::accounts::sync_admin_account(&feroxd_sys::exec::RealRunner::new(), &password, false)
    {
        eprintln!("the shares keep the old password of the administrator: {e}");
    }
    let told = Config::load(config_path)
        .ok()
        .and_then(|c| crate::daemon::ask_reload(&c.state_dir).ok());
    if matches!(told, Some(crate::daemon::Reached::Told(_))) {
        println!(
            "administrator password updated ({}); the service uses it now",
            config_path.display()
        );
    } else {
        println!(
            "administrator password updated ({}); it is used when Feroxd starts",
            config_path.display()
        );
    }
    ExitCode::SUCCESS
}

fn config_show(cli: &Cli) -> ExitCode {
    let exists = cli.config.exists();
    let config = match load_config(&cli.config) {
        Ok(c) => c,
        Err(code) => return code,
    };
    let path = |p: &Option<PathBuf>| p.as_ref().map(|p| p.display().to_string());
    if cli.json {
        print_json(&serde_json::json!({
            "file": cli.config.display().to_string(),
            "exists": exists,
            "bind": config.bind,
            "auth": config.auth.as_str(),
            "password": config.password_state(),
            "cert": path(&config.cert),
            "cert_key": path(&config.cert_key),
            "session": config.session.as_str(),
            "session_hours": config.session_hours,
            "password_min_length": config.password_min_length,
            "password_max_length": config.password_max_length,
            "password_level": config.password_level.as_str(),
            "require_totp": config.require_totp,
            "login_failures_per_address": config.login_failures_per_address,
            "login_failures_total": config.login_failures_total,
            "log_dir": config.log_dir.display().to_string(),
            "log_retention_days": config.log_retention_days,
            "log_max_megabytes": config.log_max_megabytes,
            "state_dir": config.state_dir.display().to_string(),
            "ftp_bind": config.ftp_bind,
            "ftp_passive_ports": config.ftp_passive_ports,
            "ftp_plain": config.ftp_plain,
            "notify_url": config.notify_url,
            "notify_format": config.notify_format,
            "notify_events": config.notify_events,
            "notify_mail_server": config.notify_mail_server,
            "notify_mail_from": config.notify_mail_from,
            "notify_mail_to": config.notify_mail_to,
            "notify_mail_username": config.notify_mail_username,
            "notify_mail_password_set": config.notify_mail_password.is_some(),
            "updates": {
                "enabled": config.updates.enabled,
                "interval_days": config.updates.interval_days,
                "hour": config.updates.hour,
                "command": config.updates.command,
            },
        }));
    } else {
        println!(
            "# {}{}",
            cli.config.display(),
            if exists {
                ""
            } else {
                " (does not exist: these are the defaults)"
            }
        );
        println!("bind = {}", config.bind);
        println!("auth = {}", config.auth.as_str());
        println!("password = {}", config.password_state());
        if let (Some(cert), Some(key)) = (&config.cert, &config.cert_key) {
            println!("cert = {}\ncert_key = {}", cert.display(), key.display());
        }
        println!("session = {}", config.session.as_str());
        println!("session_hours = {}", config.session_hours);
        println!("password_min_length = {}", config.password_min_length);
        println!("password_max_length = {}", config.password_max_length);
        println!("password_level = {}", config.password_level.as_str());
        println!("require_totp = {}", config.require_totp);
        println!(
            "login_failures_per_address = {}",
            config.login_failures_per_address
        );
        println!("login_failures_total = {}", config.login_failures_total);
        println!("log_dir = {}", config.log_dir.display());
        println!("log_retention_days = {}", config.log_retention_days);
        println!("log_max_megabytes = {}", config.log_max_megabytes);
        println!("state_dir = {}", config.state_dir.display());
        println!("ftp_bind = {}", config.ftp_bind);
        println!("ftp_passive_ports = {}", config.ftp_passive_ports);
        println!("ftp_plain = {}", config.ftp_plain);
        println!("notify_url = {}", config.notify_url);
        println!("notify_format = {}", config.notify_format);
        println!("notify_events = {}", config.notify_events.join(" "));
        println!("notify_mail_server = {}", config.notify_mail_server);
        println!("notify_mail_from = {}", config.notify_mail_from);
        println!("notify_mail_to = {}", config.notify_mail_to.join(" "));
        println!("notify_mail_username = {}", config.notify_mail_username);
        println!(
            "notify_mail_password = {}",
            if config.notify_mail_password.is_some() { "set" } else { "not set" }
        );
        println!(
            "
[updates]"
        );
        println!("enabled = {}", config.updates.enabled);
        println!("interval_days = {}", config.updates.interval_days);
        println!("hour = {}", config.updates.hour);
        if !config.updates.command.is_empty() {
            println!("command = {:?}", config.updates.command);
        }
    }
    ExitCode::SUCCESS
}

fn config_check(cli: &Cli) -> ExitCode {
    if !cli.config.exists() {
        let message = format!(
            "{} does not exist: `feroxd config init` (or `feroxd run`) creates it",
            cli.config.display()
        );
        if cli.json {
            print_json(&serde_json::json!({ "ok": false, "error": message }));
            return ExitCode::FAILURE;
        }
        return fail(&message);
    }
    let checked = Config::load(&cli.config).and_then(|c| {
        c.credentials()?;
        Ok(c)
    });
    match checked {
        Ok(config) => {
            let mut notes = Vec::new();
            if config.wants_https() {
                notes.push("HTTPS is not available yet: Feroxd will refuse to start with cert and cert_key");
            }
            if config.auth == config::AuthMethod::None {
                notes.push("auth = \"none\": anybody who can reach the interface can use it");
            }
            if cli.json {
                print_json(&serde_json::json!({ "ok": true, "notes": notes }));
            } else {
                println!("configuration ok ({})", cli.config.display());
                for note in &notes {
                    println!("  note: {note}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            if cli.json {
                print_json(&serde_json::json!({ "ok": false, "error": describe(&e) }));
                ExitCode::FAILURE
            } else {
                fail(&describe(&e))
            }
        }
    }
}

fn config_init(cli: &Cli) -> ExitCode {
    match config::create_if_missing(&cli.config) {
        Ok(Some(_)) => {
            println!(
                "created {}: the administrator password is written in it (readable by root only)",
                cli.config.display()
            );
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("{} already exists: left as it is", cli.config.display());
            ExitCode::SUCCESS
        }
        Err(e) => fail(&describe(&e)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::machine::{MemoryDto, PartitionDto, PlaceDto};

    fn parse(list: &[&str]) -> Result<Cli, clap::Error> {
        let mut args = vec!["feroxd"];
        args.extend_from_slice(list);
        Cli::try_parse_from(args)
    }

    #[test]
    fn a_scheduled_task_takes_only_the_actions_that_exist() {
        let add = |action: &str| parse(&["schedule", "add", "x", action, "--every", "mon,thu", "--at", "02:15"]);
        for a in crate::schedule::Action::ALL {
            assert!(add(a.word()).is_ok(), "{}", a.word());
        }
        assert!(add("reboot").is_err());
        assert!(parse(&["schedule", "add", "x", "update"]).is_err(), "when is needed");
        assert!(matches!(
            parse(&["notify", "test"]).unwrap().command,
            Command::Notify { action: NotifyAction::Test }
        ));
    }

    #[test]
    fn every_command_is_understood() {
        assert_eq!(parse(&["run"]).unwrap().command, Command::Run);
        assert_eq!(parse(&["status"]).unwrap().command, Command::Status);
        assert_eq!(parse(&["disks"]).unwrap().command, Command::Disks);
        assert_eq!(
            parse(&["set-password"]).unwrap().command,
            Command::SetPassword
        );
        assert_eq!(
            parse(&["check-path", "/media/md0"]).unwrap().command,
            Command::CheckPath {
                path: "/media/md0".to_owned()
            }
        );
        for (word, action) in [
            ("path", ConfigAction::Path),
            ("show", ConfigAction::Show),
            ("check", ConfigAction::Check),
            ("init", ConfigAction::Init),
        ] {
            assert_eq!(
                parse(&["config", word]).unwrap().command,
                Command::Config { action }
            );
        }
    }

    #[test]
    fn samba_and_share_commands_are_understood() {
        assert_eq!(
            parse(&["samba", "status"]).unwrap().command,
            Command::Samba {
                action: SambaAction::Status
            }
        );
        assert_eq!(
            parse(&["samba", "enable", "--confirm"]).unwrap().command,
            Command::Samba {
                action: SambaAction::Enable { confirm: true }
            }
        );
        assert_eq!(
            parse(&["share", "list"]).unwrap().command,
            Command::Share {
                action: ShareAction::List
            }
        );
        assert_eq!(
            parse(&[
                "share",
                "add",
                "Photos",
                "/srv/photos",
                "--description",
                "Family",
                "--allow",
                "maman=rw",
                "--allow",
                "@family=r",
            ])
            .unwrap()
            .command,
            Command::Share {
                action: ShareAction::Add {
                    name: "Photos".to_owned(),
                    path: Some("/srv/photos".to_owned()),
                    volume: None,
                    folder: None,
                    description: Some("Family".to_owned()),
                    allow: vec!["maman=rw".to_owned(), "@family=r".to_owned()],
                    services: vec![],
                    guest: false,
                    no_smb_encrypt: false,
                    time_machine: false,
                    nfs_clients: vec![],
                    nfs_squash: None,
                    webdav_port: None,
                    quota: None,
                    confirm: false,
                }
            }
        );
        assert_eq!(parse(&["reload"]).unwrap().command, Command::Reload);
        assert_eq!(
            parse_allow("@family=rw").unwrap(),
            ("@family".to_owned(), crate::shares::Right::Write)
        );
        assert!(parse_allow("anna").is_err() && parse_allow("anna=x").is_err());
        assert_eq!(
            parse(&["share", "remove", "Photos"]).unwrap().command,
            Command::Share {
                action: ShareAction::Remove {
                    name: "Photos".to_owned(),
                    confirm: false
                }
            }
        );
        assert!(parse(&["share", "add", "OnlyAName"]).is_err());
        assert!(parse(&["share"]).is_err());
        assert!(parse(&["samba", "enable", "--force"]).is_err());
    }

    #[test]
    fn the_share_table_says_who_may_do_what() {
        let photos = crate::shares::ShareDef {
            name: "Photos".to_owned(),
            path: "/srv/photos".to_owned(),
            description: "Family".to_owned(),
            services: vec!["smb".to_owned()],
            guest: false,
            access: [
                ("maman".to_owned(), crate::shares::Right::Write),
                ("*".to_owned(), crate::shares::Right::Read),
            ]
            .into_iter()
            .collect(),
            recycle: true,
            smb_encrypt: true,
            time_machine: false,
            nfs_clients: std::collections::BTreeMap::new(),
            nfs_squash: crate::nfs::Squash::Root,
            webdav_port: None,
            enabled: true,
            quota: None,
        };
        let public = Share {
            name: "Public".to_owned(),
            path: "/srv/public".to_owned(),
            comment: None,
            read_only: false,
            guest_ok: true,
            valid_users: vec![],
            everyone: true,
            available: true,
            managed: false,
        };
        let text = format_shares(&[photos], &[public]);
        assert!(text.starts_with("NAME"), "{text}");
        assert!(text.contains("access: everyone=r maman=rw"), "{text}");
        assert!(text.contains("Family"));
        let line = text.lines().find(|l| l.starts_with("Public")).unwrap();
        assert!(line.contains("left alone"), "{line}");
        assert_eq!(format_shares(&[], &[]), "no share\n");
    }

    #[test]
    fn the_commands_of_the_previous_versions_are_understood() {
        assert_eq!(
            parse(&["versions", "Docs"]).unwrap().command,
            Command::Versions { share: "Docs".to_owned(), path: String::new() }
        );
        assert_eq!(
            parse(&["restore-version", "Docs", "a/b.txt", "docs@2026-12-25_030000", "--beside"]).unwrap().command,
            Command::RestoreVersion {
                share: "Docs".to_owned(),
                path: "a/b.txt".to_owned(),
                snapshot: "docs@2026-12-25_030000".to_owned(),
                beside: true
            }
        );
        assert!(parse(&["restore-version", "Docs", "a/b.txt"]).is_err());
    }

    #[test]
    fn user_group_and_share_set_commands_are_understood() {
        assert_eq!(
            parse(&[
                "user", "add", "anna", "--group", "family", "--group", "kids"
            ])
            .unwrap()
            .command,
            Command::User {
                action: UserAction::Add {
                    name: "anna".to_owned(),
                    groups: vec!["family".to_owned(), "kids".to_owned()],
                    confirm: false
                }
            }
        );
        assert_eq!(
            parse(&["user", "passwd", "anna"]).unwrap().command,
            Command::User {
                action: UserAction::Passwd {
                    name: "anna".to_owned(),
                    confirm: false
                }
            }
        );
        assert_eq!(
            parse(&["group", "join", "family", "anna"]).unwrap().command,
            Command::Group {
                action: GroupAction::Join {
                    group: "family".to_owned(),
                    user: "anna".to_owned(),
                    confirm: false
                }
            }
        );
        assert!(parse(&["group", "leave", "family"]).is_err());
        assert!(parse(&["user", "list"]).is_ok() && parse(&["group", "list"]).is_ok());
        assert_eq!(
            parse(&["user", "list", "--all"]).unwrap().command,
            Command::User {
                action: UserAction::List { all: true }
            }
        );
        assert_eq!(
            parse(&["user", "grant", "maman"]).unwrap().command,
            Command::User {
                action: UserAction::Grant {
                    name: "maman".to_owned(),
                    confirm: false
                }
            }
        );
        assert!(parse(&["user", "revoke"]).is_err());
        assert_eq!(
            parse(&[
                "user",
                "perms",
                "anna",
                "--add",
                "shares.view",
                "--add",
                "logs.view",
                "--remove",
                "users.view"
            ])
            .unwrap()
            .command,
            Command::User {
                action: UserAction::Perms {
                    name: "anna".to_owned(),
                    set: vec![],
                    add: vec!["shares.view".to_owned(), "logs.view".to_owned()],
                    remove: vec!["users.view".to_owned()],
                    none: false
                }
            }
        );
        assert!(parse(&["user", "perms", "anna", "--set", "*", "--add", "x"]).is_err());
        assert!(parse(&["user", "perms", "anna", "--none", "--add", "x"]).is_err());
        assert_eq!(
            parse(&["permissions"]).unwrap().command,
            Command::Permissions
        );
        assert_eq!(
            parse(&["update", "run"]).unwrap().command,
            Command::Update {
                action: UpdateAction::Run
            }
        );
        assert_eq!(
            parse(&["update", "status"]).unwrap().command,
            Command::Update {
                action: UpdateAction::Status
            }
        );
        assert!(parse(&["update"]).is_err());
        assert!(
            parse(&["disk", "partition", "sdc"]).is_err(),
            "a confirmation is required"
        );
        assert_eq!(
            parse(&[
                "disk",
                "partition",
                "sdc",
                "--part",
                "100",
                "--part",
                "rest",
                "--confirm",
                "sdc"
            ])
            .unwrap()
            .command,
            Command::Disk {
                action: DiskAction::Partition {
                    disk: "sdc".to_owned(),
                    parts: vec!["100".to_owned(), "rest".to_owned()],
                    confirm: "sdc".to_owned()
                }
            }
        );
        assert!(
            parse(&["raid", "create", "md1", "--level", "1", "--confirm", "md1"]).is_err(),
            "devices are required"
        );
        assert!(
            parse(&[
                "raid",
                "create",
                "md1",
                "--level",
                "1",
                "sdc",
                "sdd",
                "--confirm",
                "md1"
            ])
            .is_ok()
        );
        assert!(parse(&["volume", "create", "data", "sdc"]).is_err());
        assert!(parse(&["volume", "list"]).is_ok() && parse(&["raid", "stop", "md1"]).is_ok());
        assert!(parse(&["share", "set", "Photos", "--user", "anna", "--everyone"]).is_err());
        assert!(parse(&["share", "set", "Photos", "--nobody", "--everyone"]).is_err());
        assert!(parse(&["share", "set", "Photos", "--nobody"]).is_ok());
        assert!(parse(&["share", "set", "Photos", "--nobody", "--allow", "anna=r"]).is_err());
        assert!(parse(&["share", "set", "Photos", "--guest", "--no-guest"]).is_err());
        assert!(
            parse(&[
                "share",
                "set",
                "Photos",
                "--allow",
                "anna=rw",
                "--deny",
                "@family",
                "--service",
                "smb"
            ])
            .is_ok()
        );
    }

    #[test]
    fn the_other_accounts_table_says_who_can_open_shares() {
        let others = vec![
            OtherInfo {
                name: "maman".to_owned(),
                uid: 1000,
                login: true,
                samba: Some(true),
                web_login: false,
                permissions: vec![],
            },
            OtherInfo {
                name: "papa".to_owned(),
                uid: 1001,
                login: false,
                samba: Some(false),
                web_login: false,
                permissions: vec![],
            },
        ];
        let text = format_others(&others);
        assert!(
            text.lines()
                .any(|l| l.starts_with("maman") && l.contains("yes") && l.ends_with("yes")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l.starts_with("papa") && l.ends_with("no")),
            "{text}"
        );
        assert_eq!(
            format_others(&[]),
            "no other account
"
        );
    }

    #[test]
    fn the_account_tables_say_who_is_in_what() {
        let users = vec![
            UserInfo {
                name: "anna".to_owned(),
                uid: 60514,
                groups: vec!["family".to_owned()],
                samba: Some(true),
                web_login: false,
                permissions: vec![],
                password_level: None,
                totp: None,
                totp_enabled: false,
                web_allowed: true,
            },
            UserInfo {
                name: "paul".to_owned(),
                uid: 60515,
                groups: vec![],
                samba: Some(false),
                web_login: true,
                permissions: vec!["shares.view".to_owned()],
                password_level: None,
                totp: None,
                totp_enabled: false,
                web_allowed: true,
            },
            UserInfo {
                name: "zoe".to_owned(),
                uid: 60516,
                groups: vec![],
                samba: None,
                web_login: false,
                permissions: vec![],
                password_level: None,
                totp: None,
                totp_enabled: false,
                web_allowed: true,
            },
        ];
        let text = format_users(&users);
        assert!(text.starts_with("NAME"), "{text}");
        assert!(
            text.lines()
                .any(|l| l.starts_with("anna") && l.contains("yes") && l.contains("family")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l.starts_with("paul") && l.contains("NO")),
            "{text}"
        );
        assert!(
            text.lines()
                .any(|l| l.starts_with("zoe") && l.contains('?')),
            "{text}"
        );
        assert_eq!(
            format_users(&[]),
            "no user
"
        );
        let groups = vec![GroupInfo {
            name: "family".to_owned(),
            gid: 60517,
            members: vec!["anna".to_owned(), "paul".to_owned()],
        }];
        assert!(format_groups(&groups).contains("anna, paul"));
        assert_eq!(
            format_groups(&[]),
            "no group
"
        );
    }

    #[test]
    fn only_root_may_run_the_commands() {
        assert!(check_root(0).is_ok());
        for user in [1, 33, 1000, 20_000] {
            let e = check_root(user).unwrap_err();
            assert!(e.contains("root") && e.contains("sudo"), "{e}");
        }
    }

    #[test]
    fn the_configuration_file_and_json_can_be_given_anywhere() {
        let cli = parse(&["status"]).unwrap();
        assert_eq!(cli.config, PathBuf::from(DEFAULT_CONFIG_PATH));
        assert!(!cli.json);
        let cli = parse(&["--config", "/tmp/x.toml", "--json", "status"]).unwrap();
        assert_eq!(cli.config, PathBuf::from("/tmp/x.toml"));
        assert!(cli.json);
        let cli = parse(&["disks", "--json", "-c", "/tmp/y.toml"]).unwrap();
        assert_eq!(cli.config, PathBuf::from("/tmp/y.toml"));
        assert!(cli.json);
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(parse(&[]).is_err(), "no command shows the help");
        assert!(parse(&["frobnicate"]).is_err());
        assert!(parse(&["check-path"]).is_err());
        assert!(parse(&["config"]).is_err());
        assert!(parse(&["config", "delete"]).is_err());
        assert!(parse(&["run", "status"]).is_err());
        assert!(parse(&["--config"]).is_err());
    }

    #[test]
    fn sizes_and_durations_are_readable() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1024), "1.0 KiB");
        assert_eq!(human_size(500 * 1024 * 1024 * 1024), "500.0 GiB");
        assert_eq!(human_duration(59), "0 min 59 s");
        assert_eq!(human_duration(3600 + 120), "1 h 2 min");
        assert_eq!(human_duration(2 * 86_400 + 3 * 3600 + 60), "2 d 3 h 1 min");
    }

    fn sample_disks() -> Vec<DiskDto> {
        vec![
            DiskDto {
                id: "name:sda".to_owned(),
                name: "sda".to_owned(),
                kind: "disk",
                size_bytes: 500 * 1024 * 1024 * 1024,
                removable: false,
                rotational: Some(true),
                model: Some("Example Disk".to_owned()),
                protected: true,
                protected_reasons: vec!["sda3 is in use".to_owned()],
                mounted_at: vec![],
                held_by: vec![],
                partitions: vec![PartitionDto {
                    id: "name:sda3".to_owned(),
                    name: "sda3".to_owned(),
                    number: 3,
                    start_sector: 2048,
                    size_sectors: 2048,
                    mounted_at: vec!["/srv".to_owned()],
                    held_by: vec![],
                    protected: true,
                    protected_reasons: vec!["mounted at /srv".to_owned()],
                    holds: None,
                }],
                free_regions: vec![],
                add_partition_blocked: None,
            },
            DiskDto {
                id: "name:sdc".to_owned(),
                name: "sdc".to_owned(),
                kind: "disk",
                size_bytes: 1024 * 1024,
                removable: false,
                rotational: None,
                model: None,
                protected: false,
                protected_reasons: vec![],
                mounted_at: vec![],
                held_by: vec![],
                partitions: vec![],
                free_regions: vec![],
                add_partition_blocked: None,
            },
        ]
    }

    #[test]
    fn the_disk_table_says_what_is_protected_and_why() {
        let text = format_disks(&sample_disks());
        assert!(text.starts_with("NAME"), "{text}");
        assert!(
            text.contains("sda") && text.contains("PROTECTED") && text.contains("Example Disk")
        );
        assert!(text.contains("- sda3 is in use"), "{text}");
        assert!(text.contains("sda3") && text.contains("/srv"), "{text}");
        let sdc = text.lines().find(|l| l.starts_with("sdc")).unwrap();
        assert!(sdc.contains("free") && sdc.contains("1.0 MiB"), "{sdc}");
        assert_eq!(format_disks(&[]), "no disk found\n");
    }

    #[test]
    fn the_status_text_covers_what_is_known_and_what_is_not() {
        let summary = Summary {
            version: "1.2.3",
            daemon_uptime_seconds: 0,
            hostname: Some("nas".to_owned()),
            uptime_seconds: Some(3700),
            load: Some([0.1, 0.2, 0.3]),
            memory: Some(MemoryDto {
                total_kib: 1024,
                used_kib: 512,
                swap_total_kib: 0,
                swap_used_kib: 0,
            }),
            volumes: vec![crate::machine::VolumeDto {
                mount_point: "/media/md0".to_owned(),
                source: "/dev/md0".to_owned(),
                fs_type: "ext4".to_owned(),
                total_bytes: 1000 * 1024 * 1024,
                used_bytes: 250 * 1024 * 1024,
                available_bytes: 750 * 1024 * 1024,
            }],
            raids: vec![],
            protected_places: vec![PlaceDto {
                path: "/".to_owned(),
                reason: "the running system".to_owned(),
            }],
            disks: sample_disks(),
            warnings: vec!["mounts: unreadable".to_owned()],
        };
        let text = format_status(&summary);
        for expected in [
            "nas (Feroxd 1.2.3)",
            "1 h 1 min",
            "0.10 0.20 0.30",
            "512.0 KiB used of 1.0 MiB",
            "/media/md0 (ext4) 250.0 MiB used of 1000.0 MiB (25%)",
            "2 (1 protected, 1 free)",
            "- mounts: unreadable",
        ] {
            assert!(text.contains(expected), "{expected:?} missing from\n{text}");
        }
        let empty = Summary {
            hostname: None,
            uptime_seconds: None,
            load: None,
            memory: None,
            volumes: vec![],
            raids: vec![],
            protected_places: vec![],
            disks: vec![],
            warnings: vec![],
            ..summary
        };
        let text = format_status(&empty);
        assert!(text.starts_with("unknown host"), "{text}");
        assert!(!text.contains("Uptime") && !text.contains("Memory"));
    }

    #[test]
    fn a_device_may_be_named_with_or_without_its_folder() {
        let parsed = Cli::try_parse_from(["feroxd", "volume", "create", "data", "/dev/sdc", "--confirm", "sdc"]).unwrap();
        let Command::Volume { action: VolumeAction::Create { device, confirm, .. } } = parsed.command else {
            panic!("not the command");
        };
        assert_eq!((device.as_str(), confirm.as_str()), ("sdc", "sdc"));
    }
}
