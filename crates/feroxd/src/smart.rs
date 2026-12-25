//! The health of the disks (SMART), read with `smartctl` (package `smartmontools`): the verdict of the disk itself, its
//! temperature and age, the attributes that announce a failure, the self-test log, and starting a self-test.

use feroxd_sys::exec::Runner;
use serde::Serialize;
use serde_json::Value;
use std::time::Duration;

/// Attributes (ATA numbers) whose raw value above zero is a warning: reallocated sectors, reported uncorrectable
/// errors, pending sectors, offline uncorrectable sectors.
const WORRYING: [u64; 4] = [5, 187, 197, 198];
/// A disk this hot is a warning (degrees Celsius).
const TOO_HOT: i64 = 55;

/// One attribute of a disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Attribute {
    pub id: u64,
    pub name: String,
    pub value: u64,
    pub worst: u64,
    pub threshold: u64,
    pub raw: String,
    /// Said by the disk: this attribute is, or was, past its threshold.
    pub failing: bool,
}

/// One self-test of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelfTest {
    pub kind: String,
    pub status: String,
    pub passed: bool,
    pub hours: u64,
}

/// What is known of a disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Report {
    pub device: String,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub bytes: u64,
    /// `None` when the disk has no SMART or does not say.
    pub passed: Option<bool>,
    pub temperature: Option<i64>,
    pub hours: Option<u64>,
    pub attributes: Vec<Attribute>,
    pub tests: Vec<SelfTest>,
    /// What deserves attention, in words.
    pub warnings: Vec<String>,
}

/// Is `name` a whole disk (not a partition) of a kind `smartctl` reads: `sda`, `hdb`, `nvme0n1`?
#[must_use]
pub fn is_disk_name(name: &str) -> bool {
    let sd = name
        .strip_prefix("sd")
        .or_else(|| name.strip_prefix("hd"))
        .is_some_and(|r| !r.is_empty() && r.len() <= 3 && r.bytes().all(|b| b.is_ascii_lowercase()));
    let nvme = name.strip_prefix("nvme").is_some_and(|r| {
        r.split_once('n').is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
        })
    });
    sd || nvme
}

