//! What the API serves: the tables and views of the served schemas, their columns and types, primary keys, the
//! single-column foreign keys between them (for embedding), and their functions (for `/rpc`). Tables are read from
//! `information_schema` and functions from `pg_proc`, which Postgres and the Chronos engine both have.

use fb_db::{Db, DbError};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    /// The type to cast values to (`text`, `bigint`, `timestamp with time zone`, `text[]`, `"public"."mood"`).
    pub ty: String,
    pub nullable: bool,
    pub has_default: bool,
    /// A generated column (`generated always as (...) stored`): the database computes it, a write can't set it.
    pub generated: bool,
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

/// One argument a function is called with (`IN`, `INOUT` or `VARIADIC`).
#[derive(Debug, Clone, PartialEq)]
pub struct Arg {
    /// Empty for an unnamed argument (it can't be passed by name).
    pub name: String,
    /// The type to cast its value to; `None` when the catalog doesn't name it (the value goes as text).
    pub ty: Option<String>,
    /// Whether it may be left out.
    pub has_default: bool,
}

/// What a function returns.
#[derive(Debug, Clone, PartialEq)]
pub enum Returns {
    Void,
    /// One value (or, if `set`, a column of them) of this type.
    Scalar(String),
    /// Rows of a served table or view (`returns [setof] <table>`).
    Table(String, String),
    /// Rows of these columns (`returns table(...)` or `out` arguments).
    Columns(Vec<Column>),
}

/// A function in a served schema, callable at `/rest/v1/rpc/<name>`.
#[derive(Debug, Clone)]
pub struct Function {
    pub schema: String,
    pub name: String,
    pub args: Vec<Arg>,
    pub returns: Returns,
    /// `returns setof ...` or `returns table(...)`.
    pub set: bool,
    /// `stable` or `immutable`: it may be called with `GET`.
    pub read_only: bool,
}

impl Function {
    /// `"schema"."name"`.
    pub fn sql(&self) -> String {
        format!("{}.{}", ident(&self.schema), ident(&self.name))
    }
}

#[derive(Debug, Default)]
pub struct Schema {
    pub tables: BTreeMap<(String, String), Table>,
    pub fks: Vec<Fk>,
    /// Functions by schema and name; more than one when it is overloaded.
    pub functions: BTreeMap<(String, String), Vec<Function>>,
}

impl Schema {
    pub fn table(&self, schema: &str, name: &str) -> Option<&Table> {
        self.tables.get(&(schema.to_string(), name.to_string()))
    }

    pub fn functions(&self, schema: &str, name: &str) -> &[Function] {
        self.functions.get(&(schema.to_string(), name.to_string())).map(Vec::as_slice).unwrap_or(&[])
    }
}

