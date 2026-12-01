//! What the API serves: the tables and views of the served schemas, their columns and types, primary keys, and the
//! single-column foreign keys between them (for embedding). Read from `information_schema`, which Postgres and the
//! Chronos engine both have.

use fb_db::{Db, DbError};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    /// The type to cast values to (`text`, `bigint`, `timestamp with time zone`, `text[]`, `"mood"`).
    pub ty: String,
    pub nullable: bool,
    pub has_default: bool,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub view: bool,
    pub columns: Vec<Column>,
    pub pk: Vec<String>,
}

impl Table {
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// `"schema"."name"`.
    pub fn sql(&self) -> String {
        format!("{}.{}", ident(&self.schema), ident(&self.name))
    }
}

/// `table.column` references `ref_table.ref_column`.
#[derive(Debug, Clone)]
pub struct Fk {
    pub name: String,
    pub schema: String,
    pub table: String,
    pub column: String,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_column: String,
}

#[derive(Debug, Default)]
pub struct Schema {
    pub tables: BTreeMap<(String, String), Table>,
    pub fks: Vec<Fk>,
}

impl Schema {
    pub fn table(&self, schema: &str, name: &str) -> Option<&Table> {
        self.tables.get(&(schema.to_string(), name.to_string()))
    }
}

/// A name quoted for SQL.
pub fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// The SQL type a value is cast to, from `information_schema.columns`' `data_type` and `udt_name`.
fn type_of(data_type: &str, udt: &str) -> String {
    let builtin = |t: &str| t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' || c == '_');
    match data_type {
        "ARRAY" => {
            let base = udt.trim_start_matches('_');
            if builtin(base) { format!("{base}[]") } else { format!("{}[]", ident(base)) }
        }
        "USER-DEFINED" => ident(udt),
        "" => if builtin(udt) && !udt.is_empty() { udt.to_string() } else { "text".into() },
        t => t.to_string(),
    }
}

pub async fn load(db: &Db, schemas: &[String]) -> Result<Schema, DbError> {
    let c = db.conn().await?;
    let mut out = Schema::default();
    for s in schemas {
        for r in c.query("select table_name, table_type from information_schema.tables where table_schema = $1", &[s]).await? {
            let (name, kind): (String, Option<String>) = (r.get(0), r.get(1));
            let view = kind.as_deref().is_some_and(|k| k.contains("VIEW"));
            out.tables.insert(
                (s.clone(), name.clone()),
                Table { schema: s.clone(), name, view, columns: vec![], pk: vec![] },
            );
        }
        let cols = c
            .query(
                "select table_name, column_name, data_type, udt_name, is_nullable, column_default \
                 from information_schema.columns where table_schema = $1 order by table_name, ordinal_position",
                &[s],
            )
            .await?;
        for r in cols {
            let (t, name): (String, String) = (r.get(0), r.get(1));
            let (dt, udt): (Option<String>, Option<String>) = (r.get(2), r.get(3));
            let nullable = r.get::<_, Option<String>>(4).as_deref() != Some("NO");
            let has_default = r.get::<_, Option<String>>(5).is_some();
            if let Some(tab) = out.tables.get_mut(&(s.clone(), t)) {
                let ty = type_of(dt.as_deref().unwrap_or(""), udt.as_deref().unwrap_or(""));
                tab.columns.push(Column { name, ty, nullable, has_default });
            }
        }
        let pks = c
            .query(
                "select kcu.table_name, kcu.column_name from information_schema.table_constraints tc \
                 join information_schema.key_column_usage kcu on tc.constraint_name = kcu.constraint_name \
                 and tc.table_name = kcu.table_name \
                 where tc.table_schema = $1 and kcu.table_schema = $1 and tc.constraint_type = 'PRIMARY KEY' \
                 order by kcu.table_name, kcu.ordinal_position",
                &[s],
            )
            .await?;
        for r in pks {
            let (t, col): (String, String) = (r.get(0), r.get(1));
            if let Some(tab) = out.tables.get_mut(&(s.clone(), t)) {
                tab.pk.push(col);
            }
        }
        let fks = c
            .query(
                "select tc.constraint_name, kcu.table_name, kcu.column_name, ccu.table_schema, ccu.table_name, \
                 ccu.column_name from information_schema.table_constraints tc \
                 join information_schema.key_column_usage kcu on tc.constraint_name = kcu.constraint_name \
                 and kcu.constraint_schema = tc.constraint_schema and tc.table_name = kcu.table_name \
                 join information_schema.constraint_column_usage ccu on ccu.constraint_name = tc.constraint_name \
                 and ccu.constraint_schema = tc.constraint_schema \
                 where tc.table_schema = $1 and kcu.table_schema = $1 and tc.constraint_type = 'FOREIGN KEY'",
                &[s],
            )
            .await?;
        let mut by_name: BTreeMap<String, Vec<Fk>> = BTreeMap::new();
        for r in fks {
            let fk = Fk {
                name: r.get(0),
                schema: s.clone(),
                table: r.get(1),
                column: r.get(2),
                ref_schema: r.get::<_, Option<String>>(3).unwrap_or_else(|| s.clone()),
                ref_table: r.get(4),
                ref_column: r.get(5),
            };
            by_name.entry(format!("{}.{}", fk.table, fk.name)).or_default().push(fk);
        }
        // single-column keys only: a composite key's columns can't be paired from these views alone
        out.fks.extend(by_name.into_values().filter(|v| v.len() == 1).flatten());
    }
    out.fks.retain(|f| out.tables.contains_key(&(f.ref_schema.clone(), f.ref_table.clone())));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_named_for_casts() {
        assert_eq!(type_of("timestamp with time zone", "timestamptz"), "timestamp with time zone");
        assert_eq!(type_of("ARRAY", "_text"), "text[]");
        assert_eq!(type_of("USER-DEFINED", "Mood"), "\"Mood\"");
        assert_eq!(type_of("", "int8"), "int8");
        assert_eq!(ident("a\"b"), "\"a\"\"b\"");
    }
}
