//! The commands of the UPS, of SNMP and of the clock: `feroxd ups`, `feroxd snmp`, `feroxd time`.

use super::{Cli, journal_of, load_config, print_applied, print_json, report_error};
use crate::snmp::{NewUser, Snmp};
use crate::timesync::{Change, Clock};
use crate::ups;
use clap::Subcommand;
use feroxd_sys::exec::RealRunner;
use feroxd_sys::source::RealFs;
use std::process::ExitCode;

/// What to do with the UPS.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum UpsAction {
    /// The UPS that is configured and how it is now
    Status,
    /// The UPS plugged in a USB port
    Detect,
    /// Configure the UPS (what is not given stays as it is; without --driver, the UPS that is detected)
    Configure {
        /// Its name on the network (`ups` is what other NAS look for)
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        /// The driver of Network UPS Tools (`usbhid-ups`, `blazer_usb`, `snmp-ups`...)
        #[arg(long)]
        driver: Option<String>,
        /// Where it is plugged: `auto` (USB), `/dev/ttyS0`, an address
        #[arg(long)]
        port: Option<String>,
        /// Its serial number, to tell two UPS apart
        #[arg(long)]
        serial: Option<String>,
        /// Turn the machine off cleanly before the battery is empty
        #[arg(long, conflicts_with = "no_shutdown")]
        shutdown: bool,
        /// Only watch the UPS
        #[arg(long)]
        no_shutdown: bool,
        /// Turn off after this many minutes on battery (0: only when the battery is low)
        #[arg(long)]
        minutes: Option<u32>,
        /// The charge (percent) at which the battery is low (0: the UPS decides)
        #[arg(long)]
        low_charge: Option<u32>,
        /// Let the other machines of the network follow this UPS
        #[arg(long, conflicts_with = "no_network")]
        network: bool,
        /// Only this machine follows it
        #[arg(long)]
        no_network: bool,
        /// Make another password for the other machines
        #[arg(long)]
        new_client_password: bool,
    },
    /// Start a short test of the battery
    Test,
    /// Forget the UPS
    Remove,
}

/// What to do with SNMP.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum SnmpAction {
    /// The agent, its settings and its users
    Status,
    /// Turn SNMP on, or change its settings (what is not given stays as it is)
    Enable {
        /// Make this user of version 3 (its passphrases are shown once)
        #[arg(long)]
        user: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        location: Option<String>,
        #[arg(long)]
        contact: Option<String>,
        /// Also answer version 2c (its password, the community, travels in clear)
        #[arg(long, conflicts_with = "no_v2c")]
        v2c: bool,
        #[arg(long)]
        no_v2c: bool,
        /// A network version 2c is answered to (repeat; by default those of this machine)
        #[arg(long = "network", value_name = "NETWORK")]
        networks: Vec<String>,
        /// Make another community
        #[arg(long)]
        new_community: bool,
    },
    /// Turn SNMP off and forget its users
    Disable,
    /// Make a user of version 3, or give it new passphrases (shown once)
    NewUser { name: String },
    /// Take a user of version 3 away
    RemoveUser { name: String },
}

/// What to do with Wake-on-LAN.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum WolAction {
    /// The network cards, and those that wake the machine
    Status,
    /// Let a card (`eth0`) wake the machine
    On { card: String },
    /// Not any more
    Off { card: String },
}

pub fn wol(cli: &Cli, action: &WolAction) -> ExitCode {
    let runner = RealRunner::new();
    let wol = crate::wol::Wol::standard(&runner);
    let (card, on) = match action {
        WolAction::Status => {
            let status = wol.status();
            if cli.json {
                print_json(&status);
                return ExitCode::SUCCESS;
            }
            if !status.installed {
                println!("ethtool is not installed");
            }
            for c in &status.cards {
                let how = if c.enabled { "wakes the machine" } else if c.supported { "off" } else { "cannot" };
                println!("{:<8} {}  {how}", c.name, c.mac);
            }
            return ExitCode::SUCCESS;
        }
        WolAction::On { card } => (card, true),
        WolAction::Off { card } => (card, false),
    };
    match wol.set(card, on) {
        Ok(()) => {
            println!("Wake-on-LAN is {} for {card}", if on { "on" } else { "off" });
            ExitCode::SUCCESS
        }
        Err(e) => report_error(cli, &e),
    }
}