fn text(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// What `smartctl -j -a` said, as a report.
///
/// # Errors
/// If it is not what `smartctl` writes.
pub fn parse(device: &str, json: &str) -> Result<Report, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("smartctl: {e}"))?;
    if let Some(messages) = v.pointer("/smartctl/messages").and_then(Value::as_array)
        && v.get("model_name").is_none()
        && v.get("smart_status").is_none()
    {
        let first = messages
            .iter()
            .find_map(|m| m.get("string").and_then(Value::as_str))
            .unwrap_or("the disk does not answer");
        return Err(first.to_owned());
    }
    let attributes: Vec<Attribute> = v
        .pointer("/ata_smart_attributes/table")
        .and_then(Value::as_array)
        .map(|t| {
            t.iter()
                .map(|a| Attribute {
                    id: a.get("id").and_then(Value::as_u64).unwrap_or(0),
                    name: text(a, "name"),
                    value: a.get("value").and_then(Value::as_u64).unwrap_or(0),
                    worst: a.get("worst").and_then(Value::as_u64).unwrap_or(0),
                    threshold: a.get("thresh").and_then(Value::as_u64).unwrap_or(0),
                    raw: a
                        .pointer("/raw/string")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                    failing: !text(a, "when_failed").is_empty(),
                })
                .collect()
        })
        .unwrap_or_default();
    let tests: Vec<SelfTest> = v
        .pointer("/ata_smart_self_test_log/standard/table")
        .and_then(Value::as_array)
        .map(|t| {
            t.iter()
                .take(10)
                .map(|e| SelfTest {
                    kind: e.pointer("/type/string").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    status: e.pointer("/status/string").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    passed: e.pointer("/status/passed").and_then(Value::as_bool).unwrap_or(false),
                    hours: e.pointer("/lifetime_hours").and_then(Value::as_u64).unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    let passed = v.pointer("/smart_status/passed").and_then(Value::as_bool);
    let temperature = v.pointer("/temperature/current").and_then(Value::as_i64);
    let mut warnings = Vec::new();
    if passed == Some(false) {
        warnings.push("the disk says it is failing".to_owned());
    }
    for a in &attributes {
        if a.failing {
            warnings.push(format!("{} is past its threshold", a.name));
        } else if WORRYING.contains(&a.id) && !a.raw.starts_with('0') && !a.raw.is_empty() {
            warnings.push(format!("{}: {}", a.name, a.raw));
        }
    }
    if temperature.is_some_and(|t| t >= TOO_HOT) {
        warnings.push(format!("the disk is hot: {} °C", temperature.unwrap_or(0)));
    }
    if tests.first().is_some_and(|t| !t.passed && !t.status.to_lowercase().contains("progress")) {
        warnings.push("the last self-test did not pass".to_owned());
    }
    Ok(Report {
        device: device.to_owned(),
        model: text(&v, "model_name"),
        serial: text(&v, "serial_number"),
        firmware: text(&v, "firmware_version"),
        bytes: v.pointer("/user_capacity/bytes").and_then(Value::as_u64).unwrap_or(0),
        passed,
        temperature,
        hours: v.pointer("/power_on_time/hours").and_then(Value::as_u64),
        attributes,
        tests,
        warnings,
    })
}

/// Reads a disk.
///
/// # Errors
/// If the name is not a disk, `smartctl` is missing, or the disk gives nothing.
pub fn read(runner: &dyn Runner, device: &str) -> Result<Report, String> {
    if !is_disk_name(device) {
        return Err(format!("{device} is not a disk"));
    }
    let out = runner
        .run(
            "smartctl",
            &["-j", "-a", &format!("/dev/{device}")],
            Duration::from_secs(40),
        )
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "smartctl is not installed (package smartmontools)".to_owned()
            } else {
                format!("smartctl: {e}")
            }
        })?;
    // the exit status is a set of bits (a failing disk sets some): what counts is what it wrote
    parse(device, &out.stdout)
}

/// Starts a self-test (`short`: a couple of minutes, `long`: hours) that the disk runs by itself.
///
/// # Errors
/// If the name is not a disk, the kind is unknown, or the disk refuses.
pub fn start_test(runner: &dyn Runner, device: &str, kind: &str) -> Result<(), String> {
    if !is_disk_name(device) {
        return Err(format!("{device} is not a disk"));
    }
    if !["short", "long"].contains(&kind) {
        return Err("a self-test is short or long".to_owned());
    }
    let out = runner
        .run(
            "smartctl",
            &["-t", kind, &format!("/dev/{device}")],
            Duration::from_secs(30),
        )
        .map_err(|e| format!("smartctl: {e}"))?;
    if out.code == Some(0) {
        Ok(())
    } else {
        Err(out
            .stdout
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("the disk refused the test")
            .trim()
            .to_owned())
    }
}

/// The whole disks of the machine that SMART can be read from.
#[must_use]
pub fn disks_present() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_disk_name(n))
        .collect();
    names.sort();
    names
}

