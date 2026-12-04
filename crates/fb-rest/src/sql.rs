//! A `Query` as SQL. Names are checked against the schema cache and quoted; every value is a parameter, cast to its
//! column's type. The SQL is plain enough for Postgres and the Chronos engine alike: correlated subqueries for
//! embedded tables (no lateral joins), `json_agg` for the result, `json_populate_record(set)` to read bodies.

use crate::error::{Res, RestError};
use crate::query::{Cond, Item, Op, Order, Query, Val};
use crate::schema::{Function, Returns, Schema, Table, ident};
use serde_json::Value;

/// A statement and its parameters (all text, cast in the SQL).
#[derive(Debug, Default)]
pub struct Stmt {
    pub sql: String,
    pub params: Vec<String>,
}

impl Stmt {
    fn param(&mut self, v: impl Into<String>, ty: &str) -> String {
        self.params.push(v.into());
        // sent as text, then cast: left bare, `$n` takes the target's type and a Rust string can't be sent as that
        format!("cast(${}::text as {ty})", self.params.len())
    }
}

/// How the body's rows meet existing ones (`Prefer: resolution=...`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Conflict {
    Error,
    Merge,
    Ignore,
}

fn column<'a>(t: &'a Table, name: &str) -> Res<&'a crate::schema::Column> {
    t.column(name).ok_or_else(|| RestError::no_column(&t.name, name))
}

/// `t0."col"`, or `"col"` without a qualifier.
fn qcol(q: Option<&str>, c: &str) -> String {
    match q {
        Some(q) => format!("{q}.{}", ident(c)),
        None => ident(c),
    }
}

fn cond(s: &mut Stmt, t: &Table, q: Option<&str>, c: &Cond) -> Res<String> {
    Ok(match c {
        Cond::And(v) if v.is_empty() => "true".into(),
        Cond::Or(v) if v.is_empty() => "false".into(),
        Cond::And(v) => format!("({})", v.iter().map(|x| cond(s, t, q, x)).collect::<Res<Vec<_>>>()?.join(" and ")),
        Cond::Or(v) => format!("({})", v.iter().map(|x| cond(s, t, q, x)).collect::<Res<Vec<_>>>()?.join(" or ")),
        Cond::Not(x) => format!("not ({})", cond(s, t, q, x)?),
        Cond::Leaf { col, op, val } => {
            let ty = column(t, col)?.ty.clone();
            let c = qcol(q, col);
            let one = |v: &Val| match v {
                Val::One(x) => Ok(x.clone()),
                Val::List(_) => Err(RestError::parse(format!("{col}: one value, not a list"))),
            };
            match op {
                Op::Eq | Op::Neq | Op::Gt | Op::Gte | Op::Lt | Op::Lte | Op::Cs | Op::Cd => {
                    let sym = match op {
                        Op::Eq => "=",
                        Op::Neq => "<>",
                        Op::Gt => ">",
                        Op::Gte => ">=",
                        Op::Lt => "<",
                        Op::Lte => "<=",
                        Op::Cs => "@>",
                        _ => "<@",
                    };
                    let p = s.param(one(val)?, &ty);
                    format!("{c} {sym} {p}")
                }
                Op::Like | Op::Ilike => {
                    let p = s.param(one(val)?, "text");
                    format!("cast({c} as text) {} {p}", if *op == Op::Like { "like" } else { "ilike" })
                }
                Op::Is => format!("{c} is {}", one(val)?),
                Op::In => match val {
                    Val::List(v) if v.is_empty() => "false".into(),
                    Val::List(v) => {
                        let ps: Vec<String> = v.iter().map(|x| s.param(x.clone(), &ty)).collect();
                        format!("{c} in ({})", ps.join(", "))
                    }
                    Val::One(_) => return Err(RestError::parse(format!("{col}: in takes a list"))),
                },
            }
        }
    })
}

fn where_clause(s: &mut Stmt, t: &Table, q: Option<&str>, filters: &[Cond]) -> Res<String> {
    if filters.is_empty() {
        return Ok(String::new());
    }
    let parts = filters.iter().map(|c| cond(s, t, q, c)).collect::<Res<Vec<_>>>()?;
    Ok(format!(" where {}", parts.join(" and ")))
}

