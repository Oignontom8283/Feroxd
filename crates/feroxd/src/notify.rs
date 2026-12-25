//! Messages about what went wrong (a backup that failed, a disk that reports a problem), sent to an ntfy topic or a
//! web hook with `curl`.

use feroxd_sys::exec::Runner;
use std::time::Duration;

/// Checks the two settings.
///
/// # Errors
/// What is wrong with them, in words.
pub fn check(url: &str, format: &str) -> Result<(), String> {
    if !matches!(format, "ntfy" | "json") {
        return Err("notify_format must be \"ntfy\" or \"json\"".to_owned());
    }
    let web = url.starts_with("http://") || url.starts_with("https://");
    if !url.is_empty() && (!web || url.chars().any(|c| c.is_control() || c.is_whitespace())) {
        return Err("notify_url must be an http:// or https:// address".to_owned());
    }
    Ok(())
}

fn json_text(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Sends a message. Nothing is done when no address is set.
///
/// # Errors
/// If `curl` is missing or the address does not answer well.
pub fn send(runner: &dyn Runner, url: &str, format: &str, title: &str, text: &str) -> Result<(), String> {
    if url.is_empty() {
        return Ok(());
    }
    check(url, format)?;
    let title: String = title.chars().filter(|c| !c.is_control()).collect();
    let (header, body) = if format == "json" {
        (
            "Content-Type: application/json".to_owned(),
            format!(
                "{{\"title\":{},\"text\":{},\"message\":{}}}",
                json_text(&title),
                json_text(text),
                json_text(&format!("{title}: {text}"))
            ),
        )
    } else {
        (format!("Title: {title}"), text.to_owned())
    };
    let out = runner
        .run(
            "curl",
            &[
                "-sS", "-f", "--max-time", "15", "--proto", "=http,https", "--proto-redir", "=http,https", "-H", &header, "-d",
                &body, "--", url,
            ],
            Duration::from_secs(20),
        )
        .map_err(|e| format!("curl: {e}"))?;
    if out.code == Some(0) {
        Ok(())
    } else {
        Err(format!("the notification was not sent: {}", out.stderr.trim()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use feroxd_sys::exec::fake::FakeRunner;

    #[test]
    fn only_web_addresses_are_accepted() {
        assert!(check("", "ntfy").is_ok());
        assert!(check("https://ntfy.sh/topic", "json").is_ok());
        assert!(check("file:///etc/passwd", "ntfy").is_err());
        assert!(check("https://a b", "ntfy").is_err());
        assert!(check("https://a", "xml").is_err());
    }

    #[test]
    fn a_message_is_sent_with_curl() {
        let runner = FakeRunner::new().on("curl", 0, "", "");
        send(&runner, "https://ntfy.sh/t", "json", "Backup \"docs\"", "failed\nbadly").unwrap();
        let call = runner.calls().join(" ");
        assert!(call.contains("application/json") && call.contains("\\\"docs\\\"") && call.contains("failed\\nbadly"), "{call}");
        assert!(send(&runner, "", "ntfy", "t", "x").is_ok());
        let failing = FakeRunner::new().on("curl", 22, "", "HTTP 404");
        assert!(send(&failing, "https://x/y", "ntfy", "t", "x").is_err());
    }
}
