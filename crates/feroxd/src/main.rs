//! The Feroxd program: the web interface (`feroxd run`) and the command line that does everything the
//! interface does.

mod api;
mod auth;
mod cli;
mod config;
mod machine;
mod serve;

use std::process::ExitCode;

fn main() -> ExitCode {
    cli::main()
}
