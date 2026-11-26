//! Version gating of the external tools Feroxd relies on (Samba, smartctl, mdadm, mke2fs...).
//!
//! A tool version is never trusted blindly. Each tool has a table of the versions that were tested.
//! Anything outside the table is reported, and the part of Feroxd that depends on that tool refuses to
//! act instead of guessing:
//!
//! * a tested version works normally;
//! * a newer version of a tested major only allows reading, or an action the user confirms;
//! * an unknown major, or a version that cannot be read, disables that tool's functions.

use std::cmp::Ordering;
use std::fmt;

/// A tool version: `major.minor.patch`. Missing parts count as zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Version {
    /// Major number: a change here may break formats or commands.
    pub major: u32,
    /// Minor number.
    pub minor: u32,
    /// Patch number.
    pub patch: u32,
}

impl Version {
    /// Builds a version from its three parts.
    #[must_use]
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Extracts the first version number found in a text such as
    /// `smartctl 7.4 2023-08-01 r5530` or `mdadm - v4.2 - 2021-12-30`.
    ///
    /// A version is two or three numbers separated by dots, not glued to other digits or dots.
    /// Suffixes (`4.17.12+dfsg-0+deb12u4`, `7.4-rc1`) are ignored. Returns `None` when no version is found.
    #[must_use]
    pub fn find_in(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() && (i == 0 || !is_version_char(bytes[i - 1])) {
                let mut j = i;
                while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'.') {
                    j += 1;
                }
                if let Some(v) = Self::parse_exact(text.get(i..j)?.trim_end_matches('.')) {
                    return Some(v);
                }
                i = j;
            } else {
                i += 1;
            }
        }
        None
    }

    /// Parses `X.Y` or `X.Y.Z` exactly (nothing else in the string).
    #[must_use]
    pub fn parse_exact(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = match parts.next() {
            Some(p) => p.parse().ok()?,
            None => 0,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self::new(major, minor, patch))
    }
}

fn is_version_char(b: u8) -> bool {
    b.is_ascii_digit() || b == b'.'
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A range of tested versions of one major number, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TestedRange {
    /// Oldest tested version.
    pub from: Version,
    /// Newest tested version.
    pub to: Version,
}

impl TestedRange {
    /// Builds a range. `from` and `to` must share the same major number.
    #[must_use]
    pub const fn new(from: Version, to: Version) -> Self {
        Self { from, to }
    }
}

/// What Feroxd may do with a tool, given its version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    /// Tested: every function is allowed.
    Full,
    /// Same major as a tested version but newer than any tested minor: read-only, or confirmed actions.
    Cautious,
    /// Older than anything tested, or a major that is not tested: the tool's functions are refused.
    Refused,
    /// The version could not be determined: the tool's functions are refused.
    Unknown,
}

impl Support {
    /// May Feroxd read state through this tool?
    #[must_use]
    pub fn allows_reading(self) -> bool {
        matches!(self, Self::Full | Self::Cautious)
    }

    /// May Feroxd change anything through this tool without asking?
    #[must_use]
    pub fn allows_changes(self) -> bool {
        matches!(self, Self::Full)
    }

    /// May Feroxd change something through this tool after an explicit confirmation by the user?
    #[must_use]
    pub fn allows_confirmed_changes(self) -> bool {
        matches!(self, Self::Full | Self::Cautious)
    }
}

/// The tested versions of one tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPolicy {
    /// Name shown to the user (`smartctl`).
    pub name: &'static str,
    /// Tested ranges, at most one per major number.
    pub tested: Vec<TestedRange>,
}

impl ToolPolicy {
    /// Creates the policy of a tool.
    #[must_use]
    pub fn new(name: &'static str, tested: Vec<TestedRange>) -> Self {
        Self { name, tested }
    }

    /// Decides what is allowed for a detected version (`None` = could not be detected).
    #[must_use]
    pub fn check(&self, detected: Option<Version>) -> Support {
        let Some(v) = detected else {
            return Support::Unknown;
        };
        let Some(range) = self.tested.iter().find(|r| r.from.major == v.major) else {
            return Support::Refused;
        };
        if v < range.from {
            Support::Refused
        } else if v <= range.to {
            Support::Full
        } else {
            Support::Cautious
        }
    }

