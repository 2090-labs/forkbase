//! The YAML a declared agent's frontmatter is written in: the common subset, read into JSON. Mappings and lists by
//! indentation (`key: value`, `- item`), flow lists and maps (`[a, b]`, `{ read: [claims] }`), quoted and plain
//! scalars (strings, numbers, true/false, null), `#` comments and `|` / `>` blocks of text. Anchors, tags and
//! multi-document streams are not part of it, and say so.

use serde_json::{Map, Number, Value};

struct Line {
    n: usize,
    indent: usize,
    text: String,
}

/// Reads `text` into a JSON value.
pub fn parse(text: &str) -> Result<Value, String> {
    let raw: Vec<&str> = text.lines().collect();
    let mut lines = vec![];
    for (i, l) in raw.iter().enumerate() {
        if l.contains('\t') && l.trim_start().len() != l.len() && l[..l.len() - l.trim_start().len()].contains('\t') {
            return Err(format!("line {}: indent with spaces, not tabs", i + 1));
        }
        let body = strip_comment(l);
        if body.trim().is_empty() {
            continue;
        }
        let t = body.trim_end();
        let indent = t.len() - t.trim_start().len();
        lines.push(Line { n: i + 1, indent, text: t.trim_start().to_string() });
    }
    if lines.is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    for l in &lines {
        for bad in ["&", "*", "!"] {
            if l.text.starts_with(bad) || l.text.contains(&format!(": {bad}")) {
                return Err(format!("line {}: anchors, aliases and tags aren't read here", l.n));
            }
        }
        if l.text == "---" || l.text == "..." {
            return Err(format!("line {}: one document only", l.n));
        }
    }
    let mut p = Parser { lines, raw: raw.iter().map(|s| s.to_string()).collect(), i: 0 };
    let first = p.lines[0].indent;
    let v = p.block(first)?;
    if p.i < p.lines.len() {
        let l = &p.lines[p.i];
        return Err(format!("line {}: unexpected indentation", l.n));
    }
    Ok(v)
}

/// The part of a line before a `#` comment (one at the start or after a space, outside quotes).
fn strip_comment(l: &str) -> &str {
    let (mut single, mut double) = (false, false);
    let mut prev = ' ';
    for (i, c) in l.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single && prev != '\\' => double = !double,
            '#' if !single && !double && prev.is_whitespace() => return &l[..i],
            _ => {}
        }
        prev = c;
    }
    l
}

struct Parser {
    lines: Vec<Line>,
    raw: Vec<String>,
    i: usize,
}

impl Parser {
    fn block(&mut self, indent: usize) -> Result<Value, String> {
        if self.lines[self.i].text == "-" || self.lines[self.i].text.starts_with("- ") {
            self.seq(indent)
        } else {
            self.map(indent)
        }
    }

    fn seq(&mut self, indent: usize) -> Result<Value, String> {
        let mut out = vec![];
        while self.i < self.lines.len() && self.lines[self.i].indent == indent {
            let text = self.lines[self.i].text.clone();
            let n = self.lines[self.i].n;
            let item = if text == "-" {
                ""
            } else if let Some(rest) = text.strip_prefix("- ") {
                rest
            } else {
                break;
            };
            let item = item.trim_start();
            let extra = text.len() - 2 - item.len();
            if item.is_empty() {
                self.i += 1;
                match self.lines.get(self.i) {
                    Some(next) if next.indent > indent => {
                        let ind = next.indent;
                        out.push(self.block(ind)?);
                    }
                    _ => out.push(Value::Null),
                }
            } else if key_of(item).is_some() {
                // `- key: value` and more keys under it: a map whose keys line up with this first one
                let ind = indent + 2 + extra;
                self.lines[self.i] = Line { n, indent: ind, text: item.to_string() };
                out.push(self.map(ind)?);
            } else {
                self.i += 1;
                out.push(inline(item).map_err(|e| format!("line {n}: {e}"))?);
            }
        }
        Ok(Value::Array(out))
    }

    fn map(&mut self, indent: usize) -> Result<Value, String> {
        let mut out = Map::new();
        while self.i < self.lines.len() && self.lines[self.i].indent == indent {
            let (n, text) = (self.lines[self.i].n, self.lines[self.i].text.clone());
            if text.starts_with("- ") || text == "-" {
                return Err(format!("line {n}: a list item where a key was expected"));
            }
            let (key, rest) = key_of(&text).ok_or_else(|| format!("line {n}: expected `key: value`"))?;
            let key = unquote_key(&key).map_err(|e| format!("line {n}: {e}"))?;
            if out.contains_key(&key) {
                return Err(format!("line {n}: {key} is given twice"));
            }
            self.i += 1;
            let rest = rest.trim();
            let v = if rest.is_empty() {
                match self.lines.get(self.i) {
                    Some(next) if next.indent > indent => {
                        let ind = next.indent;
                        self.block(ind)?
                    }
                    // a list may sit at its key's own indentation
                    Some(next) if next.indent == indent && (next.text.starts_with("- ") || next.text == "-") => self.seq(indent)?,
                    _ => Value::Null,
                }
            } else if rest == "|" || rest == ">" || rest == "|-" || rest == ">-" {
                self.text_block(n, indent, rest)
            } else {
                inline(rest).map_err(|e| format!("line {n}: {e}"))?
            };
            out.insert(key, v);
        }
        Ok(Value::Object(out))
    }

