//! The fan of a machine whose fan the kernel cannot drive (the QNAP TS-219 and its kin): a microcontroller sets the
//! speed, and `qcontrold` tells it what to do from the temperature. Feroxd does not take the serial line from it (one
//! program must own it); it checks that the regulator is there, shows what it set, and puts it back if it stopped.

use feroxd_sys::exec::Runner;
use feroxd_sys::source::Source;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The program that regulates the fan.
const REGULATOR: &str = "qcontrol";
/// The service that runs it.
const SERVICE: &str = "qcontrold";

/// What the regulator is doing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Regulation {
    /// Is the regulator running?
    pub running: bool,
    /// The speed it set last (`silence`, `low`, `medium`, `high`, `full`, `stop`), when it said.
    pub level: Option<String>,
    /// The temperature of the board it regulates on, in degrees, when it said.
    pub temperature: Option<i32>,
}

/// Does this machine have a fan that only a regulator can drive? (The tree of devices names the QNAP boards.)
#[must_use]
pub fn needs_regulator(src: &(impl Source + ?Sized)) -> bool {
    src.read("/proc/device-tree/model")
        .is_ok_and(|m| m.to_ascii_uppercase().contains("QNAP"))
}

/// Is the regulator a running process?
#[must_use]
pub fn is_running(src: &(impl Source + ?Sized)) -> bool {
    src.list("/proc").unwrap_or_default().iter().any(|pid| {
        pid.bytes().all(|b| b.is_ascii_digit())
            && src
                .read(&format!("/proc/{pid}/comm"))
                .is_ok_and(|c| c.trim() == REGULATOR)
    })
}

/// The last speed and temperature in what the regulator wrote (`ts219: temperature 31 setting fan to "low"` and
/// `ts219: temperature 33`).
#[must_use]
pub fn parse_log(text: &str) -> (Option<String>, Option<i32>) {
    let (mut level, mut temperature) = (None, None);
    for line in text.lines() {
        let Some((_, rest)) = line.split_once("temperature ") else {
            continue;
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(t) = digits.parse() {
            temperature = Some(t);
        }
        if let Some((_, set)) = rest.split_once("setting fan to \"") {
            level = set.split('"').next().map(str::to_owned);
        }
    }
    (level, temperature)
}

/// What the regulator does now; `None` on a machine that has no such fan. The log is read at most every half minute
/// (starting a program costs a second on a small processor).
pub fn regulation(src: &(impl Source + ?Sized), runner: &dyn Runner) -> Option<Regulation> {
    if !needs_regulator(src) {
        return None;
    }
    static KEPT: Mutex<Option<(Instant, Regulation)>> = Mutex::new(None);
    let mut kept = KEPT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((at, r)) = kept.as_ref()
        && at.elapsed() < Duration::from_secs(30)
        && r.running == is_running(src)
    {
        return Some(r.clone());
    }
    let running = is_running(src);
    let (level, temperature) = if running {
        runner
            .run(
                "journalctl",
                &["-u", SERVICE, "-n", "300", "-o", "cat", "--no-pager"],
                Duration::from_secs(10),
            )
            .map_or((None, None), |o| parse_log(&o.stdout))
    } else {
        (None, None)
    };
    let r = Regulation {
        running,
        level,
        temperature,
    };
    *kept = Some((Instant::now(), r.clone()));
    Some(r)
}

/// Checks the regulator; when it is gone, says so and starts it again. Returns what to tell, when something changed.
pub fn watch(
    src: &(impl Source + ?Sized),
    runner: &dyn Runner,
    was_down: &mut bool,
) -> Option<String> {
    if !needs_regulator(src) {
        return None;
    }
    if is_running(src) {
        return std::mem::take(was_down).then(|| "the fan regulator runs again".to_owned());
    }
    let first = !*was_down;
    *was_down = true;
    let restarted = runner
        .run("systemctl", &["restart", SERVICE], Duration::from_secs(20))
        .is_ok_and(|o| o.success());
    if restarted && is_running(src) {
        *was_down = false;
        return Some(format!(
            "the fan regulator ({SERVICE}) had stopped: it was started again"
        ));
    }
    first.then(|| {
        format!(
            "nothing regulates the fan: {SERVICE} is not running and could not be started, the fan stays at the speed it had"
        )
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;
    use feroxd_sys::source::FakeFs;

    #[test]
    fn the_log_gives_the_last_speed_and_temperature() {
        let log = "ts219: temperature 31\nts219: temperature 31 setting fan to \"high\"\nts219: temperature 31 setting fan to \"silence\"\nts219: temperature 34\n";
        assert_eq!(parse_log(log), (Some("silence".to_owned()), Some(34)));
        assert_eq!(parse_log("nothing"), (None, None));
    }

    #[test]
    fn only_a_qnap_board_needs_a_regulator_and_it_is_found_among_the_processes() {
        let other = FakeFs::new().with("/proc/device-tree/model", "Some board\0");
        assert!(!needs_regulator(&other));
        assert!(regulation(&other, &FakeRunner::new()).is_none());
        let qnap = FakeFs::new()
            .with("/proc/device-tree/model", "QNAP TS219 family\0")
            .with("/proc/1/comm", "systemd\n")
            .with("/proc/452/comm", "qcontrol\n");
        assert!(needs_regulator(&qnap));
        assert!(is_running(&qnap));
        let without = FakeFs::new()
            .with("/proc/device-tree/model", "QNAP TS219 family\0")
            .with("/proc/1/comm", "systemd\n");
        assert!(!is_running(&without));
    }

    #[test]
    fn a_stopped_regulator_is_started_again_and_said_once() {
        let qnap = FakeFs::new()
            .with("/proc/device-tree/model", "QNAP TS219 family\0")
            .with("/proc/1/comm", "systemd\n");
        let refuses = FakeRunner::new().on("systemctl", 1, "", "failed");
        let mut down = false;
        let first = watch(&qnap, &refuses, &mut down).unwrap();
        assert!(first.contains("nothing regulates the fan"), "{first}");
        assert!(down);
        assert!(watch(&qnap, &refuses, &mut down).is_none(), "said once");
        let back = qnap.clone().with("/proc/452/comm", "qcontrol\n");
        assert!(
            watch(&back, &refuses, &mut down)
                .unwrap()
                .contains("runs again")
        );
        assert!(!down);
    }
}