/// What to do with the clock.
#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum TimeAction {
    /// The clock, its time zone, and the servers it follows
    Status,
    /// Change the time zone (`Europe/Paris`), or list them all without a name
    Timezone { zone: Option<String> },
    /// Follow the time of the network (`on`, `off`), choose the servers, give the time to the network
    Ntp {
        #[arg(value_parser = ["on", "off"])]
        state: Option<String>,
        /// A server to follow (repeat; replaces the list)
        #[arg(long = "server", value_name = "HOST", conflicts_with = "default_servers")]
        servers: Vec<String>,
        /// The servers of the system again
        #[arg(long)]
        default_servers: bool,
        /// Give the time to this network (repeat; needs chrony)
        #[arg(long = "serve", value_name = "NETWORK", conflicts_with_all = ["serve_lan", "no_serve"])]
        serve: Vec<String>,
        /// Give the time to the networks of this machine
        #[arg(long, conflicts_with = "no_serve")]
        serve_lan: bool,
        /// Give the time to nobody
        #[arg(long)]
        no_serve: bool,
    },
}

/// The end of a command that changed something: a line in the journal and one for the person.
fn done(cli: &Cli, source: &str, text: &str) -> ExitCode {
    if let Some(j) = journal_of(cli) {
        j.info(source, &format!("{text} (command line)"));
    }
    print_applied(cli, text, None, serde_json::json!({}));
    ExitCode::SUCCESS
}

/// `--on`, `--no-on` or neither.
fn switch(on: bool, off: bool, now: bool) -> bool {
    on || (now && !off)
}