    /// A `|` (lines kept) or `>` (lines folded) block: the raw lines indented under its key.
    fn text_block(&mut self, n: usize, indent: usize, style: &str) -> Value {
        // the raw text, comments and all: from the line after the key to the next line at or left of the key
        let mut body = vec![];
        let mut j = n; // raw index of the line after the key
        let end = self.lines.iter().skip(self.i).find(|l| l.indent <= indent).map(|l| l.n - 1).unwrap_or(self.raw.len());
        while j < end {
            body.push(self.raw[j].clone());
            j += 1;
        }
        while self.i < self.lines.len() && self.lines[self.i].n <= end {
            self.i += 1;
        }
        while body.last().is_some_and(|l| l.trim().is_empty()) {
            body.pop();
        }
        let cut = body.iter().filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
        let lines: Vec<String> = body.iter().map(|l| if l.len() >= cut { l[cut..].to_string() } else { String::new() }).collect();
        let mut s = if style.starts_with('|') { lines.join("\n") } else { fold(&lines) };
        if !style.ends_with('-') {
            s.push('\n');
        }
        Value::String(s)
    }
}

fn fold(lines: &[String]) -> String {
    let mut out = String::new();
    for l in lines {
        if l.is_empty() {
            out.push('\n');
        } else {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            out.push_str(l);
        }
    }
    out
}

/// `key: rest` (or `key:` at the end), the key outside quotes and brackets; None when the line isn't one.
fn key_of(text: &str) -> Option<(String, String)> {
    if text.starts_with('[') || text.starts_with('{') {
        return None;
    }
    let (mut single, mut double) = (false, false);
    let b = text.as_bytes();
    for (i, c) in text.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            ':' if !single && !double && (i + 1 == b.len() || b[i + 1] == b' ') => {
                let k = text[..i].trim();
                if k.is_empty() {
                    return None;
                }
                return Some((k.to_string(), text[i + 1..].to_string()));
            }
            _ => {}
        }
    }
    None
}

fn unquote_key(k: &str) -> Result<String, String> {
    match inline(k)? {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err(format!("{k} isn't a key")),
    }
}

/// One value on a line: a flow list or map, a quoted string or a plain scalar.
fn inline(text: &str) -> Result<Value, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let v = flow(&chars, &mut i, false)?;
    skip_ws(&chars, &mut i);
    if i < chars.len() {
        return Err(format!("unexpected {:?} after a value", chars[i..].iter().collect::<String>()));
    }
    Ok(v)
}

fn skip_ws(c: &[char], i: &mut usize) {
    while *i < c.len() && c[*i].is_whitespace() {
        *i += 1;
    }
}

fn flow(c: &[char], i: &mut usize, nested: bool) -> Result<Value, String> {
    skip_ws(c, i);
    match c.get(*i) {
        None => Ok(Value::Null),
        Some('[') => {
            *i += 1;
            let mut out = vec![];
            loop {
                skip_ws(c, i);
                if c.get(*i) == Some(&']') {
                    *i += 1;
                    return Ok(Value::Array(out));
                }
                out.push(flow(c, i, true)?);
                skip_ws(c, i);
                match c.get(*i) {
                    Some(',') => *i += 1,
                    Some(']') => {
                        *i += 1;
                        return Ok(Value::Array(out));
                    }
                    _ => return Err("a list needs , between items and ] at its end".into()),
                }
            }
        }
        Some('{') => {
            *i += 1;
            let mut out = Map::new();
            loop {
                skip_ws(c, i);
                if c.get(*i) == Some(&'}') {
                    *i += 1;
                    return Ok(Value::Object(out));
                }
                let k = match flow_key(c, i)? {
                    Value::String(s) => s,
                    v => v.to_string(),
                };
                skip_ws(c, i);
                let v = if c.get(*i) == Some(&':') {
                    *i += 1;
                    flow(c, i, true)?
                } else {
                    Value::Null
                };
                out.insert(k, v);
                skip_ws(c, i);
                match c.get(*i) {
                    Some(',') => *i += 1,
                    Some('}') => {
                        *i += 1;
                        return Ok(Value::Object(out));
                    }
                    _ => return Err("a map needs , between entries and } at its end".into()),
                }
            }
        }
        Some('"') => quoted(c, i, '"').map(Value::String),
        Some('\'') => quoted(c, i, '\'').map(Value::String),
        Some(_) => {
            let start = *i;
            while *i < c.len() {
                let ch = c[*i];
                if nested && matches!(ch, ',' | ']' | '}') {
                    break;
                }
                if ch == '#' && *i > start && c[*i - 1].is_whitespace() {
                    break;
                }
                *i += 1;
            }
            let s: String = c[start..*i].iter().collect();
            Ok(scalar(s.trim()))
        }
    }
}

