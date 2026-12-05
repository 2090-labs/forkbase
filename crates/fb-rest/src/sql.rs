//! A `Query` as SQL. Names are checked against the schema cache and quoted; every value is a parameter, cast to its
//! column's type. The SQL is plain enough for Postgres and the Chronos engine alike: correlated subqueries for
//! embedded tables (no lateral joins), at any depth, `exists` for `!inner` and for junction tables, `json_agg` for the
//! result, `json_populate_record(set)` to read bodies. A read is always one statement.

use crate::error::{Res, RestError};
use crate::query::{Cond, Item, Op, Order, Query, Sub, Val};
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

/// How an embedded table joins its parent.
enum Join<'a> {
    /// `other.their = parent.ours`; `one`: at most one row (a many-to-one key, or one-to-one).
    Direct { their: String, ours: String, one: bool },
    /// Through a junction table whose key holds both foreign keys: `junction.j_ours -> parent.ours` and
    /// `junction.j_theirs -> other.theirs`. Always many rows.
    Junction { junction: &'a Table, j_ours: String, ours: String, j_theirs: String, theirs: String },
}

impl Join<'_> {
    fn one(&self) -> bool {
        matches!(self, Join::Direct { one: true, .. })
    }

    /// The condition joining `alias` (the embedded table) to `parent`; `j` names the junction's alias.
    fn on(&self, parent: &str, alias: &str, j: &str) -> String {
        match self {
            Join::Direct { their, ours, .. } => format!("{alias}.{} = {parent}.{}", ident(their), ident(ours)),
            Join::Junction { junction, j_ours, ours, j_theirs, theirs } => format!(
                "exists (select 1 from {} as {j} where {j}.{} = {alias}.{} and {j}.{} = {parent}.{})",
                junction.sql(),
                ident(j_theirs),
                ident(theirs),
                ident(j_ours),
                ident(ours)
            ),
        }
    }
}