    /// A sentence for the user and the journal explaining the decision.
    #[must_use]
    pub fn explain(&self, detected: Option<Version>) -> String {
        let tested = self
            .tested
            .iter()
            .map(|r| format!("{} to {}", r.from, r.to))
            .collect::<Vec<_>>()
            .join(", ");
        match (self.check(detected), detected) {
            (Support::Full, Some(v)) => format!("{} {v} is a tested version.", self.name),
            (Support::Cautious, Some(v)) => format!(
                "{} {v} is newer than the tested versions ({tested}): reading only, changes need confirmation.",
                self.name
            ),
            (Support::Refused, Some(v)) => format!(
                "{} {v} is not supported (tested: {tested}): its functions are disabled.",
                self.name
            ),
            _ => format!(
                "The version of {} could not be determined (tested: {tested}): its functions are disabled.",
                self.name
            ),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn v(a: u32, b: u32, c: u32) -> Version {
        Version::new(a, b, c)
    }

    fn samba() -> ToolPolicy {
        ToolPolicy::new("samba", vec![TestedRange::new(v(4, 17, 0), v(4, 22, 99))])
    }

    #[test]
    fn finds_versions_in_real_tool_banners() {
        assert_eq!(
            Version::find_in("smartctl 7.4 2023-08-01 r5530 [arm-linux-6.1.0] (local build)"),
            Some(v(7, 4, 0))
        );
        assert_eq!(
            Version::find_in("mdadm - v4.2 - 2021-12-30"),
            Some(v(4, 2, 0))
        );
        assert_eq!(
            Version::find_in("Version 4.17.12-Debian"),
            Some(v(4, 17, 12))
        );
        assert_eq!(
            Version::find_in("mke2fs 1.47.2 (1-Jan-2025)"),
            Some(v(1, 47, 2))
        );
        assert_eq!(
            Version::find_in("mdadm - v2.6.3 - 20th August 2007"),
            Some(v(2, 6, 3))
        );
    }

    #[test]
    fn rejects_text_without_a_version() {
        assert_eq!(Version::find_in(""), None);
        assert_eq!(Version::find_in("command not found"), None);
        assert_eq!(Version::find_in("build 7 of 12"), None);
        assert_eq!(Version::find_in("1.2.3.4"), None);
    }

    #[test]
    fn ordering_is_numeric_not_textual() {
        assert!(v(4, 9, 0) < v(4, 17, 0));
        assert!(v(4, 17, 12) < v(5, 0, 0));
        assert!(v(1, 47, 2) > v(1, 9, 9));
    }

    #[test]
    fn tested_versions_are_fully_supported() {
        let p = samba();
        assert_eq!(p.check(Some(v(4, 17, 12))), Support::Full);
        assert_eq!(p.check(Some(v(4, 17, 0))), Support::Full);
        assert_eq!(p.check(Some(v(4, 22, 11))), Support::Full);
    }

    #[test]
    fn a_newer_minor_of_a_tested_major_is_cautious() {
        let s = samba().check(Some(v(4, 23, 0)));
        assert_eq!(s, Support::Cautious);
        assert!(s.allows_reading());
        assert!(!s.allows_changes());
        assert!(s.allows_confirmed_changes());
    }

    #[test]
    fn an_unknown_major_is_refused() {
        // The case discussed with the user: a tool jumps to a major Feroxd cannot speak.
        let s = samba().check(Some(v(5, 0, 0)));
        assert_eq!(s, Support::Refused);
        assert!(!s.allows_reading() && !s.allows_changes() && !s.allows_confirmed_changes());
        assert_eq!(samba().check(Some(v(3, 6, 25))), Support::Refused);
    }

    #[test]
    fn older_than_tested_is_refused() {
        assert_eq!(samba().check(Some(v(4, 9, 0))), Support::Refused);
    }

    #[test]
    fn an_undetected_version_is_never_trusted() {
        let s = samba().check(None);
        assert_eq!(s, Support::Unknown);
        assert!(!s.allows_reading());
    }

    #[test]
    fn several_majors_can_be_tested() {
        let p = ToolPolicy::new(
            "smartctl",
            vec![
                TestedRange::new(v(7, 2, 0), v(7, 5, 0)),
                TestedRange::new(v(8, 0, 0), v(8, 0, 0)),
            ],
        );
        assert_eq!(p.check(Some(v(7, 4, 0))), Support::Full);
        assert_eq!(p.check(Some(v(8, 0, 0))), Support::Full);
        assert_eq!(p.check(Some(v(8, 1, 0))), Support::Cautious);
        assert_eq!(p.check(Some(v(9, 0, 0))), Support::Refused);
    }

    #[test]
    fn explanations_name_the_tool_and_the_decision() {
        let p = samba();
        assert!(p.explain(Some(v(5, 0, 0))).contains("not supported"));
        assert!(p.explain(None).contains("could not be determined"));
        assert!(p.explain(Some(v(4, 17, 12))).contains("tested version"));
        assert!(p.explain(Some(v(4, 30, 0))).contains("confirmation"));
    }
}