/// A name quoted for SQL.
pub fn ident(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

/// The SQL type a value is cast to, from `information_schema.columns`' `data_type`, `udt_schema` and `udt_name`. A type
/// of a schema of its own (an enum, an extension's type) is qualified with it, since that schema needn't be on the
/// search path; a system type goes by its plain name (the engine's built-in `vector` answers to no other).
fn type_of(data_type: &str, udt_schema: &str, udt: &str) -> String {
    let builtin = |t: &str| !t.is_empty() && t.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == ' ' || c == '_');
    let named = |n: &str| {
        if !udt_schema.is_empty() && udt_schema != "pg_catalog" {
            format!("{}.{}", ident(udt_schema), ident(n))
        } else if builtin(n) {
            n.to_string()
        } else {
            ident(n)
        }
    };
    match data_type {
        "ARRAY" => format!("{}[]", named(udt.trim_start_matches('_'))),
        "USER-DEFINED" => named(udt),
        "" => if builtin(udt) { udt.to_string() } else { "text".into() },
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
                "select table_name, column_name, data_type, udt_schema, udt_name, is_nullable, column_default \
                 from information_schema.columns where table_schema = $1 order by table_name, ordinal_position",
                &[s],
            )
            .await?;
        for r in cols {
            let (t, name): (String, String) = (r.get(0), r.get(1));
            let (dt, us, udt): (Option<String>, Option<String>, Option<String>) = (r.get(2), r.get(3), r.get(4));
            let nullable = r.get::<_, Option<String>>(5).as_deref() != Some("NO");
            let has_default = r.get::<_, Option<String>>(6).is_some();
            if let Some(tab) = out.tables.get_mut(&(s.clone(), t)) {
                let ty = type_of(dt.as_deref().unwrap_or(""), us.as_deref().unwrap_or(""), udt.as_deref().unwrap_or(""));
                tab.columns.push(Column { name, ty, nullable, has_default, generated: false });
            }
        }
        // generated columns, on their own: a database whose catalog lacks `is_generated` still serves its tables
        if let Ok(rows) = c
            .query(
                "select table_name, column_name from information_schema.columns \
                 where table_schema = $1 and is_generated = 'ALWAYS'",
                &[s],
            )
            .await
        {
            for r in rows {
                let (t, name): (String, String) = (r.get(0), r.get(1));
                if let Some(col) = out.tables.get_mut(&(s.clone(), t)).and_then(|t| t.columns.iter_mut().find(|c| c.name == name)) {
                    col.generated = true;
                }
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
    // functions: their rows, then the names of every argument type they use, in a second query (the Chronos engine
    // can't run a correlated subquery over `unnest` in a prepared statement)
    let mut found = vec![];
    for s in schemas {
        for r in c.query(FUNCTIONS, &[s]).await? {
            let oids: Vec<String> = r
                .get::<_, Option<String>>(7)
                .map(|t| oid_list(&t))
                .unwrap_or_default();
            found.push((s.clone(), r, oids));
        }
    }
    let mut all: Vec<String> = found.iter().flat_map(|(_, _, o)| o.iter().cloned()).collect();
    all.sort();
    all.dedup();
    let mut types: BTreeMap<String, String> = BTreeMap::new();
    if !all.is_empty() {
        // digits only, so written in: an array parameter is one more thing for the engine to get right
        all.retain(|o| o.chars().all(|c| c.is_ascii_digit()));
        let q = format!("select x, format_type(cast(x as oid), null) from unnest(cast('{{{}}}' as text[])) x", all.join(","));
        for r in c.query(&q, &[]).await? {
            if let Some(t) = r.get::<_, Option<String>>(1).filter(|t| t != "???" && !t.is_empty()) {
                types.insert(r.get(0), t);
            }
        }
    }
    // the engine's built-in vector type has no name in its catalog
    types.entry("90000".into()).or_insert_with(|| "vector".into());
    for (s, r, oids) in found {
        let f = function(
            &out,
            &s,
            r.get(0),
            r.get::<_, Option<Vec<String>>>(1).unwrap_or_default(),
            r.get::<_, Option<String>>(2).as_deref(),
            r.get::<_, Option<i32>>(3).unwrap_or(0).max(0) as usize,
            r.get::<_, Option<String>>(4).as_deref() != Some("v"),
            r.get::<_, Option<bool>>(5).unwrap_or(false),
            r.get::<_, Option<String>>(6).unwrap_or_default(),
            oids.iter().map(|o| types.get(o).cloned()).collect(),
        );
        out.functions.entry((s, f.name.clone())).or_default().push(f);
    }
    Ok(out)
}

/// The functions of a schema (not procedures or aggregates), with their argument types' oids as text.
const FUNCTIONS: &str = "select p.proname::text, p.proargnames, p.proargmodes::text, p.pronargdefaults::int, \
     p.provolatile::text, p.proretset, pg_get_function_result(p.oid), \
     coalesce(p.proallargtypes, p.proargtypes::oid[])::text \
     from pg_proc p join pg_namespace n on n.oid = p.pronamespace \
     where n.nspname = $1 and p.prokind = 'f' order by p.proname";

/// The oids in an array's text, `{23,25}` or `[0:1]={23,25}`.
fn oid_list(t: &str) -> Vec<String> {
    let t = t.rsplit_once('=').map(|(_, b)| b).unwrap_or(t);
    t.trim_matches(['{', '}']).split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// A function from its catalog row: `names` and `types` cover every argument (`out` ones too when `modes` is given,
/// as `{i,o,b,v,t}`); the last `defaults` callable arguments have defaults.
#[allow(clippy::too_many_arguments)]
fn function(
    s: &Schema,
    schema: &str,
    name: String,
    names: Vec<String>,
    modes: Option<&str>,
    defaults: usize,
    read_only: bool,
    set: bool,
    result: String,
    types: Vec<Option<String>>,
) -> Function {
    let modes: Vec<char> = match modes {
        Some(m) => m.trim_matches(['{', '}']).split(',').filter_map(|x| x.trim().chars().next()).collect(),
        None => vec!['i'; types.len()],
    };
    let mut args = vec![];
    let mut outs = vec![];
    for (i, m) in modes.iter().enumerate() {
        let n = names.get(i).cloned().unwrap_or_default();
        let ty = types.get(i).cloned().flatten();
        if matches!(m, 'i' | 'b' | 'v') {
            args.push(Arg { name: n.clone(), ty: ty.clone(), has_default: false });
        }
        if matches!(m, 'o' | 'b' | 't') {
            outs.push(Column { name: n, ty: ty.unwrap_or_else(|| "text".into()), nullable: true, has_default: false, generated: false });
        }
    }
    let k = args.len();
    for a in args.iter_mut().skip(k.saturating_sub(defaults)) {
        a.has_default = true;
    }
    // "returns a set" from the declared result, not `proretset`: the Chronos engine (0.9.3) reports `proretset` true
    // for any function returning a table's row type, `SETOF` or not
    let declared = result.trim();
    let set = if declared.starts_with("SETOF ") || declared.starts_with("TABLE(") { true } else { set && declared.is_empty() };
    let shape = result.trim().strip_prefix("SETOF ").unwrap_or(result.trim()).trim().to_string();
    let returns = if shape == "void" {
        Returns::Void
    } else if shape.starts_with("TABLE(") || (!outs.is_empty() && shape == "record") {
        Returns::Columns(outs)
    } else {
        // `items`, `public.items` or `"My table"`: a served table's rows
        let unq = |x: &str| x.trim_matches('"').replace("\"\"", "\"");
        let (ts, tn) = match shape.split_once('.') {
            Some((a, b)) => (unq(a), unq(b)),
            None => (schema.to_string(), unq(&shape)),
        };
        if s.table(&ts, &tn).is_some() { Returns::Table(ts, tn) } else { Returns::Scalar(shape) }
    };
    Function { schema: schema.to_string(), name, args, returns, set, read_only }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_are_named_for_casts() {
        assert_eq!(type_of("timestamp with time zone", "pg_catalog", "timestamptz"), "timestamp with time zone");
        assert_eq!(type_of("ARRAY", "pg_catalog", "_text"), "text[]");
        // an enum is qualified: its schema may be served without being on the search path
        assert_eq!(type_of("USER-DEFINED", "public", "Mood"), "\"public\".\"Mood\"");
        assert_eq!(type_of("USER-DEFINED", "api", "feel"), "\"api\".\"feel\"");
        assert_eq!(type_of("ARRAY", "api", "_feel"), "\"api\".\"feel\"[]");
        // the engine's vector is a system type, by its plain name
        assert_eq!(type_of("USER-DEFINED", "pg_catalog", "vector"), "vector");
        assert_eq!(type_of("", "", "int8"), "int8");
        assert_eq!(ident("a\"b"), "\"a\"\"b\"");
    }

    #[test]
    fn functions_read_from_the_catalog() {
        let mut s = Schema::default();
        s.tables.insert(("public".into(), "items".into()), Table { schema: "public".into(), name: "items".into(), view: false, columns: vec![], pk: vec![] });
        let t = |x: &str| Some(x.to_string());
        let add = function(&s, "public", "add".into(), vec!["a".into(), "b".into()], None, 1, false, false, "integer".into(), vec![t("integer"), t("integer")]);
        assert_eq!(add.args, vec![Arg { name: "a".into(), ty: t("integer"), has_default: false }, Arg { name: "b".into(), ty: t("integer"), has_default: true }]);
        assert_eq!(add.returns, Returns::Scalar("integer".into()));
        let find = function(&s, "public", "find".into(), vec!["q".into()], None, 0, true, true, "SETOF items".into(), vec![t("text")]);
        assert_eq!(find.returns, Returns::Table("public".into(), "items".into()));
        assert!(find.set && find.read_only);
        let pairs = function(&s, "public", "pairs".into(), vec!["n".into(), "k".into(), "v".into()], Some("{i,t,t}"), 0, false, true, "TABLE(k integer, v text)".into(), vec![t("integer"), t("integer"), t("text")]);
        assert_eq!(pairs.args.len(), 1);
        match pairs.returns {
            Returns::Columns(c) => assert_eq!(c.iter().map(|c| (c.name.as_str(), c.ty.as_str())).collect::<Vec<_>>(), vec![("k", "integer"), ("v", "text")]),
            r => panic!("{r:?}"),
        }
        let noop = function(&s, "public", "noop".into(), vec![], None, 0, false, false, "void".into(), vec![]);
        assert_eq!(noop.returns, Returns::Void);
        let names = function(&s, "public", "names".into(), vec![], None, 0, false, true, "SETOF text".into(), vec![]);
        assert_eq!(names.returns, Returns::Scalar("text".into()));
        // a vector the catalog couldn't name goes as text
        let v = function(&s, "public", "v".into(), vec!["e".into()], None, 0, false, false, "integer".into(), vec![None]);
        assert_eq!(v.args[0].ty, None);
        assert_eq!(oid_list("[0:1]={23,90000}"), ["23", "90000"]);
        assert_eq!(oid_list("{25}"), ["25"]);
        assert!(oid_list("{}").is_empty());
    }
}