pub fn ups(cli: &Cli, action: &UpsAction) -> ExitCode {
    if let Err(code) = load_config(&cli.config) {
        return code;
    }
    let runner = RealRunner::new();
    let dir = ups::standard_dir();
    let current = ups::settings(&dir);
    match action {
        UpsAction::Status => {
            let live = current.as_ref().map(|s| ups::live(&runner, &s.name));
            if cli.json {
                let (state, problem) = match &live {
                    Some(Ok(l)) => (Some(l), None),
                    Some(Err(e)) => (None, Some(e)),
                    None => (None, None),
                };
                print_json(&serde_json::json!({ "installed": ups::installed(&runner), "settings": current, "live": state, "problem": problem }));
                return ExitCode::SUCCESS;
            }
            let Some(s) = current else {
                println!("no UPS is configured{}", if ups::installed(&runner) { "" } else { " (Network UPS Tools is not installed)" });
                return ExitCode::SUCCESS;
            };
            println!("UPS:      {} ({}, {})", s.name, s.driver, s.port);
            match live {
                Some(Ok(l)) => {
                    let number = |v: Option<f64>, unit: &str| v.map_or("unknown".to_owned(), |v| format!("{v:.0} {unit}"));
                    println!("Model:    {}", l.model);
                    println!("State:    {}", l.status.join(" "));
                    println!("Battery:  {}", l.battery());
                    println!("Load:     {}", number(l.load, "%"));
                    println!("Input:    {}", number(l.input_voltage, "V"));
                }
                Some(Err(e)) => println!("State:    {e}"),
                None => {}
            }
            let when = match (s.shutdown, s.minutes) {
                (false, _) => "never (only watched)".to_owned(),
                (true, 0) => "when the battery is low".to_owned(),
                (true, m) => format!("after {m} min on battery, or when the battery is low"),
            };
            println!("Shutdown: {when}");
            println!("Network:  {}", if s.network { "other machines may follow it" } else { "this machine only" });
            ExitCode::SUCCESS
        }
        UpsAction::Detect => match ups::detect(&runner) {
            Ok(found) => {
                if cli.json {
                    print_json(&found);
                } else if found.is_empty() {
                    println!("no UPS found");
                }
                for f in found.iter().filter(|_| !cli.json) {
                    println!("{} {} (driver {}, port {}, serial {})", f.vendor, f.product, f.driver, f.port, f.serial);
                }
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
        UpsAction::Configure {
            name, description, driver, port, serial, shutdown, no_shutdown, minutes, low_charge, network, no_network, new_client_password,
        } => {
            let base = match (current, driver) {
                (Some(s), _) => s,
                (None, driver) => {
                    let found = if driver.is_some() { None } else { ups::detect(&runner).ok().and_then(|f| f.into_iter().next()) };
                    let Some(picked) = driver.clone().or_else(|| found.as_ref().map(|f| f.driver.clone())) else {
                        return report_error(cli, "no UPS was found: give its driver with --driver");
                    };
                    ups::Settings {
                        name: "ups".to_owned(),
                        description: String::new(),
                        driver: picked,
                        port: found.map_or_else(|| "auto".to_owned(), |f| f.port),
                        serial: String::new(),
                        shutdown: true,
                        minutes: 0,
                        low_charge: 0,
                        network: false,
                    }
                }
            };
            let or = |given: &Option<String>, now: String| given.clone().unwrap_or(now);
            let wanted = ups::Settings {
                name: or(name, base.name),
                description: or(description, base.description),
                driver: or(driver, base.driver),
                port: or(port, base.port),
                serial: or(serial, base.serial),
                shutdown: switch(*shutdown, *no_shutdown, base.shutdown),
                minutes: minutes.unwrap_or(base.minutes),
                low_charge: low_charge.unwrap_or(base.low_charge),
                network: switch(*network, *no_network, base.network),
            };
            match ups::configure(&runner, &dir, &wanted, *new_client_password) {
                Ok(client) => {
                    if let Some(j) = journal_of(cli) {
                        j.info("ups", &format!("the UPS was configured ({}, command line)", wanted.driver));
                    }
                    print_applied(cli, &format!("UPS {} configured ({})", wanted.name, wanted.driver), None, serde_json::json!({ "client": client }));
                    if let Some(c) = client.filter(|_| !cli.json) {
                        println!("The other machines follow {} with the user {} and the password {} (shown once)", wanted.name, c.user, c.password);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => report_error(cli, &e),
            }
        }
        UpsAction::Test => match ups::test_battery(&dir, ups::SERVER) {
            Ok(()) => done(cli, "ups", "the test of the battery started"),
            Err(e) => report_error(cli, &e),
        },
        UpsAction::Remove => match ups::forget(&runner, &dir) {
            Ok(()) => done(cli, "ups", "the UPS was removed"),
            Err(e) => report_error(cli, &e),
        },
    }
}

fn print_user(u: &NewUser) {
    println!("User:                {}", u.user);
    println!("Authentication:      {} {}", u.auth_protocol, u.auth_passphrase);
    println!("Privacy:             {} {}", u.privacy_protocol, u.privacy_passphrase);
    println!("The passphrases are not shown again.");
}

pub fn snmp(cli: &Cli, action: &SnmpAction) -> ExitCode {
    if let Err(code) = load_config(&cli.config) {
        return code;
    }
    let runner = RealRunner::new();
    let files = crate::snmp::Files::standard();
    let agent = Snmp { runner: &runner, files: &files };
    match action {
        SnmpAction::Status => {
            let s = agent.status();
            if cli.json {
                print_json(&s);
                return ExitCode::SUCCESS;
            }
            let state = match (s.installed, s.enabled, s.active) {
                (false, _, _) => "not installed",
                (true, false, _) => "off",
                (true, true, true) => "on",
                (true, true, false) => "on, but the agent does not run",
            };
            println!("SNMP:      {state}");
            if s.enabled {
                println!("Users:     {}", if s.users.is_empty() { "none".to_owned() } else { s.users.join(", ") });
                println!("v2c:       {}", if s.settings.v2c { s.settings.networks.join(", ") } else { "off".to_owned() });
                for (label, text) in [("Name:     ", &s.settings.name), ("Location: ", &s.settings.location), ("Contact:  ", &s.settings.contact)] {
                    if !text.is_empty() {
                        println!("{label} {text}");
                    }
                }
            }
            ExitCode::SUCCESS
        }
        SnmpAction::Enable { user, name, location, contact, v2c, no_v2c, networks, new_community } => {
            let mut s = agent.status().settings;
            for (given, now) in [(name, &mut s.name), (location, &mut s.location), (contact, &mut s.contact)] {
                if let Some(text) = given {
                    now.clone_from(text);
                }
            }
            s.v2c = switch(*v2c, *no_v2c, s.v2c);
            if !networks.is_empty() {
                s.networks.clone_from(networks);
            } else if s.networks.is_empty() {
                s.networks = crate::lan::local(&RealFs::new());
            }
            match agent.save(&s, user.as_deref(), *new_community) {
                Ok(shown) => {
                    if let Some(j) = journal_of(cli) {
                        j.info("snmp", "the settings of SNMP were changed (command line)");
                    }
                    print_applied(cli, "SNMP is on", None, serde_json::json!({ "user": shown.user, "community": shown.community }));
                    if !cli.json {
                        if let Some(u) = &shown.user {
                            print_user(u);
                        }
                        if let Some(c) = &shown.community {
                            println!("Community (v2c):     {c} (shown once)");
                        }
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => report_error(cli, &e),
            }
        }
        SnmpAction::Disable => match agent.disable() {
            Ok(()) => done(cli, "snmp", "SNMP is off"),
            Err(e) => report_error(cli, &e),
        },
        SnmpAction::NewUser { name } => match agent.new_user(name) {
            Ok(u) => {
                if let Some(j) = journal_of(cli) {
                    j.info("snmp", &format!("the SNMP user {name} was made (command line)"));
                }
                if cli.json {
                    print_json(&u);
                } else {
                    print_user(&u);
                }
                ExitCode::SUCCESS
            }
            Err(e) => report_error(cli, &e),
        },
        SnmpAction::RemoveUser { name } => match agent.remove_user(name) {
            Ok(()) => done(cli, "snmp", &format!("the SNMP user {name} was removed")),
            Err(e) => report_error(cli, &e),
        },
    }
}

pub fn time(cli: &Cli, action: &TimeAction) -> ExitCode {
    if let Err(code) = load_config(&cli.config) {
        return code;
    }
    let runner = RealRunner::new();
    let files = crate::timesync::Files::standard();
    let clock = Clock { runner: &runner, files: &files };
    let change = match action {
        TimeAction::Status => {
            let s = clock.status(crate::lan::local(&RealFs::new()));
            if cli.json {
                print_json(&s);
                return ExitCode::SUCCESS;
            }
            let yes = |v: Option<bool>| v.map_or("unknown", |v| if v { "yes" } else { "no" });
            println!("Time zone:     {}", s.timezone.as_deref().unwrap_or("unknown"));
            println!("Synchronized:  {}", yes(s.synchronized));
            let keeper = match s.keeper {
                Some(crate::timesync::Keeper::Chrony) => "chrony",
                Some(crate::timesync::Keeper::Timesyncd) => "systemd-timesyncd",
                None => "nothing keeps the time",
            };
            println!("Follows NTP:   {} ({keeper})", yes(s.ntp));
            println!("Servers:       {}{}", s.servers.join(", "), if s.servers_chosen { "" } else { " (those of the system)" });
            for x in &s.sources {
                println!("  {} {} (stratum {}){}", if x.selected { "*" } else { " " }, x.address, x.stratum, if x.reachable { "" } else { " does not answer" });
            }
            if let Some(o) = s.offset_seconds {
                println!("Offset:        {:.3} ms", o * 1000.0);
            }
            println!("Gives time to: {}", if s.serve.is_empty() { "nobody".to_owned() } else { s.serve.join(", ") });
            return ExitCode::SUCCESS;
        }
        TimeAction::Timezone { zone: None } => {
            let list = crate::timesync::zones(&files);
            if cli.json {
                print_json(&list);
            } else {
                list.iter().for_each(|z| println!("{z}"));
            }
            return ExitCode::SUCCESS;
        }
        TimeAction::Timezone { zone } => Change { timezone: zone.clone(), ..Change::default() },
        TimeAction::Ntp { state, servers, default_servers, serve, serve_lan, no_serve } => Change {
            timezone: None,
            ntp: state.as_deref().map(|s| s == "on"),
            servers: (*default_servers || !servers.is_empty()).then(|| servers.clone()),
            serve: if *serve_lan {
                Some(crate::lan::local(&RealFs::new()))
            } else {
                (*no_serve || !serve.is_empty()).then(|| serve.clone())
            },
        },
    };
    if change == Change::default() {
        return report_error(cli, "nothing to change: see feroxd time ntp --help");
    }
    match clock.change(&change) {
        Ok(()) => done(cli, "time", "the settings of the clock were changed"),
        Err(e) => report_error(cli, &e),
    }
}
