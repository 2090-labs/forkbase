//! The JSON Schema a declared agent's answer is checked against: the keywords answers need (`type`, `enum`,
//! `const`, `properties`, `required`, `additionalProperties`, `items`, `minimum`/`maximum`, `minLength`/`maxLength`,
//! `minItems`/`maxItems`, `pattern`-free strings, `anyOf`). Others (`title`, `description`, `$schema`, ...) are
//! read past.

use serde_json::Value;

const TYPES: &[&str] = &["string", "number", "integer", "boolean", "object", "array", "null"];

/// Whether `s` is a schema this checker can use.
pub fn check_schema(s: &Value) -> Result<(), String> {
    let o = match s {
        Value::Bool(_) => return Ok(()),
        Value::Object(o) => o,
        _ => return Err("a schema is a JSON object".into()),
    };
    match o.get("type") {
        None => {}
        Some(Value::String(t)) if TYPES.contains(&t.as_str()) => {}
        Some(Value::Array(a)) if a.iter().all(|t| t.as_str().is_some_and(|t| TYPES.contains(&t))) => {}
        Some(t) => return Err(format!("type {t} isn't one of {}", TYPES.join(", "))),
    }
    if let Some(p) = o.get("properties") {
        let p = p.as_object().ok_or("properties: an object of schemas")?;
        for (k, v) in p {
            check_schema(v).map_err(|e| format!("properties.{k}: {e}"))?;
        }
    }
    if let Some(r) = o.get("required")
        && !r.as_array().is_some_and(|a| a.iter().all(Value::is_string))
    {
        return Err("required: a list of property names".into());
    }
    for k in ["items", "additionalProperties"] {
        if let Some(v) = o.get(k) {
            check_schema(v).map_err(|e| format!("{k}: {e}"))?;
        }
    }
    if let Some(a) = o.get("anyOf").or_else(|| o.get("oneOf")) {
        for (i, v) in a.as_array().ok_or("anyOf: a list of schemas")?.iter().enumerate() {
            check_schema(v).map_err(|e| format!("anyOf[{i}]: {e}"))?;
        }
    }
    if o.get("enum").is_some_and(|e| !e.is_array()) {
        return Err("enum: a list of values".into());
    }
    Ok(())
}

fn type_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn is(t: &str, v: &Value) -> bool {
    let actual = type_of(v);
    t == actual
        || (t == "number" && actual == "integer")
        || (t == "integer" && v.as_f64().is_some_and(|f| f.fract() == 0.0))
}

/// Every way `v` doesn't fit `s`, each with where (`$.status`).
pub fn validate(s: &Value, v: &Value) -> Vec<String> {
    let mut out = vec![];
    walk(s, v, "$", &mut out);
    out.truncate(20);
    out
}

fn walk(s: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
    let o = match s {
        Value::Bool(true) => return,
        Value::Bool(false) => {
            out.push(format!("{at}: not allowed"));
            return;
        }
        Value::Object(o) => o,
        _ => return,
    };
    match o.get("type") {
        Some(Value::String(t)) if !is(t, v) => {
            let a = if t.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" };
            out.push(format!("{at}: {a} {t} is expected, not {}", type_of(v)));
            return;
        }
        Some(Value::Array(ts)) if !ts.iter().any(|t| t.as_str().is_some_and(|t| is(t, v))) => {
            out.push(format!("{at}: one of {} is expected, not {}", ts.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "), type_of(v)));
            return;
        }
        _ => {}
    }
    if let Some(Value::Array(e)) = o.get("enum")
        && !e.contains(v)
    {
        out.push(format!("{at}: one of {} is expected", Value::Array(e.clone())));
    }
    if let Some(c) = o.get("const")
        && c != v
    {
        out.push(format!("{at}: {c} is expected"));
    }
    if let Some(n) = v.as_f64() {
        if let Some(min) = o.get("minimum").and_then(Value::as_f64)
            && n < min
        {
            out.push(format!("{at}: at least {min}"));
        }
        if let Some(max) = o.get("maximum").and_then(Value::as_f64)
            && n > max
        {
            out.push(format!("{at}: at most {max}"));
        }
    }
    if let Some(t) = v.as_str() {
        let len = t.chars().count() as u64;
        if let Some(min) = o.get("minLength").and_then(Value::as_u64)
            && len < min
        {
            out.push(format!("{at}: at least {min} characters"));
        }
        if let Some(max) = o.get("maxLength").and_then(Value::as_u64)
            && len > max
        {
            out.push(format!("{at}: at most {max} characters"));
        }
    }
    if let Some(a) = v.as_array() {
        if let Some(min) = o.get("minItems").and_then(Value::as_u64)
            && (a.len() as u64) < min
        {
            out.push(format!("{at}: at least {min} items"));
        }
        if let Some(max) = o.get("maxItems").and_then(Value::as_u64)
            && (a.len() as u64) > max
        {
            out.push(format!("{at}: at most {max} items"));
        }
        if let Some(items) = o.get("items") {
            for (i, x) in a.iter().enumerate() {
                walk(items, x, &format!("{at}[{i}]"), out);
            }
        }
    }
    if let Some(m) = v.as_object() {
        if let Some(Value::Array(req)) = o.get("required") {
            for r in req.iter().filter_map(Value::as_str) {
                if !m.contains_key(r) {
                    out.push(format!("{at}.{r}: required"));
                }
            }
        }
        let props = o.get("properties").and_then(Value::as_object);
        for (k, x) in m {
            match props.and_then(|p| p.get(k)) {
                Some(ps) => walk(ps, x, &format!("{at}.{k}"), out),
                None => {
                    if let Some(extra) = o.get("additionalProperties") {
                        walk(extra, x, &format!("{at}.{k}"), out);
                    }
                }
            }
        }
    }
    if let Some(Value::Array(any)) = o.get("anyOf").or_else(|| o.get("oneOf"))
        && !any.iter().any(|s| validate(s, v).is_empty())
    {
        out.push(format!("{at}: fits none of anyOf"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_answers() {
        let s = json!({
            "type": "object", "required": ["status", "payout"], "additionalProperties": false,
            "properties": { "status": { "enum": ["approved", "denied"] }, "payout": { "type": "integer", "minimum": 0 }, "note": { "type": "string", "maxLength": 5 } }
        });
        assert!(check_schema(&s).is_ok());
        assert!(validate(&s, &json!({ "status": "approved", "payout": 150 })).is_empty());
        let bad = validate(&s, &json!({ "status": "maybe", "payout": -1, "note": "too long", "x": 1 }));
        assert_eq!(bad.len(), 4, "{bad:?}");
        assert_eq!(validate(&s, &json!("text")), vec!["$: an object is expected, not string"]);
        assert!(check_schema(&json!({ "type": "thing" })).is_err());
        assert!(validate(&json!({ "type": "number" }), &json!(3)).is_empty());
    }
}
