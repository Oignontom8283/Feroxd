//! The little XML that the protocol needs: texts escaped on the way out, and a reader for the short lists that clients
//! send (objects to delete, parts to put together).

/// Escapes a text for an element. What XML cannot carry (control characters) is written as a reference, which the
/// clients read.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if (c as u32) < 0x20 => out.push_str(&format!("&#x{:X};", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// `<name>text</name>`, the text escaped.
#[must_use]
pub fn tag(name: &str, text: &str) -> String {
    format!("<{name}>{}</{name}>", escape(text))
}

/// The deepest an element may be.
const MAX_DEPTH: usize = 16;

/// Told of each element that ends: the names from the root to it, and its text.
pub type Ended<'a> = &'a mut dyn FnMut(&[&str], &str) -> Result<(), String>;

/// Reads a document and calls `ended` when an element ends, with the names from the root to it (without their
/// prefixes) and the text right inside it. Declarations, comments and attributes are skipped; a document type is
/// refused (no entity is ever defined).
///
/// # Errors
/// If it is not well formed, or `ended` refuses.
pub fn read(text: &str, ended: Ended<'_>) -> Result<(), String> {
    let mut stack: Vec<&str> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    let mut rest = text.trim_start_matches('\u{feff}');
    let mut seen_root = false;
    while !rest.is_empty() {
        let Some(at) = rest.find('<') else {
            if stack.is_empty() && rest.trim().is_empty() {
                break;
            }
            return Err("text outside of the elements".to_owned());
        };
        if at > 0 {
            match texts.last_mut() {
                Some(t) => unescape(&rest[..at], t)?,
                None if rest[..at].trim().is_empty() => {}
                None => return Err("text outside of the elements".to_owned()),
            }
        }
        rest = &rest[at..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = &r[r.find("-->").ok_or("a comment does not end")? + 3..];
        } else if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let end = r.find("]]>").ok_or("a CDATA section does not end")?;
            texts
                .last_mut()
                .ok_or("text outside of the elements")?
                .push_str(&r[..end]);
            rest = &r[end + 3..];
        } else if let Some(r) = rest.strip_prefix("<?") {
            rest = &r[r.find("?>").ok_or("a declaration does not end")? + 2..];
        } else if rest.starts_with("<!") {
            return Err("a document type is not accepted".to_owned());
        } else if let Some(r) = rest.strip_prefix("</") {
            let end = r.find('>').ok_or("an element does not end")?;
            if stack.last().copied() != Some(local(r[..end].trim())) {
                return Err("an element is closed that was not open".to_owned());
            }
            let inner = texts.pop().unwrap_or_default();
            ended(&stack, &inner)?;
            stack.pop();
            rest = &r[end + 1..];
        } else {
            let end = tag_end(rest).ok_or("an element does not end")?;
            let inside = &rest[1..end];
            let (inside, alone) = match inside.strip_suffix('/') {
                Some(i) => (i, true),
                None => (inside, false),
            };
            let name = local(inside.split_whitespace().next().unwrap_or(""));
            if name.is_empty() || stack.len() >= MAX_DEPTH || (stack.is_empty() && seen_root) {
                return Err("not a document of this protocol".to_owned());
            }
            seen_root = true;
            stack.push(name);
            if alone {
                ended(&stack, "")?;
                stack.pop();
            } else {
                texts.push(String::new());
            }
            rest = &rest[end + 1..];
        }
    }
    if !stack.is_empty() || !seen_root {
        return Err("the document is cut".to_owned());
    }
    Ok(())
}

/// Where the `>` of an opening tag is (one inside a quoted attribute does not count).
fn tag_end(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, b) in text.bytes().enumerate() {
        match (quote, b) {
            (None, b'>') => return Some(i),
            (None, b'"' | b'\'') => quote = Some(b),
            (Some(q), b) if q == b => quote = None,
            _ => {}
        }
    }
    None
}

/// A name without its prefix.
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

fn unescape(text: &str, out: &mut String) -> Result<(), String> {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let end = rest.find(';').ok_or("a reference does not end")?;
        let c = match &rest[..end] {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            other => other
                .strip_prefix('#')
                .and_then(|n| match n.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => n.parse().ok(),
                })
                .and_then(char::from_u32)
                .ok_or("an unknown reference")?,
        };
        out.push(c);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn all(text: &str) -> Result<Vec<(String, String)>, String> {
        let mut out = Vec::new();
        read(text, &mut |path, text| {
            out.push((path.join("/"), text.to_owned()));
            Ok(())
        })?;
        Ok(out)
    }

    #[test]
    fn a_list_is_read_with_its_references() {
        let got = all(
            "<?xml version=\"1.0\"?>\n<Delete xmlns=\"http://a/>\"><Quiet>true</Quiet><!-- x --><Object><Key>a &amp; b&#x41;&#66;</Key></Object><s3:Object><Key><![CDATA[<c>]]></Key><VersionId/></s3:Object></Delete>\n",
        )
        .unwrap();
        let keys: Vec<_> = got
            .iter()
            .filter(|(p, _)| p == "Delete/Object/Key")
            .map(|(_, t)| t.as_str())
            .collect();
        assert_eq!(keys, ["a & bAB", "<c>"]);
        assert!(got.contains(&("Delete/Quiet".to_owned(), "true".to_owned())));
        assert!(got.contains(&("Delete/Object/VersionId".to_owned(), String::new())));
    }

    #[test]
    fn what_is_not_well_formed_is_refused() {
        for bad in [
            "",
            "text",
            "<a>",
            "<a></b>",
            "</a>",
            "<a>&nope;</a>",
            "<a>&amp</a>",
            "<!DOCTYPE a [<!ENTITY b \"c\">]><a>&b;</a>",
            "<a/><b/>",
            "<a",
            "<>",
            "<a>&#xFFFFFFFF;</a>",
        ] {
            assert!(all(bad).is_err(), "{bad}");
        }
        assert!(all(&"<a>".repeat(1000)).is_err());
    }

    #[test]
    fn a_text_comes_back_as_it_was() {
        let text = "a<b>&\"'\u{1}\n é";
        let got = all(&tag("Key", text)).unwrap();
        assert_eq!(got[0].1, text);
    }
}