/// The relationship `rel` from table `t`: the other table and how it joins. A foreign key either way, or a junction
/// table whose primary key holds a foreign key to each (many-to-many); `hint` picks one of several by the key's name,
/// its column, or the junction's name.
fn relation<'a>(schema: &'a Schema, t: &Table, rel: &str, hint: Option<&str>) -> Res<(&'a Table, Join<'a>)> {
    let mut found = vec![];
    for f in &schema.fks {
        let fits = |col: &str| hint.is_none_or(|h| h == col || h == f.name);
        // t.column -> rel.ref_column: one row of rel
        if f.schema == t.schema && f.table == t.name && f.ref_table == rel && fits(&f.column) {
            if let Some(o) = schema.table(&f.ref_schema, &f.ref_table) {
                found.push((o, Join::Direct { their: f.ref_column.clone(), ours: f.column.clone(), one: true }));
            }
        }
        // rel.column -> t.ref_column: many rows of rel (one, if that column is rel's whole key)
        if f.ref_schema == t.schema && f.ref_table == t.name && f.table == rel && fits(&f.column) {
            if let Some(o) = schema.table(&f.schema, &f.table) {
                let one = o.pk.len() == 1 && o.pk[0] == f.column;
                found.push((o, Join::Direct { their: f.column.clone(), ours: f.ref_column.clone(), one }));
            }
        }
    }
    // junctions: j.a -> t and j.b -> rel, both of j's key
    for f1 in schema.fks.iter().filter(|f| f.ref_schema == t.schema && f.ref_table == t.name) {
        let Some(j) = schema.table(&f1.schema, &f1.table) else { continue };
        if (j.schema == t.schema && j.name == t.name) || j.name == rel || !j.pk.contains(&f1.column) {
            continue;
        }
        for f2 in schema.fks.iter().filter(|f| f.schema == j.schema && f.table == j.name && f.ref_table == rel) {
            if (f2.name == f1.name && f2.column == f1.column) || !j.pk.contains(&f2.column) {
                continue;
            }
            if hint.is_some_and(|h| h != j.name && h != f1.name && h != f2.name && h != f1.column && h != f2.column) {
                continue;
            }
            if let Some(o) = schema.table(&f2.ref_schema, &f2.ref_table) {
                found.push((
                    o,
                    Join::Junction {
                        junction: j,
                        j_ours: f1.column.clone(),
                        ours: f1.ref_column.clone(),
                        j_theirs: f2.column.clone(),
                        theirs: f2.ref_column.clone(),
                    },
                ));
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
        .hint("embedding follows single-column foreign keys between served tables, or a junction table whose primary key holds a key to each")),
        _ => Err(RestError::new(
            axum::http::StatusCode::MULTIPLE_CHOICES,
            "PGRST201",
            format!("more than one relationship joins {} and {rel}", t.name),
        )
        .hint(format!("name the foreign key, its column or the junction table: {rel}!<name>(...)"))),
    }
}

/// One entry of a select list: an expression, and the name it is given (`bare`: the expression names itself).
struct Sel {
    expr: String,
    name: String,
    bare: bool,
}

impl Sel {
    fn sql(&self) -> String {
        if self.bare { self.expr.clone() } else { format!("{} as {}", self.expr, ident(&self.name)) }
    }
}

/// Postgres takes at most 100 arguments to a function: 50 key/value pairs to `json_build_object`.
const MAX_PAIRS: usize = 50;

/// An embedded row of table alias `b` as JSON: `row_to_json(b)` for `*` alone, else `json_build_object` of each
/// entry of `cols` (its select list, `*` expanded). Past `MAX_PAIRS` entries, one object per chunk of them, joined as
/// text into one (in order, as PostgREST gives them): `{` + each object's text without its braces + `}`.
fn embed_object(b: &str, items: &[Item], cols: &[Sel]) -> String {
    if matches!(items, [Item::Star]) {
        return format!("row_to_json({b})");
    }
    let object = |cols: &[Sel]| {
        let pairs = cols.iter().map(|c| format!("'{}', {}", c.name.replace('\'', "''"), c.expr)).collect::<Vec<_>>();
        format!("json_build_object({})", pairs.join(", "))
    };
    if cols.len() <= MAX_PAIRS {
        return object(cols);
    }
    let inside = cols.chunks(MAX_PAIRS).map(|c| format!("left(substr(cast({} as text), 2), -1)", object(c))).collect::<Vec<_>>();
    format!("cast('{{' || {} || '}}' as json)", inside.join(" || ', ' || "))
}

/// The embed among `items` reached by `name` (its alias, else its table).
fn embed_named<'i>(items: &'i [Item], name: &str) -> Option<&'i Item> {
    items.iter().find(|i| i.embed_name() == Some(name))
}

/// Builds a read's SQL: the select list, the filters, the order, at every depth, noting which embed paths of the
/// query string were used (one that names no embed is an error, not ignored).
struct Build<'a> {
    s: &'a Schema,
    q: &'a Query,
    used: std::collections::BTreeSet<String>,
}

fn path_key(path: &[String]) -> String {
    path.join(".")
}

