//! The little XML S3 speaks: responses written as text, and the few request bodies it reads (`Delete`,
//! `CompleteMultipartUpload`) read by tag.

pub(crate) const NS: &str = "http://s3.amazonaws.com/doc/2006-03-01/";

pub(crate) fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        let ent = &tail[1..end];
        let c = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            e if e.starts_with("#x") || e.starts_with("#X") => u32::from_str_radix(&e[2..], 16).ok().and_then(char::from_u32),
            e if e.starts_with('#') => e[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match c {
            Some(c) => out.push(c),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `<tag>text</tag>`, the text escaped.
pub(crate) fn el(tag: &str, text: &str) -> String {
    format!("<{tag}>{}</{tag}>", escape(text))
}

/// A document: the declaration and `root` (with S3's namespace) around `inner`.
pub(crate) fn doc(root: &str, inner: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{root} xmlns=\"{NS}\">{inner}</{root}>")
}

/// The raw insides of every `<tag ...>...</tag>` in `xml`, in order (no nesting of the same tag).
pub(crate) fn all<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let mut out = vec![];
    let mut rest = xml;
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        // `<Tag>` or `<Tag attr=...>`, not `<TagOther>`
        match after.chars().next() {
            Some('>') | Some(' ') | Some('\t') | Some('\n') | Some('\r') => {}
            Some('/') => {
                // `<Tag/>`: empty
                if after.starts_with("/>") {
                    out.push("");
                    rest = &after[2..];
                    continue;
                }
                rest = after;
                continue;
            }
            _ => {
                rest = after;
                continue;
            }
        }
        let Some(gt) = after.find('>') else { break };
        let body = &after[gt + 1..];
        let Some(end) = body.find(&close) else { break };
        out.push(&body[..end]);
        rest = &body[end + close.len()..];
    }
    out
}

/// The text of the first `<tag>`, unescaped and trimmed.
pub(crate) fn first(xml: &str, tag: &str) -> Option<String> {
    all(xml, tag).first().map(|t| unescape(t.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_bodies_are_read() {
        let x = r#"<?xml version="1.0"?><Delete xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Quiet>true</Quiet>
            <Object><Key>a&amp;b.txt</Key></Object><Object><Key>c/d.txt</Key><VersionId>1</VersionId></Object></Delete>"#;
        let keys: Vec<String> = all(x, "Object").iter().filter_map(|o| first(o, "Key")).collect();
        assert_eq!(keys, ["a&b.txt", "c/d.txt"]);
        assert_eq!(first(x, "Quiet").as_deref(), Some("true"));
        assert_eq!(first(x, "Missing"), None);
    }

    #[test]
    fn text_is_escaped_both_ways() {
        assert_eq!(el("Key", "a<b>&\"c\""), "<Key>a&lt;b&gt;&amp;&quot;c&quot;</Key>");
        assert_eq!(unescape("a&#38;b&#x41;&bogus;"), "a&bA&bogus;");
        assert_eq!(all("<PartNumber>1</PartNumber><Part>x</Part>", "Part"), ["x"]);
    }
}
