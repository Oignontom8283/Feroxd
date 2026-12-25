//! A block of a configuration file that belongs to Feroxd, between two marks. What is outside the marks stays as it
//! is, except the lines that would contradict the block: they are turned into comments that start with [`MUTED`], and
//! given back when the block goes.

const BEGIN: &str = "# BEGIN feroxd (managed by Feroxd: changes made between the marks are lost)";
const END: &str = "# END feroxd";
const MUTED: &str = "#feroxd# ";

/// What the block of this file holds, if it has one.
#[must_use]
pub fn read(text: &str) -> Option<String> {
    let mut out = String::new();
    let mut inside = false;
    let mut found = false;
    for line in text.lines() {
        if line.trim_end() == BEGIN {
            inside = true;
            found = true;
        } else if inside && line.trim_end() == END {
            inside = false;
        } else if inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    found.then_some(out)
}

/// The file as it is without Feroxd: no block, and the lines it had turned off are back.
#[must_use]
pub fn without(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim_end() == BEGIN {
            inside = true;
        } else if inside && line.trim_end() == END {
            inside = false;
        } else if !inside {
            out.push_str(line.strip_prefix(MUTED).unwrap_or(line));
            out.push('\n');
        }
    }
    out
}

/// The file with `body` as its block, at the end (an empty one removes the block). The lines outside that `mute`
/// chooses are turned off for as long as the block is there.
#[must_use]
pub fn merge(text: &str, body: &str, mute: &dyn Fn(&str) -> bool) -> String {
    let plain = without(text);
    if body.is_empty() {
        return plain;
    }
    let mut out = String::new();
    for line in plain.lines() {
        if mute(line) {
            out.push_str(MUTED);
        }
        out.push_str(line);
        out.push('\n');
    }
    format!("{out}{BEGIN}\n{body}{END}\n")
}

/// The first word of a line of configuration, in lower case (empty for a comment or an empty line).
#[must_use]
pub fn directive(line: &str) -> String {
    let word = line.split_whitespace().next().unwrap_or("");
    if word.starts_with('#') { String::new() } else { word.to_ascii_lowercase() }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_block_comes_and_goes_and_the_file_is_given_back() {
        let original = "# mine\nserver a\nlog x\n";
        let mute = |l: &str| directive(l) == "server";
        let one = merge(original, "server b\n", &mute);
        assert!(one.contains("#feroxd# server a\n") && one.contains("\nlog x\n"), "{one}");
        assert_eq!(read(&one).unwrap(), "server b\n");
        let two = merge(&one, "server c\n", &mute);
        assert_eq!(two.matches(BEGIN).count(), 1);
        assert_eq!(two.matches(MUTED).count(), 1, "{two}");
        assert_eq!(merge(&two, "", &mute), original);
        assert_eq!(read(original), None);
    }

    #[test]
    fn a_comment_has_no_directive() {
        assert_eq!(directive("  # server x"), "");
        assert_eq!(directive("\tAgentAddress udp:161"), "agentaddress");
        assert_eq!(directive(""), "");
    }
}