impl<'a> Build<'a> {
    fn new(s: &'a Schema, q: &'a Query) -> Build<'a> {
        Build { s, q, used: Default::default() }
    }

    fn sub(&mut self, path: &[String]) -> Option<&'a Sub> {
        let k = path_key(path);
        let q: &'a Query = self.q;
        let found = q.embeds.get(&k);
        if found.is_some() {
            self.used.insert(k);
        }
        found
    }

    /// Every embed path of the query string was an embed of the select.
    fn check_used(&self) -> Res<()> {
        match self.q.embeds.keys().find(|k| !self.used.contains(*k)) {
            Some(k) => Err(RestError::parse(format!("{k}: there is no embedded table {k} in select")).hint("filter an embed by its alias, or by its table's name when it has none: author.name=eq.x")),
            None => Ok(()),
        }
    }

    /// The select list of `t` (aliased `a`) at `depth`; `expand`: `*` as each column (for a spread).
    fn list(&mut self, st: &mut Stmt, t: &Table, a: &str, items: &[Item], path: &[String], depth: u8, expand: bool) -> Res<Vec<Sel>> {
        let mut out = vec![];
        for it in items {
            match it {
                Item::Star if expand => {
                    out.extend(t.columns.iter().map(|c| Sel { expr: qcol(Some(a), &c.name), name: c.name.clone(), bare: false }))
                }
                Item::Star => out.push(Sel { expr: format!("{a}.*"), name: "*".into(), bare: true }),
                Item::Col { name, alias } => {
                    column(t, name)?;
                    out.push(match alias {
                        Some(al) => Sel { expr: qcol(Some(a), name), name: al.clone(), bare: false },
                        None => Sel { expr: qcol(Some(a), name), name: name.clone(), bare: true },
                    });
                }
                Item::Embed { rel, hint, items: inner, spread, .. } => {
                    let (o, join) = relation(self.s, t, rel, hint.as_deref())?;
                    let name = it.embed_name().unwrap_or(rel).to_string();
                    let mut p = path.to_vec();
                    p.push(name.clone());
                    let b = format!("t{}", depth + 1);
                    let wh = self.embed_where(st, o, &join, a, &b, depth + 1, inner, &p)?;
                    if *spread {
                        if !join.one() {
                            return Err(RestError::parse(format!("...{rel}: only a to-one embed spreads into its parent")));
                        }
                        let cols = self.list(st, o, &b, inner, &p, depth + 1, true)?;
                        for c in cols {
                            out.push(Sel {
                                expr: format!("(select {} from {} as {b} where {wh} limit 1)", c.expr, o.sql()),
                                name: c.name,
                                bare: false,
                            });
                        }
                        continue;
                    }
                    // Each embed is a scalar subquery over its table that builds the object itself: no derived table
                    // (`from (select ...) e`), since the Chronos engine resolves a derived table's outer references
                    // only against the top-level query, and an embed below the first level refers to its parent.
                    let cols = self.list(st, o, &b, inner, &p, depth + 1, true)?;
                    let obj = embed_object(&b, inner, &cols);
                    let expr = if join.one() {
                        format!("(select {obj} from {} as {b} where {wh} limit 1)", o.sql())
                    } else {
                        let sub = self.q.embeds.get(&path_key(&p)).cloned().unwrap_or_default();
                        let paged = sub.limit.is_some() || sub.offset.is_some();
                        let o_sql = if sub.order.is_empty() && !paged {
                            String::new()
                        } else {
                            self.order(o, &b, &sub.order, inner, depth + 1)?
                        };
                        if paged && o.pk.is_empty() {
                            // no key to pick the page's rows by: every row in order, as an array, and the page sliced
                            // out of it (positions from 1, both ends included; past the end is empty)
                            let pos = |n: u64| n.min(i32::MAX as u64);
                            let skip = sub.offset.unwrap_or(0);
                            let to = sub.limit.map_or(i32::MAX as u64, |l| skip.saturating_add(l));
                            format!(
                                "(select coalesce(array_to_json((array_agg({obj}{o_sql}))[{}:{}]), '[]') from {} as {b} where {wh})",
                                pos(skip.saturating_add(1)),
                                pos(to),
                                o.sql()
                            )
                        } else {
                            let mut wh = wh;
                            if paged {
                                // the page's rows, picked by their key in a subquery (a `where`, not a derived
                                // table), then aggregated in the same order
                                let pb = format!("p{}", depth + 1);
                                let pwh = self.embed_where(st, o, &join, a, &pb, depth + 1, inner, &p)?;
                                let mut p_sql = self.order(o, &pb, &sub.order, inner, depth + 1)?;
                                if let Some(l) = sub.limit {
                                    p_sql.push_str(&format!(" limit {l}"));
                                }
                                if let Some(f) = sub.offset {
                                    p_sql.push_str(&format!(" offset {f}"));
                                }
                                let key = |al: &str| o.pk.iter().map(|c| qcol(Some(al), c)).collect::<Vec<_>>().join(", ");
                                let (ours, theirs) = if o.pk.len() == 1 { (key(&b), key(&pb)) } else { (format!("({})", key(&b)), key(&pb)) };
                                wh = format!("{wh} and {ours} in (select {theirs} from {} as {pb} where {pwh}{p_sql})", o.sql());
                            }
                            format!("(select coalesce(json_agg({obj}{o_sql}), '[]') from {} as {b} where {wh})", o.sql())
                        }
                    };
                    out.push(Sel { expr, name, bare: false });
                }
            }
        }
        Ok(out)
    }

    /// What an embedded table's rows must meet: the join to its parent, its filters, and each of its `!inner`
    /// embeds having a match.
    #[allow(clippy::too_many_arguments)]
    fn embed_where(&mut self, st: &mut Stmt, o: &Table, join: &Join, parent: &str, b: &str, depth: u8, items: &[Item], path: &[String]) -> Res<String> {
        let mut parts = vec![join.on(parent, b, &format!("j{depth}"))];
        if let Some(sub) = self.sub(path) {
            for c in &sub.filters {
                parts.push(cond(st, o, Some(b), c)?);
            }
        }
        parts.extend(self.inner_exists(st, o, b, items, path, depth)?);
        Ok(parts.join(" and "))
    }

    /// `exists (...)` for each `!inner` embed among `items` of `t` (aliased `a`).
    fn inner_exists(&mut self, st: &mut Stmt, t: &Table, a: &str, items: &[Item], path: &[String], depth: u8) -> Res<Vec<String>> {
        let mut out = vec![];
        for it in items {
            if let Item::Embed { inner: true, .. } = it {
                out.push(self.exists(st, t, a, it, path, depth)?);
            }
        }
        Ok(out)
    }

    /// `exists (select 1 from <embed> where <its conditions>)` for the embed `it` of `t` (aliased `a`).
    fn exists(&mut self, st: &mut Stmt, t: &Table, a: &str, it: &Item, path: &[String], depth: u8) -> Res<String> {
        let Item::Embed { rel, hint, items, .. } = it else { return Ok("true".into()) };
        let (o, join) = relation(self.s, t, rel, hint.as_deref())?;
        let mut p = path.to_vec();
        p.push(it.embed_name().unwrap_or(rel).to_string());
        let b = format!("t{}", depth + 1);
        let wh = self.embed_where(st, o, &join, a, &b, depth + 1, items, &p)?;
        Ok(format!("exists (select 1 from {} as {b} where {wh})", o.sql()))
    }

    /// The top level's `where`: its filters (`embed=is.null` / `embed=not.is.null` on an embed's name test whether
    /// it has a row), and each `!inner` embed having a match.
    fn top_where(&mut self, st: &mut Stmt, t: &Table, a: &str) -> Res<String> {
        let q: &'a Query = self.q;
        let mut parts = vec![];
        for c in &q.filters {
            let (leaf, negated) = match c {
                Cond::Not(x) => (&**x, true),
                x => (x, false),
            };
            if let Cond::Leaf { col, op: Op::Is, val: Val::One(v) } = leaf
                && v == "null"
                && t.column(col).is_none()
                && let Some(it) = embed_named(&q.select, col)
            {
                let e = self.exists(st, t, a, it, &[], 0)?;
                parts.push(if negated { e } else { format!("not {e}") });
                continue;
            }
            parts.push(cond(st, t, Some(a), c)?);
        }
        parts.extend(self.inner_exists(st, t, a, &q.select, &[], 0)?);
        Ok(if parts.is_empty() { String::new() } else { format!(" where {}", parts.join(" and ")) })
    }

    /// `order by` for `t` (aliased `a`), whose embeds are `items`: its own columns, and columns of to-one embeds
    /// (`author(name)`), read with a subquery. No order: the primary key, so pages don't overlap.
    fn order(&mut self, t: &Table, a: &str, order: &[Order], items: &[Item], depth: u8) -> Res<String> {
        if order.is_empty() {
            return Ok(if t.pk.is_empty() {
                String::new()
            } else {
                format!(" order by {}", t.pk.iter().map(|c| qcol(Some(a), c)).collect::<Vec<_>>().join(", "))
            });
        }
        let mut parts = vec![];
        for o in order {
            let expr = self.order_expr(t, a, &o.path, &o.col, items, depth)?;
            let mut p = format!("{expr} {}", if o.desc { "desc" } else { "asc" });
            match o.nulls_first {
                Some(true) => p.push_str(" nulls first"),
                Some(false) => p.push_str(" nulls last"),
                None => {}
            }
            parts.push(p);
        }
        Ok(format!(" order by {}", parts.join(", ")))
    }

    fn order_expr(&mut self, t: &Table, a: &str, path: &[String], col: &str, items: &[Item], depth: u8) -> Res<String> {
        let Some((first, rest)) = path.split_first() else {
            column(t, col)?;
            return Ok(qcol(Some(a), col));
        };
        let Some(Item::Embed { rel, hint, items: inner, .. }) = embed_named(items, first) else {
            return Err(RestError::parse(format!("order {first}(...): there is no embedded table {first} in select")));
        };
        let (o, join) = relation(self.s, t, rel, hint.as_deref())?;
        if !join.one() {
            return Err(RestError::parse(format!("order {first}(...): {first} is many rows; order by a to-one embed's column")));
        }
        let b = format!("o{}", depth + 1);
        let inner_expr = self.order_expr(o, &b, rest, col, inner, depth + 1)?;
        Ok(format!("(select {inner_expr} from {} as {b} where {} limit 1)", o.sql(), join.on(a, &b, &format!("oj{}", depth + 1))))
    }
}

