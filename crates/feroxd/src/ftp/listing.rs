//! The texts of the listings: `LIST` (as `ls -l` writes it), `MLSD` and `MLST` (RFC 3659), and the dates.

use feroxd_core::time::{UtcTime, parse_date};

use super::disk::Shown;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A name on one line: a control character (a file name may hold a line feed) would forge another entry.
#[must_use]
pub fn one_line(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

fn utc(seconds: i64) -> UtcTime {
    UtcTime::from_unix(u64::try_from(seconds).unwrap_or(0))
}

/// `YYYYMMDDHHMMSS`, in UTC.
#[must_use]
pub fn stamp(seconds: i64) -> String {
    let t = utc(seconds);
    format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

/// The seconds since 1970 of `YYYYMMDDHHMMSS` (what follows a dot is left out).
#[must_use]
pub fn read_stamp(text: &str) -> Option<i64> {
    let text = text.split('.').next()?;
    if text.len() != 14 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let days = parse_date(&format!("{}-{}-{}", &text[..4], &text[4..6], &text[6..8]))?;
    let part = |at: usize| text[at..at + 2].parse::<i64>().ok();
    let (h, m, s) = (part(8)?, part(10)?, part(12)?);
    (h < 24 && m < 60 && s < 61).then_some(days * 86_400 + h * 3600 + m * 60 + s)
}

/// The line of `LIST`.
#[must_use]
pub fn long(shown: &Shown, now: i64) -> String {
    let e = &shown.entry;
    let dir = e.kind == "dir";
    let mode = match (dir, shown.writable) {
        (true, true) => "drwxrwxr-x",
        (true, false) => "dr-xr-xr-x",
        (false, true) => "-rw-rw-r--",
        (false, false) => "-r--r--r--",
    };
    let t = utc(e.modified);
    let month = MONTHS
        .get(usize::from(t.month).saturating_sub(1))
        .unwrap_or(&"Jan");
    // as `ls`: the hour for the last six months, else the year
    let when = if e.modified <= now && now - e.modified < 180 * 86_400 {
        format!("{month} {:>2} {:02}:{:02}", t.day, t.hour, t.minute)
    } else {
        format!("{month} {:>2}  {:04}", t.day, t.year)
    };
    format!(
        "{mode} 1 ftp ftp {:>12} {when} {}\r\n",
        e.size,
        one_line(&e.name)
    )
}

/// The facts of `MLSD` and `MLST`, before the name.
#[must_use]
pub fn facts(shown: &Shown) -> String {
    let e = &shown.entry;
    let modify = stamp(e.modified);
    if e.kind == "dir" {
        let perm = match (shown.writable, shown.share) {
            (true, true) => "elcm",
            (true, false) => "elcmpdf",
            (false, _) => "el",
        };
        format!("type=dir;modify={modify};perm={perm};")
    } else {
        let perm = if shown.writable { "radfw" } else { "r" };
        format!("type=file;size={};modify={modify};perm={perm};", e.size)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::files::Entry;

    fn shown(name: &str, kind: &'static str, modified: i64) -> Shown {
        Shown {
            entry: Entry {
                name: name.to_owned(),
                kind,
                size: if kind == "file" { 1234 } else { 0 },
                modified,
                changed: modified,
            },
            writable: true,
            share: false,
        }
    }

    #[test]
    fn dates_go_both_ways() {
        assert_eq!(stamp(1_000_000_000), "20010909014640");
        assert_eq!(read_stamp("20010909014640"), Some(1_000_000_000));
        assert_eq!(read_stamp("20010909014640.123"), Some(1_000_000_000));
        for bad in [
            "",
            "2001",
            "20011309014640",
            "20010909254640",
            "2001090901464é",
        ] {
            assert_eq!(read_stamp(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_name_cannot_forge_a_line() {
        let now = 1_000_000_100;
        let line = long(&shown("a\r\n-rw evil", "file", 1_000_000_000), now);
        assert_eq!(line.matches('\n').count(), 1);
        assert_eq!(
            line,
            "-rw-rw-r-- 1 ftp ftp         1234 Sep  9 01:46 a??-rw evil\r\n"
        );
        assert!(long(&shown("old", "dir", 0), now).contains("Jan  1  1970 old"));
        assert_eq!(
            facts(&shown("a", "file", 1_000_000_000)),
            "type=file;size=1234;modify=20010909014640;perm=radfw;"
        );
    }
}
