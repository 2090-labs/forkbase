//! Merge policies as code: `policies/<name>.toml`, each key one of the engine's merge-policy rules
//! (`max_rows = 50`, `max_deletes = 0`, `review_tables = ["payments", "refunds"]`, `max_age = "1h"`, ...). At start
//! each file is applied: `CREATE MERGE POLICY` when it is new, else `ALTER MERGE POLICY ... SET` with its rules, and
//! the rules a file no longer names are set back to none, so the file is the whole policy. The default policy
//! (`agents.default_policy`) is made with `max_deletes = 0` when no file defines it. Policies the engine has that no
//! file names are left alone.
//!
//! Chronos mode: every policy also holds for review a merge that changes Forkbase's own tables
//! (`review_tables`), and Forkbase never approves one.

use crate::{ident, lit, plain_name};
use fb_core::AgentsConfig;
use fb_engine::Engine;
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
    // `[forkbase]` holds Forkbase's own rules (`crate::actions::Rules`), never sent to the engine
    crate::actions::Rules::parse(text)?;
    let mut rules = Rules::new();
    for (k, v) in t {
        if k == "forkbase" {
            continue;
        }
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

/// Policy `name`'s own rules (its file's `[forkbase]` table); the defaults when it has no file. A file that doesn't
/// parse (`sync` refuses it at start, so it can only be one changed since) gives rules marked `broken`: every gate
/// refuses them (`Rules::usable`) rather than running without the limits the file meant to set.
pub fn forkbase_rules(cfg: &AgentsConfig, name: &str) -> crate::actions::Rules {
    if !plain_name(name) {
        return Default::default();
    }
    let path = cfg.policies.join(format!("{name}.toml"));
    match std::fs::read_to_string(&path) {
        Ok(text) => crate::actions::Rules::parse(&text).unwrap_or_else(|e| {
            tracing::error!("{}: {e}: runs on policy {name} are refused until it parses", path.display());
            crate::actions::Rules {
                broken: Some(format!("policy {name}'s file (policies/{name}.toml) doesn't parse, so its rules can't be kept: {e}. Fix the file; nothing on this policy goes ahead until then")),
                ..Default::default()
            }
        }),
        Err(_) => Default::default(),
    }
}

/// The text of each policy file in `dir`, by name (none if the folder doesn't exist).
pub fn files(cfg: &AgentsConfig) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(&cfg.policies) else { return out };
    for p in rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")) {
        let Some(name) = p.file_stem().and_then(|s| s.to_str()).filter(|n| plain_name(n)) else { continue };
        if let Ok(text) = std::fs::read_to_string(&p) {
            out.insert(name.to_string(), text);
        }
    }
    out
}

/// A policy file's rules as the engine's JSON (`check_merge_policy`'s `rules`), checked as `parse` checks them, with
/// `system_tables` added to `review_tables` as `sync` adds them.
pub fn rules_json(text: &str, system_tables: &[String]) -> Result<Value, String> {
    parse(text)?;
    let mut t: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    t.remove("forkbase");
    let mut v = serde_json::to_value(&t).map_err(|e| e.to_string())?;
    if !system_tables.is_empty() {
        let mut all: Vec<Value> = match v.get("review_tables") {
            Some(Value::Array(a)) => a.clone(),
            Some(Value::String(s)) => s.split(',').map(|x| Value::String(x.trim().to_string())).filter(|x| x != "").collect(),
            _ => vec![],
        };
        for t in system_tables {
            if !all.iter().any(|x| x == t.as_str()) {
                all.push(Value::String(t.clone()));
            }
        }
        v["review_tables"] = Value::Array(all);
    }
    Ok(v)
}

/// What `check_merge_policy` answered, as the rules a merge breaks (none: it would merge on its own).
pub fn broken_of(text: &str) -> Vec<String> {
    let Some(rest) = text.split_once("would wait for a person under ").map(|x| x.1) else { return vec![] };
    let Some(list) = rest.split_once(": it ").map(|x| x.1) else { return vec![rest.to_string()] };
    let list = list.split(" (rows both sides changed").next().unwrap_or(list);
    list.split("; it ").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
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
        let r = parse("max_rows = 5\n[forkbase.actions]\n\"slack.post\" = [\"#claims\"]\n").unwrap();
        assert_eq!(r.len(), 1);
        assert!(parse("[forkbase]\nbogus = 1").is_err());
        let v = rules_json("max_rows = 5\n[forkbase.actions]\n\"slack.post\" = [\"#claims\"]\n", &[]).unwrap();
        assert!(v.get("forkbase").is_none());
    }

    #[test]
    fn rules_for_the_engine() {
        let v = rules_json("max_rows = 50\nreview_tables = [\"payments\"]\nmax_age = \"1h\"\n", &["forkbase.x".into()]).unwrap();
        assert_eq!(v["max_rows"], 50);
        assert_eq!(v["review_tables"], serde_json::json!(["payments", "forkbase.x"]));
        assert_eq!(v["max_age"], "1h");
        assert!(rules_json("\"bad key\" = 1", &[]).is_err());
    }

    #[test]
    fn reads_the_check() {
        assert!(broken_of("w's merge would go through on its own under merge policy p (rows both sides changed are merge_preview's: a merge that doesn't settle them fails anyway)").is_empty());
        assert_eq!(
            broken_of("w's merge would wait for a person under those rules: it deletes 2 rows (at most 0); it changes payments (review_tables) (rows both sides changed are merge_preview's: a merge that doesn't settle them fails anyway)"),
            vec!["deletes 2 rows (at most 0)".to_string(), "changes payments (review_tables)".to_string()]
        );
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
        assert_eq!(p["forkbase_default"]["max_deletes"], "0");
    }
}
