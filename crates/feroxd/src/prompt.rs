//! Asking for a password on the command line: not shown while it is typed, and asked twice at a terminal. In a
//! script (standard input is not a terminal) it is one line read as it comes.

use std::io::{BufRead, IsTerminal};

/// One line read on the standard input, without its line end.
fn read_line() -> Result<String, String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("cannot read the password: {e}"))?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// Reads one line with what is typed hidden.
#[cfg(unix)]
fn read_hidden(prompt: &str) -> Result<String, String> {
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
    let stdin = std::io::stdin();
    eprint!("{prompt}");
    let original = tcgetattr(&stdin).map_err(|e| format!("cannot read the terminal: {e}"))?;
    let mut silent = original.clone();
    silent.local_modes.remove(LocalModes::ECHO);
    tcsetattr(&stdin, OptionalActions::Flush, &silent)
        .map_err(|e| format!("cannot hide what is typed: {e}"))?;
    let line = read_line();
    // whatever happened, the terminal gets its echo back
    let _ = tcsetattr(&stdin, OptionalActions::Flush, &original);
    eprintln!();
    line
}

#[cfg(not(unix))]
fn read_hidden(prompt: &str) -> Result<String, String> {
    eprint!("{prompt}");
    read_line()
}

/// Asks for a new password.
///
/// # Errors
/// If it cannot be read, or the two entries at a terminal differ.
pub fn new_password(prompt: &str) -> Result<String, String> {
    if !std::io::stdin().is_terminal() {
        return read_line();
    }
    let first = read_hidden(prompt)?;
    let second = read_hidden("Repeat the password: ")?;
    if first == second {
        Ok(first)
    } else {
        Err("the two passwords are not the same".to_owned())
    }
}