fn flow_key(c: &[char], i: &mut usize) -> Result<Value, String> {
    skip_ws(c, i);
    match c.get(*i) {
        Some('"') => quoted(c, i, '"').map(Value::String),
        Some('\'') => quoted(c, i, '\'').map(Value::String),
        _ => {
            let start = *i;
            while *i < c.len() && !matches!(c[*i], ':' | ',' | '}') {
                *i += 1;
            }
            let s: String = c[start..*i].iter().collect();
            if s.trim().is_empty() {
                return Err("a map entry needs a key".into());
            }
            Ok(Value::String(s.trim().to_string()))
        }
    }
}

fn quoted(c: &[char], i: &mut usize, q: char) -> Result<String, String> {
    *i += 1;
    let mut out = String::new();
    while *i < c.len() {
        let ch = c[*i];
        *i += 1;
        if ch == q {
            if q == '\'' && c.get(*i) == Some(&'\'') {
                out.push('\'');
                *i += 1;
                continue;
            }
            return Ok(out);
        }
        if q == '"' && ch == '\\' {
            let e = c.get(*i).copied().ok_or("a \\ at the end of a string")?;
            *i += 1;
            out.push(match e {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                '"' => '"',
                '\\' => '\\',
                '/' => '/',
                'u' => {
                    let hex: String = c.get(*i..*i + 4).ok_or("\\u needs 4 hex digits")?.iter().collect();
                    *i += 4;
                    char::from_u32(u32::from_str_radix(&hex, 16).map_err(|_| "\\u needs 4 hex digits")?).ok_or("not a character")?
                }
                o => return Err(format!("unknown escape \\{o}")),
            });
        } else {
            out.push(ch);
        }
    }
    Err(format!("a string without its closing {q}"))
}

fn scalar(s: &str) -> Value {
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        "true" | "True" | "TRUE" => return Value::Bool(true),
        "false" | "False" | "FALSE" => return Value::Bool(false),
        _ => {}
    }
    let num = s.strip_prefix('+').unwrap_or(s).replace('_', "");
    // a leading zero (`007`, a zip code, an id) keeps it text
    let digits = num.strip_prefix('-').unwrap_or(&num);
    if digits.len() > 1 && digits.starts_with('0') && digits.as_bytes()[1].is_ascii_digit() {
        return Value::String(s.to_string());
    }
    if let Ok(n) = num.parse::<i64>() {
        return Value::Number(n.into());
    }
    if num.chars().any(|c| c.is_ascii_digit())
        && num.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+'))
        && let Ok(f) = num.parse::<f64>()
        && let Some(n) = Number::from_f64(f)
    {
        return Value::Number(n);
    }
    Value::String(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_agent_file_shape() {
        let v = parse(
            "name: triage\nmodel: anthropic/claude-sonnet-5-5   # a gateway model\npolicy: small_claims\ntools:\n  - sql: { read: [claims, policies], write: [claims] }\n  - action: [email.send, slack.post]\n  - fn: [lookup_customer]\ntriggers:\n  - table: claims\n    on: insert\n  - cron: \"@daily\"\nlimits: { max_steps: 20, max_cost_usd: 0.50, timeout_s: 300 }\noutput: { schema: ./triage.schema.json }\n",
        )
        .unwrap();
        assert_eq!(
            v,
            json!({
                "name": "triage", "model": "anthropic/claude-sonnet-5-5", "policy": "small_claims",
                "tools": [{ "sql": { "read": ["claims", "policies"], "write": ["claims"] } }, { "action": ["email.send", "slack.post"] }, { "fn": ["lookup_customer"] }],
                "triggers": [{ "table": "claims", "on": "insert" }, { "cron": "@daily" }],
                "limits": { "max_steps": 20, "max_cost_usd": 0.5, "timeout_s": 300 },
                "output": { "schema": "./triage.schema.json" }
            })
        );
    }

    #[test]
    fn nested_blocks_quotes_and_text() {
        let v = parse("a:\n  b:\n    - 1\n    - two\n  c: 'it''s'\nd: \"x\\ny\"\ne: |\n  line one\n  # not a comment\n  line two\nf: -3\ng: 007\nh: [ ]\nlist:\n- x\n- y\n").unwrap();
        assert_eq!(v["a"], json!({ "b": [1, "two"], "c": "it's" }));
        assert_eq!(v["d"], "x\ny");
        assert_eq!(v["e"], "line one\n# not a comment\nline two\n");
        assert_eq!(v["f"], -3);
        assert_eq!(v["g"], "007");
        assert_eq!(v["h"], json!([]));
        assert_eq!(v["list"], json!(["x", "y"]));
    }

    #[test]
    fn says_what_it_cant_read() {
        assert!(parse("a: 1\na: 2\n").unwrap_err().contains("twice"));
        assert!(parse("a: &x 1\n").unwrap_err().contains("anchors"));
        assert!(parse("a: [1, 2\n").is_err());
        assert!(parse("just text\n").unwrap_err().contains("key: value"));
    }
}