/// Reads the health of `disks` and tells (with `send`, called with a title and a text) the ones whose warnings are not
/// what was told last time. What was told is kept in `state_dir`, so a problem is said once, and again if it changes.
/// Returns the disks that were told about.
pub fn check_and_tell(
    runner: &dyn Runner,
    state_dir: &std::path::Path,
    disks: &[String],
    send: &mut dyn FnMut(&str, &str),
) -> Vec<String> {
    // two checks at once would tell the same thing twice
    static CHECKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one_at_a_time = CHECKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let file = state_dir.join("smart-alerts");
    let mut known: std::collections::BTreeMap<String, String> = std::fs::read_to_string(&file)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(d, w)| (d.to_owned(), w.to_owned()))
        .collect();
    let mut told = Vec::new();
    for disk in disks {
        let Ok(report) = read(runner, disk) else { continue };
        let now = report.warnings.join(" | ").replace(['\t', '\n'], " ");
        if known.get(disk).map_or("", String::as_str) == now {
            continue;
        }
        if now.is_empty() {
            known.remove(disk);
        } else {
            send(&format!("Disk {disk} ({}) needs attention", report.model), &now);
            known.insert(disk.clone(), now);
            told.push(disk.clone());
        }
    }
    let text: String = known.iter().map(|(d, w)| format!("{d}\t{w}\n")).collect();
    let _ = crate::fsutil::write_private(&file, &text);
    told
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_problem_is_told_once_and_again_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let hot = r#"{"model_name":"M","smart_status":{"passed":false}}"#;
        let fine = r#"{"model_name":"M","smart_status":{"passed":true}}"#;
        let disks = vec!["sda".to_owned()];
        let mut sent = Vec::new();
        let mut tell = |t: &str, _: &str| sent.push(t.to_owned());
        let bad = feroxd_sys::exec::fake::FakeRunner::new().on("smartctl", 0, hot, "");
        assert_eq!(check_and_tell(&bad, dir.path(), &disks, &mut tell), ["sda"]);
        assert!(check_and_tell(&bad, dir.path(), &disks, &mut tell).is_empty());
        let good = feroxd_sys::exec::fake::FakeRunner::new().on("smartctl", 0, fine, "");
        assert!(check_and_tell(&good, dir.path(), &disks, &mut tell).is_empty());
        assert_eq!(check_and_tell(&bad, dir.path(), &disks, &mut tell), ["sda"]);
        assert_eq!(sent.len(), 2);
    }

    const GOOD: &str = r#"{"model_name":"SAMSUNG HD502HJ","serial_number":"S2","firmware_version":"1AJ","user_capacity":{"bytes":500107862016},
      "smart_status":{"passed":true},"temperature":{"current":28},"power_on_time":{"hours":16896},
      "ata_smart_attributes":{"table":[
        {"id":1,"name":"Raw_Read_Error_Rate","value":100,"worst":100,"thresh":51,"when_failed":"","raw":{"string":"0"}},
        {"id":5,"name":"Reallocated_Sector_Ct","value":100,"worst":100,"thresh":10,"when_failed":"","raw":{"string":"0"}}]},
      "ata_smart_self_test_log":{"standard":{"table":[{"type":{"string":"Short offline"},"status":{"string":"Completed without error","passed":true},"lifetime_hours":100}]}}}"#;

    #[test]
    fn a_healthy_disk_has_no_warning() {
        let r = parse("sda", GOOD).unwrap();
        assert_eq!((r.model.as_str(), r.passed, r.temperature, r.hours), ("SAMSUNG HD502HJ", Some(true), Some(28), Some(16896)));
        assert_eq!(r.attributes.len(), 2);
        assert!(r.tests[0].passed);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
    }

    #[test]
    fn what_announces_a_failure_is_said() {
        let bad = GOOD
            .replace("\"passed\":true},\"temperature\":{\"current\":28}", "\"passed\":false},\"temperature\":{\"current\":60}")
            .replace("\"thresh\":10,\"when_failed\":\"\",\"raw\":{\"string\":\"0\"}", "\"thresh\":10,\"when_failed\":\"\",\"raw\":{\"string\":\"12\"}");
        let r = parse("sda", &bad).unwrap();
        let said = r.warnings.join(" | ");
        assert!(said.contains("failing") && said.contains("hot") && said.contains("Reallocated_Sector_Ct: 12"), "{said}");
    }

    #[test]
    fn a_disk_that_does_not_answer_is_an_error_with_the_reason() {
        let e = parse("sdb", r#"{"smartctl":{"messages":[{"string":"Unable to detect device type","severity":"error"}]}}"#).unwrap_err();
        assert!(e.contains("Unable"));
        assert!(parse("sdb", "not json").is_err());
    }

    #[test]
    fn only_whole_disks_are_read() {
        for ok in ["sda", "sdb", "hda", "nvme0n1", "sdaa"] {
            assert!(is_disk_name(ok), "{ok}");
        }
        for no in ["sda1", "md0", "../sda", "sd", "nvme0n1p1", "nvme0", "loop0", "sda;ls", ""] {
            assert!(!is_disk_name(no), "{no}");
        }
    }
}
