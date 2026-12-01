//! Merge policies as code: `policies/<name>.toml`, each key one of the engine's merge-policy rules
//! (`max_rows = 50`, `max_deletes = 0`, `review_tables = ["payments", "refunds"]`, `max_age = "1h"`, ...). At start
//! each file is applied: `CREATE MERGE POLICY` when it is new, else `ALTER MERGE POLICY ... SET` with its rules, and
//! the rules a file no longer names are set back to none, so the file is the whole policy. The default policy
//! (`agents.default_policy`) is made with `max_deletes = 0` when no file defines it. Policies the engine has that no
//! file names are left alone.
//!
//! Chronos mode: every policy also holds for review a merge that changes Chronobase's own tables
//! (`review_tables`), and Chronobase never approves one.

use crate::{ident, lit, plain_name};
use cb_core::AgentsConfig;
use cb_engine::Engine;
use serde_json::Value;
use std::collections::BTreeMap;

/// A policy's rules, as SQL values.
type Rules = BTreeMap<String, String>;

/// The policies in `dir` (none if it doesn't exist), and the default one.
pub fn load(cfg: &AgentsConfig) -> Result<BTreeMap<String, Rules>, String> {
    let mut out = BTreeMap::new();
    let dir = &cfg.policies;
    if dir.is_dir() {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "toml"))
            .collect();
        files.sort();
        for p in files {
            let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or_default().to_string();
            if !plain_name(&name) {
                return Err(format!("{}: a policy's file is named <name>.toml, the name letters, digits and _", p.display()));
            }
            let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            let rules = parse(&text).map_err(|e| format!("{}: {e}", p.display()))?;
            out.insert(name, rules);
        }
    }
    out.entry(cfg.default_policy.clone()).or_insert_with(|| Rules::from([("max_deletes".into(), "0".into())]));
    Ok(out)
}

/// One policy file's rules.
pub fn parse(text: &str) -> Result<Rules, String> {
    let t: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut rules = Rules::new();
    for (k, v) in t {
        if !plain_name(&k) || k == "name" || k == "created" {
            return Err(format!("{k:?} isn't a merge-policy rule"));
        }
        let sql = match v {
            toml::Value::Integer(n) => n.to_string(),
            toml::Value::Boolean(b) => b.to_string(),
            toml::Value::Float(f) => f.to_string(),
            toml::Value::String(s) => lit(&s),
            toml::Value::Array(a) => {
                let items: Result<Vec<String>, String> = a
                    .into_iter()
                    .map(|x| x.as_str().map(String::from).ok_or_else(|| format!("{k}: a list of names")))
                    .collect();
                lit(&items?.join(","))
            }
            _ => return Err(format!("{k}: a number, true or false, a string, or a list of names")),
        };
        rules.insert(k, sql);
    }
    Ok(rules)
}

/// Adds `tables` to the policy's `review_tables`.
fn hold_also(rules: &mut Rules, tables: &[String]) {
    if tables.is_empty() {
        return;
    }
    let had = rules.get("review_tables").map(|v| v.trim_matches('\'').replace("''", "'")).unwrap_or_default();
    let mut all: Vec<String> = had.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    for t in tables {
        if !all.contains(t) {
            all.push(t.clone());
        }
    }
    rules.insert("review_tables".into(), lit(&all.join(",")));
}

/// Whether a rule's value, as SHOW MERGE POLICIES gives it, means "no rule".
fn unset(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::String(s) => s.is_empty(),
        _ => false,
    }
}

/// Applies the policies to the engine; returns their names.
pub async fn sync(engine: &Engine, cfg: &AgentsConfig, system_tables: &[String]) -> Result<Vec<String>, String> {
    let wanted = load(cfg)?;
    let have = engine.sql("show merge policies", vec![], None).await.map_err(|e| format!("merge policies: {e}"))?;
    let mut names = vec![];
    for (name, mut rules) in wanted {
        hold_also(&mut rules, system_tables);
        let existing = have.iter().find(|r| r["name"] == name.as_str());
        let q = match existing {
            None if rules.is_empty() => format!("create merge policy {}", ident(&name)),
            None => format!("create merge policy {} with ({})", ident(&name), set_list(&rules)),
            Some(row) => {
                let mut all = rules.clone();
                // rules the file no longer names go back to none
                for (k, v) in row.as_object().into_iter().flatten() {
                    if matches!(k.as_str(), "name" | "created" | "person_only") || all.contains_key(k) || unset(v) {
                        continue;
                    }
                    all.insert(k.clone(), if v.is_boolean() { "false".into() } else { "null".into() });
                }
                if all.is_empty() {
                    names.push(name);
                    continue;
                }
                format!("alter merge policy {} set ({})", ident(&name), set_list(&all))
            }
        };
        engine.sql(&q, vec![], None).await.map_err(|e| format!("merge policy {name}: {e}"))?;
        names.push(name);
    }
    Ok(names)
}

fn set_list(rules: &Rules) -> String {
    rules.iter().map(|(k, v)| format!("{k} = {v}")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_become_rules() {
        let r = parse("max_rows = 50\nmax_deletes = 0\nreview_tables = [\"payments\", \"refunds\"]\nmax_age = \"1h\"\ncheck_reads = true\n")
            .unwrap();
        assert_eq!(r["max_rows"], "50");
        assert_eq!(r["review_tables"], "'payments,refunds'");
        assert_eq!(r["max_age"], "'1h'");
        assert_eq!(r["check_reads"], "true");
        assert!(parse("\"bad key\" = 1").is_err());
        assert!(parse("x = { a = 1 }").is_err());
    }

    #[test]
    fn system_tables_are_always_held() {
        let mut r = parse("review_tables = [\"payments\"]").unwrap();
        hold_also(&mut r, &["auth.users".into(), "payments".into()]);
        assert_eq!(r["review_tables"], "'payments,auth.users'");
    }

    #[test]
    fn the_default_policy_is_made_when_no_file_defines_it() {
        let cfg = AgentsConfig { policies: "/nowhere".into(), ..Default::default() };
        let p = load(&cfg).unwrap();
        assert_eq!(p["chronobase_default"]["max_deletes"], "0");
    }
}