/// The rows a read returns, as one JSON array (`text`), and, if `count`, the number of rows matching in all.
pub fn read(s: &Schema, t: &Table, q: &Query, limit: u64, offset: u64, count: bool) -> Res<(Stmt, Option<Stmt>)> {
    read_from(s, t, q, limit, offset, count, Stmt::default(), &t.sql())
}

/// `read` over `from` (a table, or a function's call whose parameters are already in `st`), its rows shaped as `t`'s.
#[allow(clippy::too_many_arguments)]
fn read_from(s: &Schema, t: &Table, q: &Query, limit: u64, offset: u64, count: bool, mut st: Stmt, from: &str) -> Res<(Stmt, Option<Stmt>)> {
    let mut counted = if count { Some(Stmt { sql: String::new(), params: st.params.clone() }) } else { None };
    let mut b = Build::new(s, q);
    let list = b.list(&mut st, t, "t0", &q.select, &[], 0, false)?.iter().map(Sel::sql).collect::<Vec<_>>().join(", ");
    let w = b.top_where(&mut st, t, "t0")?;
    let o = b.order(t, "t0", &q.order, &q.select, 0)?;
    st.sql = format!(
        "select coalesce(json_agg(r), '[]')::text from (select {list} from {from} as t0{w}{o} limit {limit} offset {offset}) r"
    );
    if let Some(c) = counted.as_mut() {
        let w = b.top_where(c, t, "t0")?;
        c.sql = format!("select count(*) from {from} as t0{w}");
    }
    b.check_used()?;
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
    let shaped = q.select != vec![Item::Star] || !q.filters.is_empty() || !q.order.is_empty() || !q.embeds.is_empty();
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

/// A write (`insert`, `update` or `delete` text) and what it returns: the changed rows, shaped by `select` (embeds and
/// all), as one JSON array. Its `returning` names only the columns the select reads, and each embed's key on this side,
/// as PostgREST's does: under column grants, a caller gets back the columns it may read (`*` still needs them all).
fn returning(s: &Schema, t: &Table, q: &Query, st: &mut Stmt, write: &str) -> Res<String> {
    let mut cols: Vec<String> = vec![];
    let mut all = false;
    for it in &q.select {
        let c = match it {
            Item::Star => {
                all = true;
                continue;
            }
            Item::Col { name, .. } => column(t, name)?.name.clone(),
            Item::Embed { rel, hint, .. } => match relation(s, t, rel, hint.as_deref())?.1 {
                Join::Direct { ours, .. } | Join::Junction { ours, .. } => ours,
            },
        };
        if !cols.contains(&c) {
            cols.push(c);
        }
    }
    let ret = if all || cols.is_empty() { "*".to_string() } else { cols.iter().map(|c| ident(c)).collect::<Vec<_>>().join(", ") };
    let mut b = Build::new(s, q);
    let list = b.list(st, t, "t0", &q.select, &[], 0, false)?.iter().map(Sel::sql).collect::<Vec<_>>().join(", ");
    b.check_used()?;
    Ok(format!("with w as ({write} returning {ret}) select coalesce(json_agg(r), '[]')::text from (select {list} from w as t0) r"))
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
    st.sql = if want_rows { returning(s, t, q, &mut st, &ins)? } else { ins };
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
    st.sql = if want_rows { returning(s, t, q, &mut st, &up)? } else { up };
    Ok(st)
}

pub fn delete(s: &Schema, t: &Table, q: &Query, want_rows: bool) -> Res<Stmt> {
    need_filters(q, "a delete")?;
    let mut st = Stmt::default();
    let w = where_clause(&mut st, t, None, &q.filters)?;
    let del = format!("delete from {}{w}", t.sql());
    st.sql = if want_rows { returning(s, t, q, &mut st, &del)? } else { del };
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
        let col = |n: &str, ty: &str| Column { name: n.into(), ty: ty.into(), nullable: true, has_default: false, generated: false };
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
        assert!(st.sql.contains("(select coalesce(json_agg(json_build_object('name', t1.\"name\")), '[]') from \"public\".\"tags\" as t1 where t1.\"note_id\" = t0.\"id\")"), "{}", st.sql);
        assert!(st.sql.ends_with("order by t0.\"n\" desc limit 10 offset 0) r"), "{}", st.sql);
        assert_eq!(st.params, vec!["3", "a", "b", "%x%"]);
        assert_eq!(count.unwrap().params.len(), 4);

        let tags = s.table("public", "tags").unwrap();
        let q = Query::parse(Some("select=name,note:notes(n)")).unwrap();
        let (st, _) = read(&s, tags, &q, 10, 0, false).unwrap();
        assert!(st.sql.contains("(select json_build_object('n', t1.\"n\") from \"public\".\"notes\" as t1 where t1.\"id\" = t0.\"note_id\" limit 1) as \"note\""), "{}", st.sql);
    }

    /// orgs <- authors <- books <-> tags (through book_tags), countries <- orgs; books.editor_id -> authors too.
    fn library() -> Schema {
        let col = |n: &str| Column { name: n.into(), ty: "text".into(), nullable: true, has_default: false, generated: false };
        let mut s = Schema::default();
        let mut table = |name: &str, cols: &[&str], pk: &[&str]| {
            s.tables.insert(
                ("public".into(), name.into()),
                Table {
                    schema: "public".into(),
                    name: name.into(),
                    view: false,
                    columns: cols.iter().map(|c| col(c)).collect(),
                    pk: pk.iter().map(|c| c.to_string()).collect(),
                },
            );
        };
        table("countries", &["id", "name"], &["id"]);
        table("orgs", &["id", "name", "country_id"], &["id"]);
        table("authors", &["id", "name", "org_id"], &["id"]);
        table("books", &["id", "title", "author_id", "editor_id"], &["id"]);
        table("tags", &["id", "name"], &["id"]);
        table("book_tags", &["book_id", "tag_id"], &["book_id", "tag_id"]);
        let mut fk = |name: &str, t: &str, c: &str, rt: &str| {
            s.fks.push(Fk {
                name: name.into(),
                schema: "public".into(),
                table: t.into(),
                column: c.into(),
                ref_schema: "public".into(),
                ref_table: rt.into(),
                ref_column: "id".into(),
            })
        };
        fk("orgs_country_fkey", "orgs", "country_id", "countries");
        fk("authors_org_fkey", "authors", "org_id", "orgs");
        fk("books_author_fkey", "books", "author_id", "authors");
        fk("books_editor_fkey", "books", "editor_id", "authors");
        fk("book_tags_book_fkey", "book_tags", "book_id", "books");
        fk("book_tags_tag_fkey", "book_tags", "tag_id", "tags");
        s
    }

    fn sql_of(raw: &str) -> Res<(Stmt, Option<Stmt>)> {
        let s = library();
        let t = s.table("public", "books").unwrap().clone();
        read(&s, &t, &Query::parse(Some(raw)).map_err(RestError::parse)?, 10, 0, true)
    }

    #[test]
    fn embeds_go_any_depth() {
        let (st, _) = sql_of("select=id,author:authors!author_id(name,orgs(name,countries(name)))").unwrap();
        assert!(st.sql.contains("from \"public\".\"countries\" as t3 where t3.\"id\" = t2.\"country_id\""), "{}", st.sql);
        assert!(st.sql.contains("from \"public\".\"orgs\" as t2 where t2.\"id\" = t1.\"org_id\""), "{}", st.sql);
        assert!(st.sql.contains("as \"author\""), "{}", st.sql);
        // two keys join books and authors: the hint is needed
        assert_eq!(sql_of("select=id,authors(name)").unwrap_err().code, "PGRST201");
        assert!(sql_of("select=id,authors!books_editor_fkey(name)").is_ok());
        // from authors, books are many
        let s = library();
        let a = s.table("public", "authors").unwrap();
        let (st, _) = read(&s, a, &Query::parse(Some("select=name,books!author_id(title)")).unwrap(), 10, 0, false).unwrap();
        assert!(st.sql.contains("(select coalesce(json_agg(json_build_object('title', t1.\"title\")), '[]') from \"public\".\"books\" as t1 where t1.\"author_id\" = t0.\"id\")"), "{}", st.sql);
        assert!(!st.sql.contains(") e)"), "no derived tables in embeds: {}", st.sql);
    }

    #[test]
    fn many_to_many_through_a_junction() {
        let (st, _) = sql_of("select=title,tags(name)").unwrap();
        assert!(
            st.sql.contains("from \"public\".\"tags\" as t1 where exists (select 1 from \"public\".\"book_tags\" as j1 where j1.\"tag_id\" = t1.\"id\" and j1.\"book_id\" = t0.\"id\")"),
            "{}",
            st.sql
        );
        assert!(sql_of("select=title,tags!book_tags(name)").is_ok(), "the junction's name is a hint");
        // and back: tags to books
        let s = library();
        let tags = s.table("public", "tags").unwrap();
        assert!(read(&s, tags, &Query::parse(Some("select=name,books(title)")).unwrap(), 10, 0, false).is_ok());
    }

    #[test]
    fn inner_joins_filters_order_and_paging() {
        let (st, count) =
            sql_of("select=title,author:authors!author_id!inner(name),tags(name)&author.name=eq.Ann&tags.limit=2&tags.order=name.desc").unwrap();
        // the filter narrows the embed, and !inner the books
        assert!(st.sql.contains("where t1.\"id\" = t0.\"author_id\" and t1.\"name\" = cast($1::text as text) limit 1"), "{}", st.sql);
        assert!(st.sql.contains("where exists (select 1 from \"public\".\"authors\" as t1 where t1.\"id\" = t0.\"author_id\" and t1.\"name\" = cast($2::text as text))"), "{}", st.sql);
        assert!(st.sql.contains("json_agg(json_build_object('name', t1.\"name\") order by t1.\"name\" desc)"), "{}", st.sql);
        assert!(st.sql.contains("and t1.\"id\" in (select p1.\"id\" from \"public\".\"tags\" as p1 where exists"), "{}", st.sql);
        assert!(st.sql.contains("order by p1.\"name\" desc limit 2)"), "{}", st.sql);
        assert!(count.unwrap().sql.contains("where exists"), "the count counts the same rows");
        // an embedded filter that names no embed is refused
        assert!(sql_of("select=title&author.name=eq.x").is_err());
        // order by a to-one embed's column
        let (st, _) = sql_of("select=title,author:authors!author_id(name)&order=author(name).desc").unwrap();
        assert!(st.sql.contains("order by (select o1.\"name\" from \"public\".\"authors\" as o1 where o1.\"id\" = t0.\"author_id\" limit 1) desc"), "{}", st.sql);
        assert!(sql_of("select=title,tags(name)&order=tags(name)").is_err(), "many rows can't order");
        // has one / has none
        let (st, _) = sql_of("select=title,author:authors!author_id(name)&author=not.is.null").unwrap();
        assert!(st.sql.contains("where exists (select 1 from \"public\".\"authors\""), "{}", st.sql);
        let (st, _) = sql_of("select=title,tags(name)&tags=is.null").unwrap();
        assert!(st.sql.contains("where not exists (select 1 from \"public\".\"tags\""), "{}", st.sql);
    }

    #[test]
    fn spreads_flatten_a_to_one_embed() {
        let (st, _) = sql_of("select=title,...authors!author_id(author_name:name,orgs(name))").unwrap();
        assert!(st.sql.contains("(select t1.\"name\" from \"public\".\"authors\" as t1 where t1.\"id\" = t0.\"author_id\" limit 1) as \"author_name\""), "{}", st.sql);
        assert!(st.sql.contains("as \"orgs\""), "{}", st.sql);
        assert!(sql_of("select=title,...tags(name)").is_err(), "a to-many embed doesn't spread");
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
    fn writes_return_only_the_columns_they_select() {
        let s = library();
        let books = s.table("public", "books").unwrap();
        let q = Query::parse(Some("select=title,author:authors!author_id(name),tags(name)")).unwrap();
        let st = insert(&s, books, &q, &serde_json::json!({"id": "1", "title": "A"}), Conflict::Error, true).unwrap().unwrap();
        // the selected column, and each embed's key on this side (books.author_id, books.id for the junction)
        assert!(st.sql.contains(" returning \"title\", \"author_id\", \"id\") select"), "{}", st.sql);
        let st = update(&s, books, &Query::parse(Some("select=title&id=eq.1")).unwrap(), &serde_json::json!({"title": "B"}), true).unwrap();
        assert!(st.sql.contains(" returning \"title\") select"), "{}", st.sql);
        let st = delete(&s, books, &Query::parse(Some("id=eq.1")).unwrap(), true).unwrap();
        assert!(st.sql.contains(" returning *) select"), "select=* returns every column: {}", st.sql);
    }

    #[test]
    fn wide_embeds_and_keyless_pages_need_no_derived_table() {
        let col = |n: String| Column { name: n, ty: "text".into(), nullable: true, has_default: false, generated: false };
        let mut s = library();
        let wide: Vec<String> = (0..60).map(|i| format!("c{i}")).collect();
        s.tables.insert(
            ("public".into(), "notes".into()),
            Table {
                schema: "public".into(),
                name: "notes".into(),
                view: false,
                columns: std::iter::once("book_id".to_string()).chain(wide.iter().cloned()).map(col).collect(),
                pk: vec![],
            },
        );
        s.fks.push(Fk {
            name: "notes_book_fkey".into(),
            schema: "public".into(),
            table: "notes".into(),
            column: "book_id".into(),
            ref_schema: "public".into(),
            ref_table: "books".into(),
            ref_column: "id".into(),
        });
        let a = s.table("public", "authors").unwrap();
        let raw = format!("select=name,books!author_id(title,notes({}))&books.notes.limit=2&books.notes.offset=1&books.notes.order=c0", wide.join(","));
        let (st, _) = read(&s, a, &Query::parse(Some(&raw)).unwrap(), 10, 0, false).unwrap();
        assert!(!st.sql.contains(") e)"), "no derived tables in embeds: {}", st.sql);
        // 60 entries: two objects (50 and 10) joined as text into one
        assert!(st.sql.contains("cast('{' || left(substr(cast(json_build_object('c0', t2.\"c0\""), "{}", st.sql);
        assert!(st.sql.contains(" || ', ' || left(substr(cast(json_build_object('c50', t2.\"c50\""), "{}", st.sql);
        // notes has no key: its page is sliced out of the ordered array
        assert!(st.sql.contains("order by t2.\"c0\" asc))[2:3]), '[]') from \"public\".\"notes\" as t2 where t2.\"book_id\" = t1.\"id\")"), "{}", st.sql);
        let (st, _) = read(&s, a, &Query::parse(Some("select=name,books!author_id(notes(c1))&books.notes.offset=4")).unwrap(), 10, 0, false).unwrap();
        assert!(st.sql.contains(")[5:2147483647])"), "an offset alone goes to the end: {}", st.sql);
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