fn order_clause(t: &Table, q: Option<&str>, order: &[Order]) -> Res<String> {
    if order.is_empty() {
        // a stable order, so pages don't overlap
        return Ok(if t.pk.is_empty() {
            String::new()
        } else {
            format!(" order by {}", t.pk.iter().map(|c| qcol(q, c)).collect::<Vec<_>>().join(", "))
        });
    }
    let mut parts = vec![];
    for o in order {
        column(t, &o.col)?;
        let mut p = format!("{} {}", qcol(q, &o.col), if o.desc { "desc" } else { "asc" });
        match o.nulls_first {
            Some(true) => p.push_str(" nulls first"),
            Some(false) => p.push_str(" nulls last"),
            None => {}
        }
        parts.push(p);
    }
    Ok(format!(" order by {}", parts.join(", ")))
}

/// The relationship `rel` from table `t`: (the other table, its column, `t`'s column, whether it is one row).
fn relation<'a>(schema: &'a Schema, t: &Table, rel: &str, hint: Option<&str>) -> Res<(&'a Table, String, String, bool)> {
    let mut found = vec![];
    for f in &schema.fks {
        let fits = |col: &str| hint.is_none_or(|h| h == col || h == f.name);
        // t.column -> rel.ref_column: one row of rel
        if f.schema == t.schema && f.table == t.name && f.ref_table == rel && fits(&f.column) {
            if let Some(o) = schema.table(&f.ref_schema, &f.ref_table) {
                found.push((o, f.ref_column.clone(), f.column.clone(), true));
            }
        }
        // rel.column -> t.ref_column: many rows of rel
        if f.ref_schema == t.schema && f.ref_table == t.name && f.table == rel && fits(&f.column) {
            if let Some(o) = schema.table(&f.schema, &f.table) {
                found.push((o, f.column.clone(), f.ref_column.clone(), false));
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(RestError::new(
            axum::http::StatusCode::BAD_REQUEST,
            "PGRST200",
            format!("no foreign key joins {} and {rel}", t.name),
        )
        .hint("embedding follows single-column foreign keys between served tables")),
        _ => Err(RestError::new(
            axum::http::StatusCode::MULTIPLE_CHOICES,
            "PGRST201",
            format!("more than one foreign key joins {} and {rel}", t.name),
        )
        .hint(format!("name the column: {rel}!<column>(...)"))),
    }
}

fn select_list(s: &Schema, t: &Table, q: &str, items: &[Item], depth: u8) -> Res<String> {
    let mut parts = vec![];
    for it in items {
        match it {
            Item::Star => parts.push(format!("{q}.*")),
            Item::Col { name, alias } => {
                column(t, name)?;
                parts.push(match alias {
                    Some(a) => format!("{} as {}", qcol(Some(q), name), ident(a)),
                    None => qcol(Some(q), name),
                });
            }
            Item::Embed { rel, hint, alias, items } => {
                if depth > 0 {
                    return Err(RestError::parse("tables embed one level deep"));
                }
                let (o, their, ours, one) = relation(s, t, rel, hint.as_deref())?;
                let inner = select_list(s, o, "t1", items, depth + 1)?;
                let from = format!("select {inner} from {} as t1 where t1.{} = {q}.{}", o.sql(), ident(&their), ident(&ours));
                let name = ident(alias.as_deref().unwrap_or(rel));
                parts.push(if one {
                    format!("(select row_to_json(e) from ({from} limit 1) e) as {name}")
                } else {
                    format!("(select coalesce(json_agg(e), '[]') from ({from}) e) as {name}")
                });
            }
        }
    }
    Ok(parts.join(", "))
}

/// The rows a read returns, as one JSON array (`text`), and, if `count`, the number of rows matching in all.
pub fn read(s: &Schema, t: &Table, q: &Query, limit: u64, offset: u64, count: bool) -> Res<(Stmt, Option<Stmt>)> {
    read_from(s, t, q, limit, offset, count, Stmt::default(), &t.sql())
}

/// `read` over `from` (a table, or a function's call whose parameters are already in `st`), its rows shaped as `t`'s.
#[allow(clippy::too_many_arguments)]
fn read_from(s: &Schema, t: &Table, q: &Query, limit: u64, offset: u64, count: bool, mut st: Stmt, from: &str) -> Res<(Stmt, Option<Stmt>)> {
    let mut counted = if count { Some(Stmt { sql: String::new(), params: st.params.clone() }) } else { None };
    let list = select_list(s, t, "t0", &q.select, 0)?;
    let w = where_clause(&mut st, t, Some("t0"), &q.filters)?;
    let o = order_clause(t, Some("t0"), &q.order)?;
    st.sql = format!(
        "select coalesce(json_agg(r), '[]')::text from (select {list} from {from} as t0{w}{o} limit {limit} offset {offset}) r"
    );
    if let Some(c) = counted.as_mut() {
        let w = where_clause(c, t, Some("t0"), &q.filters)?;
        c.sql = format!("select count(*) from {from} as t0{w}");
    }
    Ok((st, counted))
}

/// An argument's value as the text its type reads: a JSON array as a Postgres array for an array type (`{1,2}`), as
/// JSON otherwise (`json`, `jsonb`, and `vector`, which reads `[1,2,3]`); an object as JSON; `None` for null.
pub fn arg_text(v: &Value, ty: Option<&str>) -> Option<String> {
    fn elem(v: &Value) -> String {
        match v {
            Value::Null => "NULL".into(),
            Value::Array(a) => format!("{{{}}}", a.iter().map(elem).collect::<Vec<_>>().join(",")),
            Value::String(x) => format!("\"{}\"", x.replace('\\', "\\\\").replace('"', "\\\"")),
            Value::Object(_) => format!("\"{}\"", v.to_string().replace('\\', "\\\\").replace('"', "\\\"")),
            x => x.to_string(),
        }
    }
    match v {
        Value::Null => None,
        Value::String(x) => Some(x.clone()),
        Value::Array(_) if ty.is_some_and(|t| t.ends_with("[]")) => Some(elem(v)),
        x => Some(x.to_string()),
    }
}

/// A call of `f` with `args` (name, value as text or `None` for null), as one JSON array of what it returns (`text`)
/// and, if `count` and it returns rows, their number. Rows of a table or of `returns table(...)` take `q`'s select,
/// filters, order and paging like a table's; a column of values takes only paging, and one value none of them.
#[allow(clippy::too_many_arguments)]
pub fn call(
    s: &Schema,
    f: &Function,
    args: &[(String, Option<String>)],
    q: &Query,
    limit: u64,
    offset: u64,
    count: bool,
) -> Res<(Stmt, Option<Stmt>)> {
    let mut st = Stmt::default();
    let mut passed = vec![];
    for (name, v) in args {
        let a = f.args.iter().find(|a| &a.name == name).ok_or_else(|| RestError::parse(format!("{}: no argument {name}", f.name)))?;
        let val = match (v, &a.ty) {
            (None, Some(ty)) => format!("cast(null as {ty})"),
            (None, None) => "null".into(),
            (Some(x), Some(ty)) => st.param(x.clone(), ty),
            (Some(x), None) => st.param(x.clone(), "text"),
        };
        passed.push(format!("{} => {val}", ident(name)));
    }
    let from = format!("{}({})", f.sql(), passed.join(", "));
    let shaped = q.select != vec![Item::Star] || !q.filters.is_empty() || !q.order.is_empty();
    let table = match &f.returns {
        Returns::Table(ts, tn) => s.table(ts, tn).cloned(),
        Returns::Columns(cols) => Some(Table { schema: f.schema.clone(), name: f.name.clone(), view: true, columns: cols.clone(), pk: vec![] }),
        _ => None,
    };
    match table {
        Some(t) if f.set => read_from(s, &t, q, limit, offset, count, st, &from),
        _ if shaped => Err(RestError::parse(format!(
            "{} returns {}: select, filters and order apply to functions that return rows",
            f.name,
            if f.set { "a column of values" } else { "one value" }
        ))),
        _ => {
            let counted = if count && f.set {
                Some(Stmt { sql: format!("select count(*) from {from} as r"), params: st.params.clone() })
            } else {
                None
            };
            st.sql = if f.set {
                // a column of values, paged; `p(r)` names the value so it is aggregated as itself, not as a row
                format!("select coalesce(json_agg(r), '[]')::text from (select r from {from} as r limit {limit} offset {offset}) as p(r)")
            } else {
                format!("select coalesce(json_agg(r), '[]')::text from {from} as r")
            };
            Ok((st, counted))
        }
    }
}

/// What a write returns: the changed rows (shaped by `select`) as one JSON array, from the CTE `w`.
fn returning(s: &Schema, t: &Table, q: &Query) -> Res<String> {
    let list = select_list(s, t, "t0", &q.select, 0)?;
    Ok(format!("select coalesce(json_agg(r), '[]')::text from (select {list} from w as t0) r"))
}

/// The rows of a body: one object or an array of them.
pub fn rows(body: &Value) -> Res<Vec<&serde_json::Map<String, Value>>> {
    match body {
        Value::Object(o) => Ok(vec![o]),
        Value::Array(a) => a
            .iter()
            .map(|v| v.as_object().ok_or_else(|| RestError::parse("each row in the body is a JSON object")))
            .collect(),
        _ => Err(RestError::parse("the body is a JSON object or an array of them")),
    }
}

/// The columns a write sets: `columns=` if given, else every key the body's rows use (in first-seen order).
fn body_columns(t: &Table, rows: &[&serde_json::Map<String, Value>], only: Option<&[String]>) -> Res<Vec<String>> {
    let mut cols: Vec<String> = vec![];
    match only {
        Some(c) => cols.extend(c.iter().cloned()),
        None => {
            for r in rows {
                for k in r.keys() {
                    if !cols.contains(k) {
                        cols.push(k.clone());
                    }
                }
            }
        }
    }
    for c in &cols {
        column(t, c)?;
    }
    Ok(cols)
}

/// An insert (or upsert) of `body`'s rows. `returning`: the rows come back (else only their number).
pub fn insert(
    s: &Schema,
    t: &Table,
    q: &Query,
    body: &Value,
    conflict: Conflict,
    want_rows: bool,
) -> Res<Option<Stmt>> {
    let rs = rows(body)?;
    if rs.is_empty() {
        return Ok(None);
    }
    let cols = body_columns(t, &rs, q.columns.as_deref())?;
    let mut st = Stmt::default();
    let json = st.param(body_array(body), "json");
    let into = if cols.is_empty() {
        // every column takes its default
        return Err(RestError::parse("the row has no columns: send at least one"));
    } else {
        cols.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ")
    };
    let on = match conflict {
        Conflict::Error => String::new(),
        Conflict::Merge | Conflict::Ignore => {
            let keys = match &q.on_conflict {
                Some(k) => k.clone(),
                None if !t.pk.is_empty() => t.pk.clone(),
                None => return Err(RestError::parse(format!("{} has no primary key: name on_conflict=columns", t.name))),
            };
            for k in &keys {
                column(t, k)?;
            }
            let target = keys.iter().map(|k| ident(k)).collect::<Vec<_>>().join(", ");
            let set: Vec<String> =
                cols.iter().filter(|c| !keys.contains(c)).map(|c| format!("{} = excluded.{}", ident(c), ident(c))).collect();
            if conflict == Conflict::Ignore || set.is_empty() {
                format!(" on conflict ({target}) do nothing")
            } else {
                format!(" on conflict ({target}) do update set {}", set.join(", "))
            }
        }
    };
    let ins = format!(
        "insert into {tab} ({into}) select {into} from json_populate_recordset(null::{tab}, {json}){on}",
        tab = t.sql()
    );
    st.sql = if want_rows { format!("with w as ({ins} returning *) {}", returning(s, t, q)?) } else { ins };
    Ok(Some(st))
}

fn body_array(body: &Value) -> String {
    match body {
        Value::Array(_) => body.to_string(),
        v => Value::Array(vec![v.clone()]).to_string(),
    }
}

/// Filters are required for updates and deletes: one without would change every row the caller may see.
fn need_filters(q: &Query, what: &str) -> Res<()> {
    if q.filters.is_empty() {
        return Err(RestError::parse(format!("{what} needs a filter")).hint(
            "add one, e.g. ?id=eq.5; to touch every row on purpose, filter on a column that always holds, e.g. ?id=not.is.null",
        ));
    }
    Ok(())
}

pub fn update(s: &Schema, t: &Table, q: &Query, body: &Value, want_rows: bool) -> Res<Stmt> {
    need_filters(q, "an update")?;
    let Value::Object(o) = body else { return Err(RestError::parse("an update's body is one JSON object")) };
    if o.is_empty() {
        return Err(RestError::parse("the body names no column to change"));
    }
    let cols = body_columns(t, &[o], q.columns.as_deref())?;
    let mut st = Stmt::default();
    let json = st.param(body.to_string(), "json");
    let tab = t.sql();
    let set: Vec<String> = cols
        .iter()
        .map(|c| format!("{} = (select x.{} from json_populate_record(null::{tab}, {json}) x)", ident(c), ident(c)))
        .collect();
    let w = where_clause(&mut st, t, None, &q.filters)?;
    let up = format!("update {tab} set {}{w}", set.join(", "));
    st.sql = if want_rows { format!("with w as ({up} returning *) {}", returning(s, t, q)?) } else { up };
    Ok(st)
}

pub fn delete(s: &Schema, t: &Table, q: &Query, want_rows: bool) -> Res<Stmt> {
    need_filters(q, "a delete")?;
    let mut st = Stmt::default();
    let w = where_clause(&mut st, t, None, &q.filters)?;
    let del = format!("delete from {}{w}", t.sql());
    st.sql = if want_rows { format!("with w as ({del} returning *) {}", returning(s, t, q)?) } else { del };
    Ok(st)
}

/// `select 1` from `t` where its primary key is `pk` (as text): whether a row is visible to the caller.
pub fn visible(t: &Table, pk: &[(String, String)]) -> Res<Stmt> {
    let mut st = Stmt::default();
    let mut parts = vec![];
    for (c, v) in pk {
        let ty = column(t, c)?.ty.clone();
        let p = st.param(v.clone(), &ty);
        parts.push(format!("{} = {p}", ident(c)));
    }
    st.sql = format!("select 1 from {} where {} limit 1", t.sql(), parts.join(" and "));
    Ok(st)
}

/// The row of `t` whose primary key is `pk`, as one JSON text (no row: nothing): all columns, or only `cols`.
pub fn row_json(t: &Table, pk: &[(String, String)], cols: Option<&[String]>) -> Res<Stmt> {
    let mut st = Stmt::default();
    let mut parts = vec![];
    for (c, v) in pk {
        let ty = column(t, c)?.ty.clone();
        let p = st.param(v.clone(), &ty);
        parts.push(format!("{} = {p}", ident(c)));
    }
    let list = match cols {
        None => "*".to_string(),
        Some(cs) => cs.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", "),
    };
    st.sql = format!(
        "select cast(row_to_json(x) as text) from (select {list} from {} where {} limit 1) x",
        t.sql(),
        parts.join(" and ")
    );
    Ok(st)
}

/// One boolean per column of `t`, in order: whether the current role may select it.
pub fn readable(t: &Table) -> Stmt {
    let mut st = Stmt::default();
    let name = st.param(t.sql(), "text");
    let checks: Vec<String> = t
        .columns
        .iter()
        .map(|c| {
            let p = st.param(c.name.clone(), "text");
            format!("has_column_privilege({name}, {p}, 'SELECT')")
        })
        .collect();
    st.sql = format!("select {}", checks.join(", "));
    st
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Column, Fk};

    fn schema() -> Schema {
        let col = |n: &str, ty: &str| Column { name: n.into(), ty: ty.into(), nullable: true, has_default: false };
        let mut s = Schema::default();
        s.tables.insert(
            ("public".into(), "notes".into()),
            Table {
                schema: "public".into(),
                name: "notes".into(),
                view: false,
                columns: vec![col("id", "text"), col("n", "integer"), col("owner", "text")],
                pk: vec!["id".into()],
            },
        );
        s.tables.insert(
            ("public".into(), "tags".into()),
            Table {
                schema: "public".into(),
                name: "tags".into(),
                view: false,
                columns: vec![col("id", "text"), col("note_id", "text"), col("name", "text")],
                pk: vec!["id".into()],
            },
        );
        s.fks.push(Fk {
            name: "tags_note_id_fkey".into(),
            schema: "public".into(),
            table: "tags".into(),
            column: "note_id".into(),
            ref_schema: "public".into(),
            ref_table: "notes".into(),
            ref_column: "id".into(),
        });
        s
    }

    #[test]
    fn reads_cast_every_value_and_embed_both_ways() {
        let s = schema();
        let t = s.table("public", "notes").unwrap();
        let q = Query::parse(Some("select=id,tags(name)&n=gt.3&id=in.(a,b)&order=n.desc&owner=like.*x*")).unwrap();
        let (st, count) = read(&s, t, &q, 10, 0, true).unwrap();
        assert!(st.sql.contains("t0.\"n\" > cast($1::text as integer)"), "{}", st.sql);
        assert!(st.sql.contains("t0.\"id\" in (cast($2::text as text), cast($3::text as text))"), "{}", st.sql);
        assert!(st.sql.contains("cast(t0.\"owner\" as text) like cast($4::text as text)"), "{}", st.sql);
        assert!(st.sql.contains("coalesce(json_agg(e), '[]') from (select t1.\"name\" from \"public\".\"tags\" as t1 where t1.\"note_id\" = t0.\"id\")"), "{}", st.sql);
        assert!(st.sql.ends_with("order by t0.\"n\" desc limit 10 offset 0) r"), "{}", st.sql);
        assert_eq!(st.params, vec!["3", "a", "b", "%x%"]);
        assert_eq!(count.unwrap().params.len(), 4);

        let tags = s.table("public", "tags").unwrap();
        let q = Query::parse(Some("select=name,note:notes(n)")).unwrap();
        let (st, _) = read(&s, tags, &q, 10, 0, false).unwrap();
        assert!(st.sql.contains("(select row_to_json(e) from (select t1.\"n\" from \"public\".\"notes\" as t1 where t1.\"id\" = t0.\"note_id\" limit 1) e) as \"note\""), "{}", st.sql);
    }

    #[test]
    fn unknown_names_are_refused() {
        let s = schema();
        let t = s.table("public", "notes").unwrap();
        for raw in ["select=nope", "nope=eq.1", "order=nope", "select=id,users(*)"] {
            assert!(read(&s, t, &Query::parse(Some(raw)).unwrap(), 10, 0, false).is_err(), "{raw}");
        }
        assert!(update(&s, t, &Query::default(), &serde_json::json!({"n": 1}), false).is_err(), "no filter");
        assert!(delete(&s, t, &Query::default(), false).is_err(), "no filter");
    }

    #[test]
    fn upserts_name_their_key() {
        let s = schema();
        let t = s.table("public", "notes").unwrap();
        let st = insert(&s, t, &Query::default(), &serde_json::json!([{"id": "a", "n": 1}]), Conflict::Merge, true)
            .unwrap()
            .unwrap();
        assert!(st.sql.contains("on conflict (\"id\") do update set \"n\" = excluded.\"n\""), "{}", st.sql);
        assert!(st.sql.starts_with("with w as (insert into \"public\".\"notes\" (\"id\", \"n\")"), "{}", st.sql);
        assert!(insert(&s, t, &Query::default(), &serde_json::json!({"nope": 1}), Conflict::Error, false).is_err());
    }
}
