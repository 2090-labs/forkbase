//! Running a document: the operation is chosen, its variables and arguments checked against the model, its fields
//! collected (fragments, `@skip`, `@include`, aliases merged), and each root field planned as SQL. A query is one
//! statement (`json_build_array` of every root field; connections and relationships as correlated subqueries, so
//! nothing is fetched row by row); a mutation is one statement per root field, in order, in one transaction. The rows
//! come back as positional JSON arrays and are shaped here into the answer: aliases, `__typename`, cursors, `nodeId`s,
//! page info.

use crate::introspect;
use crate::model::{Col, FieldDef, FnRet, Kind, Model, Res, Table, TypeDef, TypeRef};
use crate::parse::{Document, Field, Operation, Pos, Selection, Type, Value as Ast};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use fb_rest::schema::ident;
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// The deepest tables may nest in one request (relationships within relationships).
const MAX_NESTING: usize = 16;
/// Values per `json_build_array` call (Postgres takes at most 100 arguments).
const CHUNK: usize = 90;

#[derive(Debug, Clone, PartialEq)]
pub struct GqlError {
    pub message: String,
    pub locations: Vec<Pos>,
    /// The error names a root field the model lacks: the schema may be new, worth reading again.
    pub unknown_root: bool,
}

impl GqlError {
    pub fn new(m: impl Into<String>) -> GqlError {
        GqlError { message: m.into(), locations: vec![], unknown_root: false }
    }
    pub fn at(m: impl Into<String>, pos: Pos) -> GqlError {
        GqlError { message: m.into(), locations: vec![pos], unknown_root: false }
    }
    pub fn json(&self) -> Value {
        let mut v = json!({ "message": self.message });
        if !self.locations.is_empty() {
            v["locations"] = self.locations.iter().map(|p| json!({"line": p.line, "column": p.column})).collect();
        }
        v
    }
}

type R<T> = Result<T, GqlError>;

/// An answer being built, written out in the order fields were asked for.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Null,
    Raw(Value),
    Obj(Vec<(String, Out)>),
    List(Vec<Out>),
}

impl Out {
    pub fn write(&self, s: &mut String) {
        match self {
            Out::Null => s.push_str("null"),
            Out::Raw(v) => s.push_str(&v.to_string()),
            Out::Obj(fields) => {
                s.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    s.push_str(&Value::String(k.clone()).to_string());
                    s.push(':');
                    v.write(s);
                }
                s.push('}');
            }
            Out::List(items) => {
                s.push('[');
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        s.push(',');
                    }
                    v.write(s);
                }
                s.push(']');
            }
        }
    }

    pub fn text(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }

    /// As a JSON value (key order may change).
    pub fn value(&self) -> Value {
        match self {
            Out::Null => Value::Null,
            Out::Raw(v) => v.clone(),
            Out::Obj(f) => Value::Object(f.iter().map(|(k, v)| (k.clone(), v.value())).collect()),
            Out::List(l) => Value::Array(l.iter().map(Out::value).collect()),
        }
    }
}

/// Fields asked for under one response key (several when the same key is selected more than once).
pub struct Merged<'a> {
    pub key: String,
    pub fields: Vec<&'a Field>,
}

impl<'a> Merged<'a> {
    pub fn name(&self) -> &str {
        &self.fields[0].name
    }
    pub fn first(&self) -> &'a Field {
        self.fields[0]
    }
    /// Their selections, together.
    pub fn sub(&self) -> Vec<&'a Selection> {
        self.fields.iter().flat_map(|f| f.selection.iter()).collect()
    }
}

/// What every step of one request shares.
pub struct Ctx<'a> {
    pub model: &'a Model,
    pub doc: &'a Document,
    pub vars: Map<String, Value>,
}

impl<'a> Ctx<'a> {
    fn cond_holds(&self, t: &str, ty: &str) -> bool {
        if t == ty {
            return true;
        }
        match self.model.ty(t) {
            Some(d) if d.kind == Kind::Interface => d.possible.iter().any(|p| p == ty),
            _ => false,
        }
    }

    fn skipped(&self, ds: &[crate::parse::Directive]) -> R<bool> {
        for d in ds {
            let want = match d.name.as_str() {
                "skip" => true,
                "include" => false,
                _ => continue,
            };
            let v = d.args.iter().find(|(k, _)| k == "if").map(|(_, v)| self.ast(v));
            let b = match v {
                Some(Some(Value::Bool(b))) => b,
                _ => return Err(GqlError::new(format!("@{} needs if: a Boolean", d.name))),
            };
            if b == want {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The fields `sels` select on type `ty`, merged by response key, in order.
    pub fn collect(&self, ty: &str, sels: &[&'a Selection]) -> R<Vec<Merged<'a>>> {
        let mut out: Vec<Merged<'a>> = vec![];
        let mut seen = HashSet::new();
        self.collect_into(ty, sels, &mut out, &mut seen)?;
        Ok(out)
    }

    fn collect_into(&self, ty: &str, sels: &[&'a Selection], out: &mut Vec<Merged<'a>>, seen: &mut HashSet<String>) -> R<()> {
        for s in sels {
            let s: &'a Selection = s;
            match s {
                Selection::Field(f) => {
                    if self.skipped(&f.directives)? {
                        continue;
                    }
                    match out.iter_mut().find(|m| m.key == f.key()) {
                        Some(m) => {
                            if m.fields[0].name != f.name {
                                return Err(GqlError::at(
                                    format!("\"{}\" selects both {} and {}: use different aliases", f.key(), m.fields[0].name, f.name),
                                    f.pos,
                                ));
                            }
                            m.fields.push(f)
                        }
                        None => out.push(Merged { key: f.key().to_string(), fields: vec![f] }),
                    }
                }
                Selection::Inline { on, directives, selection } => {
                    if self.skipped(directives)? {
                        continue;
                    }
                    if let Some(t) = on {
                        if self.model.ty(t).is_none() {
                            return Err(GqlError::new(format!("Unknown type \"{t}\".")));
                        }
                        if !self.cond_holds(t, ty) {
                            continue;
                        }
                    }
                    let inner: Vec<&Selection> = selection.iter().collect();
                    self.collect_into(ty, &inner, out, seen)?;
                }
                Selection::Spread { name, directives, pos } => {
                    if self.skipped(directives)? {
                        continue;
                    }
                    let frag = self.doc.fragments.get(name).ok_or_else(|| GqlError::at(format!("Unknown fragment \"{name}\"."), *pos))?;
                    if self.model.ty(&frag.on).is_none() {
                        return Err(GqlError::at(format!("Unknown type \"{}\".", frag.on), *pos));
                    }
                    if !self.cond_holds(&frag.on, ty) {
                        continue;
                    }
                    // a fragment within itself (directly or not) would never end
                    if !seen.insert(name.clone()) {
                        return Err(GqlError::at(format!("Cannot spread fragment \"{name}\" within itself."), *pos));
                    }
                    let inner: Vec<&Selection> = frag.selection.iter().collect();
                    self.collect_into(ty, &inner, out, seen)?;
                    seen.remove(name);
                }
            }
        }
        Ok(())
    }

    /// A literal or variable as JSON; `None` for a variable that wasn't given.
    pub fn ast(&self, v: &Ast) -> Option<Value> {
        Some(match v {
            Ast::Var(n) => return self.vars.get(n).cloned(),
            Ast::Int(n) => n.parse::<i64>().map(Value::from).unwrap_or_else(|_| Value::String(n.clone())),
            Ast::Float(n) => n.parse::<f64>().ok().and_then(serde_json::Number::from_f64).map(Value::Number).unwrap_or(Value::Null),
            Ast::String(s) => Value::String(s.clone()),
            Ast::Bool(b) => Value::Bool(*b),
            Ast::Null => Value::Null,
            Ast::Enum(e) => Value::String(e.clone()),
            Ast::List(items) => Value::Array(items.iter().map(|i| self.ast(i).unwrap_or(Value::Null)).collect()),
            Ast::Object(fields) => Value::Object(fields.iter().filter_map(|(k, v)| self.ast(v).map(|v| (k.clone(), v))).collect()),
        })
    }

    pub fn unknown(&self, ty: &str, _key: &str, f: &Merged) -> GqlError {
        GqlError::at(format!("Cannot query field \"{}\" on type \"{ty}\".", f.name()), f.first().pos)
    }

    /// A field's arguments, checked against its definition on `ty`, with defaults filled in.
    pub fn args_of(&self, ty: &str, f: &Merged) -> R<Map<String, Value>> {
        let def = self.model.ty(ty).and_then(|t| t.field(f.name())).ok_or_else(|| self.unknown(ty, &f.key, f))?;
        self.args(def, f.first())
    }

    fn args(&self, def: &FieldDef, f: &Field) -> R<Map<String, Value>> {
        for (k, _) in &f.args {
            if !def.args.iter().any(|a| a.name == *k) {
                return Err(GqlError::at(format!("Unknown argument \"{k}\" on field \"{}\".", def.name), f.pos));
            }
        }
        let mut out = Map::new();
        for a in &def.args {
            let given = f.args.iter().find(|(k, _)| *k == a.name).and_then(|(_, v)| self.ast(v));
            let v = match given {
                Some(v) => Some(coerce(self.model, &a.ty, &v, &format!("argument \"{}\"", a.name)).map_err(|e| at(e, f.pos))?),
                None => match &a.default {
                    Some((d, _)) => Some(d.clone()),
                    None if matches!(a.ty, TypeRef::NonNull(_)) => {
                        return Err(GqlError::at(
                            format!("Field \"{}\" argument \"{}\" of type \"{}\" is required, but it was not provided.", def.name, a.name, a.ty),
                            f.pos,
                        ));
                    }
                    None => None,
                },
            };
            if let Some(v) = v {
                out.insert(a.name.clone(), v);
            }
        }
        Ok(out)
    }

    /// Answers an object of type `ty` field by field with `each` (given the key, the field's name and the fields);
    /// `__typename` is answered here, and fields the type lacks are refused.
    pub fn object(&self, ty: &str, sel: &[&'a Selection], mut each: impl FnMut(&str, &str, &Merged<'a>) -> R<Out>) -> R<Out> {
        let def = self.model.ty(ty).ok_or_else(|| GqlError::new(format!("Unknown type \"{ty}\".")))?;
        let mut out = vec![];
        for m in self.collect(ty, sel)? {
            if m.name() == "__typename" {
                out.push((m.key.clone(), Out::Raw(json!(ty))));
                continue;
            }
            let fd = def.field(m.name()).ok_or_else(|| self.unknown(ty, &m.key, &m))?;
            shape_ok(self.model, fd, &m)?;
            self.args(fd, m.first())?;
            out.push((m.key.clone(), each(&m.key, m.name(), &m)?));
        }
        Ok(Out::Obj(out))
    }
}

fn at(mut e: GqlError, pos: Pos) -> GqlError {
    if e.locations.is_empty() {
        e.locations.push(pos);
    }
    e
}

/// A leaf (scalar or enum) has no selection; anything else has one.
fn shape_ok(model: &Model, fd: &FieldDef, m: &Merged) -> R<()> {
    let leaf = model.ty(fd.ty.base()).is_some_and(|t| matches!(t.kind, Kind::Scalar | Kind::Enum));
    let has = m.fields.iter().any(|f| !f.selection.is_empty());
    if leaf && has {
        return Err(GqlError::at(format!("Field \"{}\" must not have a selection since type \"{}\" has no subfields.", m.name(), fd.ty), m.first().pos));
    }
    if !leaf && !has {
        return Err(GqlError::at(format!("Field \"{}\" of type \"{}\" must have a selection of subfields.", m.name(), fd.ty), m.first().pos));
    }
    Ok(())
}

/// `v` as type `ty` takes it: checked, lists made of single values, input objects' defaults filled in.
pub fn coerce(model: &Model, ty: &TypeRef, v: &Value, what: &str) -> R<Value> {
    match ty {
        TypeRef::NonNull(inner) => {
            if v.is_null() {
                return Err(GqlError::new(format!("{what}: expected a value of type \"{ty}\", got null")));
            }
            coerce(model, inner, v, what)
        }
        _ if v.is_null() => Ok(Value::Null),
        TypeRef::List(inner) => match v {
            Value::Array(a) => Ok(Value::Array(a.iter().map(|x| coerce(model, inner, x, what)).collect::<R<Vec<_>>>()?)),
            x => Ok(Value::Array(vec![coerce(model, inner, x, what)?])),
        },
        TypeRef::Named(n) => {
            let t = model.ty(n).ok_or_else(|| GqlError::new(format!("Unknown type \"{n}\".")))?;
            let bad = || GqlError::new(format!("{what}: {v} is not a valid {n}"));
            match t.kind {
                Kind::Scalar => {
                    let ok = match n.as_str() {
                        "Int" => v.as_i64().is_some_and(|i| i32::try_from(i).is_ok()),
                        "Float" => v.is_number(),
                        "Boolean" => v.is_boolean(),
                        "BigInt" => v.as_i64().is_some() || v.as_str().is_some_and(|s| s.trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) && !s.is_empty()),
                        "BigFloat" => v.is_number() || v.as_str().is_some_and(|s| s.trim().parse::<f64>().is_ok()),
                        "ID" => v.is_string() || v.is_i64(),
                        "JSON" | "Opaque" => true,
                        _ => v.is_string(),
                    };
                    if !ok {
                        return Err(bad());
                    }
                    Ok(match (n.as_str(), v) {
                        ("ID", Value::Number(x)) => Value::String(x.to_string()),
                        _ => v.clone(),
                    })
                }
                Kind::Enum => match v.as_str() {
                    Some(s) if t.enum_values.iter().any(|e| e == s) => Ok(v.clone()),
                    _ => Err(GqlError::new(format!("{what}: {v} is not one of {n}'s values ({})", t.enum_values.join(", ")))),
                },
                Kind::InputObject => {
                    let Value::Object(o) = v else { return Err(GqlError::new(format!("{what}: expected an object of type {n}"))) };
                    for k in o.keys() {
                        if t.input(k).is_none() {
                            return Err(GqlError::new(format!("{what}: {n} has no field \"{k}\"")));
                        }
                    }
                    let mut out = Map::new();
                    for f in &t.inputs {
                        match o.get(&f.name) {
                            Some(x) => {
                                out.insert(f.name.clone(), coerce(model, &f.ty, x, &format!("{what}.{}", f.name))?);
                            }
                            None => match &f.default {
                                Some((d, _)) => {
                                    out.insert(f.name.clone(), d.clone());
                                }
                                None if matches!(f.ty, TypeRef::NonNull(_)) => {
                                    return Err(GqlError::new(format!("{what}: {n}.{} is required", f.name)));
                                }
                                None => {}
                            },
                        }
                    }
                    Ok(Value::Object(out))
                }
                Kind::Object | Kind::Interface => Err(GqlError::new(format!("{what}: {n} is an output type"))),
            }
        }
    }
}

/// A declared variable type as the model's type reference.
pub fn type_of(t: &Type) -> TypeRef {
    match t {
        Type::Named(n) => TypeRef::Named(n.clone()),
        Type::List(i) => TypeRef::List(Box::new(type_of(i))),
        Type::NonNull(i) => TypeRef::NonNull(Box::new(type_of(i))),
    }
}

/// The operation to run: the one named, or the only one.
pub fn pick<'d>(doc: &'d Document, name: Option<&str>) -> R<&'d Operation> {
    match name.filter(|n| !n.is_empty()) {
        Some(n) => doc.operations.iter().find(|o| o.name.as_deref() == Some(n)).ok_or_else(|| GqlError::new(format!("Unknown operation named \"{n}\"."))),
        None => match doc.operations.as_slice() {
            [o] => Ok(o),
            [] => Err(GqlError::new("The document has no operation.")),
            _ => Err(GqlError::new("Must provide operation name if query contains multiple operations.")),
        },
    }
}

/// The request's variables, checked against the operation's declarations.
pub fn variables(model: &Model, op: &Operation, given: &Map<String, Value>) -> R<Map<String, Value>> {
    let mut out = Map::new();
    let empty = Ctx { model, doc: &Document::default(), vars: Map::new() };
    for d in &op.vars {
        let ty = type_of(&d.ty);
        let base = model.ty(ty.base()).ok_or_else(|| GqlError::new(format!("Unknown type \"{}\".", ty.base())))?;
        if matches!(base.kind, Kind::Object | Kind::Interface) {
            return Err(GqlError::new(format!("Variable \"${}\" cannot be non-input type \"{ty}\".", d.name)));
        }
        let what = format!("Variable \"${}\"", d.name);
        match given.get(&d.name) {
            Some(v) => {
                out.insert(d.name.clone(), coerce(model, &ty, v, &what)?);
            }
            None => match &d.default {
                Some(def) => {
                    let v = empty.ast(def).unwrap_or(Value::Null);
                    out.insert(d.name.clone(), coerce(model, &ty, &v, &what)?);
                }
                None if matches!(ty, TypeRef::NonNull(_)) => {
                    return Err(GqlError::new(format!("Variable \"${}\" of required type \"{ty}\" was not provided.", d.name)));
                }
                None => {}
            },
        }
    }
    Ok(out)
}

// ---- SQL ----

/// A statement and its parameters, all sent as text and cast in the SQL.
#[derive(Debug, Default, Clone)]
pub struct Stmt {
    pub sql: String,
    pub params: Vec<String>,
}

impl Stmt {
    fn param(&mut self, v: Option<String>, ty: &str) -> String {
        match v {
            None => format!("cast(null as {ty})"),
            Some(v) => {
                self.params.push(v);
                format!("cast(${}::text as {ty})", self.params.len())
            }
        }
    }
}

fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// A value as the text its SQL type reads (`None` for null).
fn text_of(v: &Value, col: &Col) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Array(_) if col.list => fb_rest::sql::arg_text(v, Some(&col.sql_ty)),
        x => Some(x.to_string()),
    }
}

/// The SQL that reads a column for the answer: as text when JSON can't carry it exactly.
fn col_expr(alias: &str, c: &Col) -> String {
    let e = format!("{alias}.{}", ident(&c.name));
    if c.scalar.as_text() {
        if c.list { format!("cast({e} as text[])") } else { format!("cast({e} as text)") }
    } else {
        e
    }
}

/// The values of a row's answer, in order: `json_build_array` over chunks of at most `CHUNK`.
#[derive(Default)]
struct RowSql {
    exprs: Vec<String>,
}

impl RowSql {
    fn push(&mut self, e: String) -> usize {
        self.exprs.push(e);
        self.exprs.len() - 1
    }
    fn sql(&self) -> String {
        if self.exprs.is_empty() {
            return "json_build_array(json_build_array(null))".into();
        }
        let chunks: Vec<String> = self.exprs.chunks(CHUNK).map(|c| format!("json_build_array({})", c.join(", "))).collect();
        format!("json_build_array({})", chunks.join(", "))
    }
}

/// A row's answer flattened from its chunks.
fn flat(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(chunks) => chunks.iter().flat_map(|c| c.as_array().cloned().unwrap_or_default()).collect(),
        _ => vec![],
    }
}

/// How one key of an object's answer is made.
#[derive(Debug)]
enum Plan {
    Typename(String),
    Const(Out),
    Value(usize),
    NodeId(usize),
    /// A row (or null) at `pos`, of type `ty`.
    Object { pos: usize, fields: Vec<(String, Plan)> },
    Conn { pos: usize, c: Box<ConnPlan> },
    /// A list of rows at `pos` (a function's `[Table]`... and mutation records).
    Response { pos: usize, fields: Vec<(String, RespPart)> },
}

#[derive(Debug)]
enum RespPart {
    Typename(String),
    Count,
    Records(Vec<(String, Plan)>),
}

#[derive(Debug)]
enum ConnPart {
    Typename(String),
    Total,
    Edges(Vec<(String, EdgePart)>),
    PageInfo(Vec<(String, PagePart)>),
}

#[derive(Debug)]
enum EdgePart {
    Typename(String),
    Cursor,
    /// The node's values are at this index of the edge's array.
    Node(usize, Vec<(String, Plan)>),
}

#[derive(Debug)]
enum PagePart {
    Typename(String),
    HasNext,
    HasPrev,
    Start,
    End,
}

#[derive(Debug)]
struct ConnPlan {
    parts: Vec<(String, ConnPart)>,
    /// `last`: rows were read in reverse and are turned back.
    backward: bool,
    /// Rows asked for (one more was read, to know if there are more).
    n: u64,
    /// Rows without a key page by position: the first row's position.
    keyset: bool,
    start: u64,
    /// Whether rows before the page were looked for (`after` or an offset).
    looked_back: bool,
    /// Whether rows after the page were looked for (`before`).
    looked_ahead: bool,
}

/// A column a collection is ordered by.
#[derive(Clone)]
struct OrderCol {
    col: Col,
    desc: bool,
    nulls_first: bool,
}

impl OrderCol {
    fn flipped(&self) -> OrderCol {
        OrderCol { col: self.col.clone(), desc: !self.desc, nulls_first: !self.nulls_first }
    }
    fn sql(&self, alias: &str) -> String {
        format!(
            "{alias}.{} {} nulls {}",
            ident(&self.col.name),
            if self.desc { "desc" } else { "asc" },
            if self.nulls_first { "first" } else { "last" }
        )
    }
}

/// Where a connection's rows come from.
enum Src {
    Table(usize),
    /// SQL in place of a table (a function's call, a CTE), its rows shaped as table `usize`'s.
    From(String, usize),
}

/// Plans SQL for one request.
pub struct Planner<'c, 'a> {
    cx: &'c Ctx<'a>,
    st: Stmt,
    aliases: usize,
    depth: usize,
    /// A mutation's write, as the CTE `w` its statement starts with.
    write: Option<String>,
    /// A mutation's call of a function returning rows, as the CTE `fr`.
    cte: Option<String>,
    /// `__type(name:)` named a type the model lacks: the schema may be new, worth reading again.
    missed_type: bool,
}

impl<'c, 'a> Planner<'c, 'a> {
    fn alias(&mut self) -> String {
        self.aliases += 1;
        format!("t{}", self.aliases)
    }

    fn model(&self) -> &'a Model {
        self.cx.model
    }

    fn table(&self, i: usize) -> &'a Table {
        &self.cx.model.tables[i]
    }

    fn deeper(&mut self, pos: Pos) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(GqlError::at(format!("the query nests tables deeper than {MAX_NESTING} levels"), pos));
        }
        Ok(())
    }

    /// The row of table `ti` (alias `a`) as `sel` asks for it: its SQL and how its answer is shaped.
    fn row(&mut self, ti: usize, a: &str, sel: &[&'a Selection]) -> R<(String, Vec<(String, Plan)>)> {
        let t = self.table(ti);
        let ty: &TypeDef = self.model().ty(&t.type_name).ok_or_else(|| GqlError::new(format!("Unknown type \"{}\".", t.type_name)))?;
        let mut row = RowSql::default();
        let mut plans = vec![];
        for m in self.cx.collect(&t.type_name, sel)? {
            if m.name() == "__typename" {
                plans.push((m.key.clone(), Plan::Typename(t.type_name.clone())));
                continue;
            }
            let fd = ty.field(m.name()).ok_or_else(|| self.cx.unknown(&t.type_name, &m.key, &m))?;
            shape_ok(self.model(), fd, &m)?;
            let args = self.cx.args(fd, m.first())?;
            let plan = match &fd.res {
                Res::Column(ci) => Plan::Value(row.push(col_expr(a, &t.cols[*ci]))),
                Res::NodeId => Plan::NodeId(row.push(node_id_sql(t, a))),
                Res::ToOne { table, their, ours } => {
                    self.deeper(m.first().pos)?;
                    let b = self.alias();
                    let (inner, fields) = self.row(*table, &b, &m.sub())?;
                    self.depth -= 1;
                    let o = self.table(*table);
                    let sql = format!("(select {inner} from {} as {b} where {b}.{} = {a}.{} limit 1)", o.sql(), ident(their), ident(ours));
                    Plan::Object { pos: row.push(sql), fields }
                }
                Res::ToMany { table, their, ours } => {
                    self.deeper(m.first().pos)?;
                    let corr = (their.clone(), format!("{a}.{}", ident(ours)));
                    let (sql, c) = self.connection(Src::Table(*table), &args, &m, Some(corr))?;
                    self.depth -= 1;
                    Plan::Conn { pos: row.push(sql), c: Box::new(c) }
                }
                _ => return Err(self.cx.unknown(&t.type_name, &m.key, &m)),
            };
            plans.push((m.key.clone(), plan));
        }
        Ok((row.sql(), plans))
    }

    /// A filter (`<Type>Filter`'s value) on table `t` as SQL over alias `a` (none: bare column names).
    fn filter(&mut self, t: &Table, a: Option<&str>, f: &Value) -> R<String> {
        let Value::Object(o) = f else { return Ok("true".into()) };
        let q = |c: &str| match a {
            Some(a) => format!("{a}.{}", ident(c)),
            None => ident(c),
        };
        let mut parts = vec![];
        for (k, v) in o {
            if v.is_null() {
                continue;
            }
            match k.as_str() {
                "and" | "or" => {
                    let items = v.as_array().cloned().unwrap_or_default();
                    if items.is_empty() {
                        continue;
                    }
                    let subs = items.iter().map(|x| self.filter(t, a, x)).collect::<R<Vec<_>>>()?;
                    parts.push(format!("({})", subs.join(if k == "and" { " and " } else { " or " })));
                }
                "not" => {
                    let s = self.filter(t, a, v)?;
                    parts.push(format!("not ({s})"));
                }
                "nodeId" => {
                    for (op, id) in v.as_object().into_iter().flatten() {
                        if op != "eq" || id.is_null() {
                            continue;
                        }
                        match decode_node_id(id.as_str().unwrap_or_default()) {
                            Some((s, n, keys)) if s == t.schema && n == t.name && keys.len() == t.pk.len() => {
                                let mut eqs = vec![];
                                for (ci, key) in t.pk.iter().zip(keys) {
                                    let c = &t.cols[*ci];
                                    let p = self.st.param(key, &c.sql_ty);
                                    eqs.push(format!("{} = {p}", q(&c.name)));
                                }
                                parts.push(format!("({})", eqs.join(" and ")));
                            }
                            _ => parts.push("false".into()),
                        }
                    }
                }
                field => {
                    let (_, c) = t.col_by_field(field).ok_or_else(|| GqlError::new(format!("{} has no column {field} to filter on", t.type_name)))?;
                    let c = c.clone();
                    let e = q(&c.name);
                    for (op, x) in v.as_object().into_iter().flatten() {
                        if x.is_null() {
                            continue;
                        }
                        parts.push(self.op(&c, &e, op, x)?);
                    }
                }
            }
        }
        Ok(if parts.is_empty() { "true".into() } else { parts.join(" and ") })
    }

    fn op(&mut self, c: &Col, e: &str, op: &str, x: &Value) -> R<String> {
        let sym = match op {
            "eq" => "=",
            "neq" => "<>",
            "gt" => ">",
            "gte" => ">=",
            "lt" => "<",
            "lte" => "<=",
            "contains" => "@>",
            "containedBy" => "<@",
            "overlaps" => "&&",
            "like" | "ilike" | "regex" | "iregex" | "startsWith" => {
                let s = x.as_str().unwrap_or_default();
                let (sym, val) = match op {
                    "like" => ("like", s.to_string()),
                    "ilike" => ("ilike", s.to_string()),
                    "regex" => ("~", s.to_string()),
                    "iregex" => ("~*", s.to_string()),
                    _ => ("like", format!("{}%", s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))),
                };
                let p = self.st.param(Some(val), "text");
                return Ok(format!("cast({e} as text) {sym} {p}"));
            }
            "is" => {
                return Ok(match x.as_str() {
                    Some("NULL") => format!("{e} is null"),
                    _ => format!("{e} is not null"),
                });
            }
            "in" => {
                let items = x.as_array().cloned().unwrap_or_default();
                if items.is_empty() {
                    return Ok("false".into());
                }
                let mut ps = vec![];
                for i in items {
                    let scalar = Col { list: false, sql_ty: c.sql_ty.trim_end_matches("[]").to_string(), ..c.clone() };
                    ps.push(self.st.param(text_of(&i, &scalar), &scalar.sql_ty));
                }
                return Ok(format!("{e} in ({})", ps.join(", ")));
            }
            o => return Err(GqlError::new(format!("unknown filter operator {o}"))),
        };
        // a list column's operators take a list; others one value of the column's type
        let p = self.st.param(text_of(x, c), &c.sql_ty);
        Ok(format!("{e} {sym} {p}"))
    }

    /// `after`: rows strictly after the cursor's `vals` in the order `cols`, over alias `a`.
    fn after(&mut self, a: &str, cols: &[OrderCol], vals: &[Option<String>]) -> String {
        let mut out = "false".to_string();
        // built from the last column back: (gt_i) or (eq_i and rest)
        for (o, v) in cols.iter().zip(vals).rev() {
            let e = format!("{a}.{}", ident(&o.col.name));
            let (gt, eq) = match v {
                None => (if o.nulls_first { format!("{e} is not null") } else { "false".into() }, format!("{e} is null")),
                Some(v) => {
                    let p = self.st.param(Some(v.clone()), &o.col.sql_ty);
                    let cmp = format!("{e} {} {p}", if o.desc { "<" } else { ">" });
                    let gt = if o.nulls_first { cmp } else { format!("({cmp} or {e} is null)") };
                    (gt, format!("{e} = {p}"))
                }
            };
            out = format!("({gt} or ({eq} and {out}))");
        }
        out
    }

    /// A connection over `src`: its SQL (`[rows, total, more]`) and how it is shaped. `corr`: rows whose column
    /// equals an outer row's value (a relationship).
    fn connection(&mut self, src: Src, args: &Map<String, Value>, m: &Merged<'a>, corr: Option<(String, String)>) -> R<(String, ConnPlan)> {
        let ti = match src {
            Src::Table(i) | Src::From(_, i) => i,
        };
        let from = match &src {
            Src::Table(i) => self.table(*i).sql(),
            Src::From(s, _) => s.clone(),
        };
        let t = self.table(ti);
        let conn_ty = format!("{}Connection", t.type_name);
        let pos = m.first().pos;
        let int = |k: &str| -> R<Option<u64>> {
            match args.get(k).and_then(Value::as_i64) {
                Some(n) if n < 0 => Err(GqlError::at(format!("{k} can't be negative"), pos)),
                n => Ok(n.map(|n| n as u64)),
            }
        };
        let (first, last, offset) = (int("first")?, int("last")?, int("offset")?.unwrap_or(0));
        if first.is_some() && last.is_some() {
            return Err(GqlError::at("give first or last, not both", pos));
        }
        let backward = last.is_some();
        let n = first.or(last).unwrap_or(self.model().page).min(self.model().page);
        let keyset = t.node();
        let after_c = args.get("after").and_then(Value::as_str).map(String::from);
        let before_c = args.get("before").and_then(Value::as_str).map(String::from);
        if !keyset && (backward || before_c.is_some()) {
            return Err(GqlError::at(
                format!("{} has no primary key, so it pages forward only: use first, after and offset", t.type_name),
                pos,
            ));
        }

        // the order: as asked, then the primary key, so it is total
        let mut order: Vec<OrderCol> = vec![];
        for item in args.get("orderBy").and_then(Value::as_array).into_iter().flatten() {
            let o = item.as_object().cloned().unwrap_or_default();
            let set: Vec<(&String, &Value)> = o.iter().filter(|(_, v)| !v.is_null()).collect();
            if set.len() > 1 {
                return Err(GqlError::at("each orderBy item names one column: list them in order, [{a: AscNullsLast}, {b: DescNullsFirst}]", pos));
            }
            for (field, dir) in set {
                let (_, c) = t.col_by_field(field).ok_or_else(|| GqlError::at(format!("{} has no column {field} to order by", t.type_name), pos))?;
                let d = dir.as_str().unwrap_or("AscNullsLast");
                order.push(OrderCol { col: c.clone(), desc: d.starts_with("Desc"), nulls_first: d.ends_with("NullsFirst") });
            }
        }
        for &ci in &t.pk {
            if !order.iter().any(|o| o.col.name == t.cols[ci].name) {
                order.push(OrderCol { col: t.cols[ci].clone(), desc: false, nulls_first: false });
            }
        }

        // what was asked of it
        let mut parts = vec![];
        let (mut want_rows, mut want_cursor, mut want_total, mut want_prev, mut want_next) = (false, false, false, false, false);
        let mut nodes: Vec<(usize, Vec<&'a Selection>)> = vec![];
        for c in self.cx.collect(&conn_ty, &m.sub())? {
            let ctype = self.model().ty(&conn_ty).ok_or_else(|| GqlError::new(format!("Unknown type \"{conn_ty}\".")))?;
            match c.name() {
                "__typename" => parts.push((c.key.clone(), ConnPart::Typename(conn_ty.clone()))),
                "totalCount" => {
                    want_total = true;
                    parts.push((c.key.clone(), ConnPart::Total));
                }
                "edges" | "pageInfo" => {
                    let fd = ctype.field(c.name()).ok_or_else(|| self.cx.unknown(&conn_ty, &c.key, &c))?;
                    shape_ok(self.model(), fd, &c)?;
                    self.cx.args(fd, c.first())?;
                    want_rows = true;
                    if c.name() == "edges" {
                        let edge_ty = format!("{}Edge", t.type_name);
                        let mut eparts = vec![];
                        for e in self.cx.collect(&edge_ty, &c.sub())? {
                            match e.name() {
                                "__typename" => eparts.push((e.key.clone(), EdgePart::Typename(edge_ty.clone()))),
                                "cursor" => {
                                    want_cursor = true;
                                    eparts.push((e.key.clone(), EdgePart::Cursor));
                                }
                                "node" => {
                                    let efd = self.model().ty(&edge_ty).and_then(|x| x.field("node")).ok_or_else(|| self.cx.unknown(&edge_ty, &e.key, &e))?;
                                    shape_ok(self.model(), efd, &e)?;
                                    nodes.push((nodes.len() + 1, e.sub()));
                                    eparts.push((e.key.clone(), EdgePart::Node(nodes.len(), vec![])));
                                }
                                _ => return Err(self.cx.unknown(&edge_ty, &e.key, &e)),
                            }
                        }
                        parts.push((c.key.clone(), ConnPart::Edges(eparts)));
                    } else {
                        let mut pparts = vec![];
                        for p in self.cx.collect("PageInfo", &c.sub())? {
                            let part = match p.name() {
                                "__typename" => PagePart::Typename("PageInfo".into()),
                                "hasNextPage" => {
                                    want_next = true;
                                    PagePart::HasNext
                                }
                                "hasPreviousPage" => {
                                    want_prev = true;
                                    PagePart::HasPrev
                                }
                                "startCursor" => {
                                    want_cursor = true;
                                    PagePart::Start
                                }
                                "endCursor" => {
                                    want_cursor = true;
                                    PagePart::End
                                }
                                _ => return Err(self.cx.unknown("PageInfo", &p.key, &p)),
                            };
                            pparts.push((p.key.clone(), part));
                        }
                        parts.push((c.key.clone(), ConnPart::PageInfo(pparts)));
                    }
                }
                _ => return Err(self.cx.unknown(&conn_ty, &c.key, &c)),
            }
        }

        // cursors
        let decode = |c: &str| -> R<Vec<Option<String>>> {
            let bad = || GqlError::at("that cursor is not valid here", pos);
            let bytes = B64.decode(c.trim()).map_err(|_| bad())?;
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| bad())?;
            let a = v.as_array().ok_or_else(bad)?;
            Ok(a.iter().map(|x| match x {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                x => Some(x.to_string()),
            }).collect())
        };
        let mut start = offset;
        let mut after_vals = None;
        let mut before_vals = None;
        if let Some(c) = &after_c {
            let v = decode(c)?;
            if keyset {
                if v.len() != order.len() {
                    return Err(GqlError::at("that cursor is not valid here: it was made for another order", pos));
                }
                after_vals = Some(v);
            } else {
                let p = v.first().cloned().flatten().and_then(|p| p.parse::<u64>().ok()).ok_or_else(|| GqlError::at("that cursor is not valid here", pos))?;
                start += p + 1;
            }
        }
        if let Some(c) = &before_c {
            let v = decode(c)?;
            if v.len() != order.len() {
                return Err(GqlError::at("that cursor is not valid here: it was made for another order", pos));
            }
            before_vals = Some(v);
        }

        // the base conditions (filter and relationship), written for an alias
        let filter = args.get("filter").cloned().unwrap_or(Value::Null);
        let base = |p: &mut Self, a: &str| -> R<String> {
            let mut w = vec![];
            let f = p.filter(t, Some(a), &filter)?;
            if f != "true" {
                w.push(f);
            }
            if let Some((their, outer)) = &corr {
                w.push(format!("{a}.{} = {outer}", ident(their)));
            }
            Ok(if w.is_empty() { "true".into() } else { w.join(" and ") })
        };

        let rows_sql = if want_rows {
            let a = self.alias();
            let mut w = vec![base(self, &a)?];
            if let Some(v) = &after_vals {
                w.push(self.after(a.as_str(), &order, v));
            }
            if let Some(v) = &before_vals {
                let flipped: Vec<OrderCol> = order.iter().map(OrderCol::flipped).collect();
                w.push(self.after(a.as_str(), &flipped, v));
            }
            let ord: Vec<String> = order.iter().map(|o| if backward { o.flipped().sql(&a) } else { o.sql(&a) }).collect();
            let mut edge = RowSql::default();
            edge.push(if want_cursor && keyset {
                format!("json_build_array({})", order.iter().map(|o| format!("cast({a}.{} as text)", ident(&o.col.name))).collect::<Vec<_>>().join(", "))
            } else {
                "null".into()
            });
            let mut node_plans = vec![];
            for (_, sel) in &nodes {
                self.deeper(pos)?;
                let (sql, plan) = self.row(ti, &a, sel)?;
                self.depth -= 1;
                edge.push(sql);
                node_plans.push(plan);
            }
            // the shapes found for each node go into their edge parts
            let mut it = node_plans.into_iter();
            for (_, p) in parts.iter_mut() {
                if let ConnPart::Edges(eparts) = p {
                    for (_, e) in eparts.iter_mut() {
                        if let EdgePart::Node(_, fields) = e {
                            *fields = it.next().unwrap_or_default();
                        }
                    }
                }
            }
            let order_by = if ord.is_empty() { String::new() } else { format!(" order by {}", ord.join(", ")) };
            let edge_sql = edge.exprs.join(", ");
            if corr.is_some() && keyset && matches!(src, Src::Table(_)) {
                // a relationship's page: its rows picked by key in a subquery (a `where`, not a derived table, which
                // the Chronos engine can't correlate below the first level), then aggregated in the same order
                let b = self.alias();
                let mut wb = vec![base(self, &b)?];
                if let Some(v) = &after_vals {
                    wb.push(self.after(b.as_str(), &order, v));
                }
                if let Some(v) = &before_vals {
                    let flipped: Vec<OrderCol> = order.iter().map(OrderCol::flipped).collect();
                    wb.push(self.after(b.as_str(), &flipped, v));
                }
                let ord_b: Vec<String> = order.iter().map(|o| if backward { o.flipped().sql(&b) } else { o.sql(&b) }).collect();
                let key = |al: &str| t.pk.iter().map(|i| format!("{al}.{}", ident(&t.cols[*i].name))).collect::<Vec<_>>().join(", ");
                let (ours, theirs) = if t.pk.len() == 1 { (key(&a), key(&b)) } else { (format!("({})", key(&a)), key(&b)) };
                format!(
                    "(select coalesce(json_agg(json_build_array({edge_sql}){order_by}), '[]') from {from} as {a} where {} and {ours} in \
                     (select {theirs} from {from} as {b} where {} order by {} limit {} offset {start}))",
                    w.join(" and "),
                    wb.join(" and "),
                    ord_b.join(", "),
                    n + 1
                )
            } else {
                format!(
                    "(select coalesce(json_agg(r.v), '[]') from (select json_build_array({edge_sql}) as v from {from} as {a} where {}{order_by} limit {} offset {start}) r)",
                    w.join(" and "),
                    n + 1
                )
            }
        } else {
            "null".into()
        };
        let total_sql = if want_total {
            let a = self.alias();
            let w = base(self, &a)?;
            format!("(select count(*) from {from} as {a} where {w})")
        } else {
            "null".into()
        };
        // rows on the other side of the page: before it going forward, after it going backward
        let (mut looked_back, mut looked_ahead) = (false, false);
        let more_sql = if !backward && want_prev && (after_vals.is_some() || start > 0) {
            looked_back = true;
            let a = self.alias();
            let mut w = vec![base(self, &a)?];
            if let Some(v) = &after_vals {
                let c = self.after(&a, &order, v);
                w.push(format!("not coalesce({c}, false)"));
            }
            format!("exists(select 1 from {from} as {a} where {})", w.join(" and "))
        } else if backward && want_next && before_vals.is_some() {
            looked_ahead = true;
            let a = self.alias();
            let mut w = vec![base(self, &a)?];
            if let Some(v) = &before_vals {
                let flipped: Vec<OrderCol> = order.iter().map(OrderCol::flipped).collect();
                let c = self.after(&a, &flipped, v);
                w.push(format!("not coalesce({c}, false)"));
            }
            format!("exists(select 1 from {from} as {a} where {})", w.join(" and "))
        } else {
            "null".into()
        };
        Ok((
            format!("json_build_array({rows_sql}, {total_sql}, {more_sql})"),
            ConnPlan { parts, backward, n, keyset, start, looked_back, looked_ahead },
        ))
    }

    /// One root field of a query: its SQL value and plan.
    fn query_field(&mut self, row: &mut RowSql, m: &Merged<'a>) -> R<Plan> {
        let q = self.model().ty("Query").ok_or_else(|| GqlError::new("the schema has no Query type"))?;
        match m.name() {
            "__typename" => return Ok(Plan::Typename("Query".into())),
            "__schema" => {
                return Ok(Plan::Const(introspect::schema(self.cx, &m.sub())?));
            }
            "__type" => {
                let name = m
                    .first()
                    .args
                    .iter()
                    .find(|(k, _)| k == "name")
                    .and_then(|(_, v)| self.cx.ast(v))
                    .and_then(|v| v.as_str().map(String::from))
                    .ok_or_else(|| GqlError::at("__type needs name: a String", m.first().pos))?;
                self.missed_type |= self.model().ty(&name).is_none();
                return Ok(Plan::Const(introspect::type_named(self.cx, &name, &m.sub())?));
            }
            _ => {}
        }
        let fd = q.field(m.name()).ok_or_else(|| GqlError { unknown_root: true, ..self.cx.unknown("Query", &m.key, m) })?;
        shape_ok(self.model(), fd, m)?;
        let args = self.cx.args(fd, m.first())?;
        match &fd.res {
            Res::Collection(ti) => {
                let (sql, c) = self.connection(Src::Table(*ti), &args, m, None)?;
                Ok(Plan::Conn { pos: row.push(sql), c: Box::new(c) })
            }
            Res::Node => {
                let id = args.get("nodeId").and_then(Value::as_str).unwrap_or_default();
                let Some((schema, name, keys)) = decode_node_id(id) else { return Ok(Plan::Const(Out::Null)) };
                let found = self.model().tables.iter().position(|t| t.schema == schema && t.name == name && t.select && t.node() && t.pk.len() == keys.len());
                let Some(ti) = found else { return Ok(Plan::Const(Out::Null)) };
                let t = self.table(ti);
                let a = self.alias();
                let mut eqs = vec![];
                for (ci, k) in t.pk.iter().zip(keys) {
                    let c = &t.cols[*ci];
                    let p = self.st.param(k, &c.sql_ty);
                    eqs.push(format!("{a}.{} = {p}", ident(&c.name)));
                }
                self.deeper(m.first().pos)?;
                let (inner, fields) = self.row(ti, &a, &m.sub())?;
                self.depth -= 1;
                let sql = format!("(select {inner} from {} as {a} where {} limit 1)", t.sql(), eqs.join(" and "));
                Ok(Plan::Object { pos: row.push(sql), fields })
            }
            Res::Function(fi) => self.function(row, *fi, &args, m, false),
            _ => Err(self.cx.unknown("Query", &m.key, m)),
        }
    }

    /// The SQL call of function `fi` with the arguments given.
    fn call(&mut self, fi: usize, args: &Map<String, Value>) -> String {
        let f = &self.model().funcs[fi];
        let mut passed = vec![];
        for a in &f.args {
            let Some(v) = args.get(&a.field) else { continue };
            let col = Col {
                name: a.name.clone(),
                field: a.field.clone(),
                sql_ty: a.sql_ty.clone(),
                scalar: a.scalar.clone(),
                list: a.list,
                nullable: true,
                has_default: a.has_default,
                description: None,
            };
            let p = self.st.param(text_of(v, &col), &a.sql_ty);
            passed.push(format!("{} => {p}", ident(&a.name)));
        }
        format!("{}({})", f.sql(), passed.join(", "))
    }

    /// A function's root field. In a mutation (`once`), a function returning rows is called once, in a CTE `fr`
    /// the statement starts with (`self.cte`).
    fn function(&mut self, row: &mut RowSql, fi: usize, args: &Map<String, Value>, m: &Merged<'a>, once: bool) -> R<Plan> {
        let f = &self.model().funcs[fi];
        let call = self.call(fi, args);
        let pos = m.first().pos;
        Ok(match &f.ret {
            FnRet::Void => Plan::Value(row.push(format!("(select null from (select {call}) as v limit 1)"))),
            FnRet::Scalar { scalar, list, set } => {
                let conv = |e: &str| if scalar.as_text() { if *list { format!("cast({e} as text[])") } else { format!("cast({e} as text)") } } else { e.to_string() };
                if *set {
                    Plan::Value(row.push(format!("(select coalesce(json_agg({}), '[]') from (select r from {call} as r) as p(r))", conv("p.r"))))
                } else {
                    Plan::Value(row.push(conv(&call)))
                }
            }
            FnRet::Row(ti) => {
                let a = self.alias();
                self.deeper(pos)?;
                let (inner, fields) = self.row(*ti, &a, &m.sub())?;
                self.depth -= 1;
                Plan::Object { pos: row.push(format!("(select {inner} from {call} as {a} limit 1)")), fields }
            }
            FnRet::Rows(ti) => {
                let src = if once {
                    self.cte = Some(format!("fr as (select * from {call})"));
                    Src::From("fr".into(), *ti)
                } else {
                    Src::From(call, *ti)
                };
                let (sql, c) = self.connection(src, args, m, None)?;
                Plan::Conn { pos: row.push(sql), c: Box::new(c) }
            }
        })
    }
}

/// `["schema", "table", pk...]` for a row.
fn node_id_sql(t: &Table, a: &str) -> String {
    let mut parts = vec![lit(&t.schema), lit(&t.name)];
    for ci in &t.pk {
        parts.push(format!("{a}.{}", ident(&t.cols[*ci].name)));
    }
    format!("json_build_array({})", parts.join(", "))
}

/// A `nodeId`'s schema, table and primary key values (as text).
pub fn decode_node_id(id: &str) -> Option<(String, String, Vec<Option<String>>)> {
    let bytes = B64.decode(id.trim()).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let a = v.as_array()?;
    let (s, t) = (a.first()?.as_str()?.to_string(), a.get(1)?.as_str()?.to_string());
    let keys = a[2..]
        .iter()
        .map(|x| match x {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            x => Some(x.to_string()),
        })
        .collect();
    Some((s, t, keys))
}

fn encode(v: &Value) -> String {
    B64.encode(v.to_string())
}

// ---- shaping the rows into the answer ----

fn shape_fields(fields: &[(String, Plan)], vals: &[Value]) -> Out {
    Out::Obj(fields.iter().map(|(k, p)| (k.clone(), shape(p, vals))).collect())
}

fn shape(p: &Plan, vals: &[Value]) -> Out {
    let at = |i: &usize| vals.get(*i).cloned().unwrap_or(Value::Null);
    match p {
        Plan::Typename(t) => Out::Raw(json!(t)),
        Plan::Const(o) => o.clone(),
        Plan::Value(i) => Out::Raw(at(i)),
        Plan::NodeId(i) => match at(i) {
            Value::Null => Out::Null,
            v => Out::Raw(json!(encode(&v))),
        },
        Plan::Object { pos, fields } => match at(pos) {
            Value::Null => Out::Null,
            v => shape_fields(fields, &flat(&v)),
        },
        Plan::Conn { pos, c } => shape_conn(c, &at(pos)),
        Plan::Response { pos, fields } => {
            let v = at(pos);
            let count = v.get(0).cloned().unwrap_or(json!(0));
            let recs = v.get(1).and_then(Value::as_array).cloned().unwrap_or_default();
            Out::Obj(
                fields
                    .iter()
                    .map(|(k, part)| {
                        let o = match part {
                            RespPart::Typename(t) => Out::Raw(json!(t)),
                            RespPart::Count => Out::Raw(count.clone()),
                            RespPart::Records(f) => Out::List(recs.iter().map(|r| shape_fields(f, &flat(r))).collect()),
                        };
                        (k.clone(), o)
                    })
                    .collect(),
            )
        }
    }
}

fn shape_conn(c: &ConnPlan, v: &Value) -> Out {
    if v.is_null() {
        return Out::Null;
    }
    let mut rows: Vec<Value> = v.get(0).and_then(Value::as_array).cloned().unwrap_or_default();
    let total = v.get(1).cloned().unwrap_or(Value::Null);
    let other_side = v.get(2).and_then(Value::as_bool).unwrap_or(false);
    let more = rows.len() as u64 > c.n;
    rows.truncate(c.n as usize);
    if c.backward {
        rows.reverse();
    }
    let cursors: Vec<String> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| if c.keyset { encode(&r.get(0).cloned().unwrap_or(Value::Null)) } else { encode(&json!([c.start + i as u64])) })
        .collect();
    let (has_next, has_prev) = if c.backward {
        (c.looked_ahead && other_side, more)
    } else {
        (more, c.looked_back && other_side)
    };
    Out::Obj(
        c.parts
            .iter()
            .map(|(k, part)| {
                let o = match part {
                    ConnPart::Typename(t) => Out::Raw(json!(t)),
                    ConnPart::Total => Out::Raw(total.clone()),
                    ConnPart::Edges(eparts) => Out::List(
                        rows.iter()
                            .zip(&cursors)
                            .map(|(r, cur)| {
                                Out::Obj(
                                    eparts
                                        .iter()
                                        .map(|(ek, e)| {
                                            let o = match e {
                                                EdgePart::Typename(t) => Out::Raw(json!(t)),
                                                EdgePart::Cursor => Out::Raw(json!(cur)),
                                                EdgePart::Node(i, f) => shape_fields(f, &flat(r.get(*i).unwrap_or(&Value::Null))),
                                            };
                                            (ek.clone(), o)
                                        })
                                        .collect(),
                                )
                            })
                            .collect(),
                    ),
                    ConnPart::PageInfo(pparts) => Out::Obj(
                        pparts
                            .iter()
                            .map(|(pk, p)| {
                                let o = match p {
                                    PagePart::Typename(t) => Out::Raw(json!(t)),
                                    PagePart::HasNext => Out::Raw(json!(has_next)),
                                    PagePart::HasPrev => Out::Raw(json!(has_prev)),
                                    PagePart::Start => cursors.first().map_or(Out::Null, |c| Out::Raw(json!(c))),
                                    PagePart::End => cursors.last().map_or(Out::Null, |c| Out::Raw(json!(c))),
                                };
                                (pk.clone(), o)
                            })
                            .collect(),
                    ),
                };
                (k.clone(), o)
            })
            .collect(),
    )
}

// ---- the two kinds of operation ----

/// A planned query: one statement (or none, when only introspection was asked), and how to shape its row.
pub struct QueryPlan {
    pub stmt: Option<Stmt>,
    fields: Vec<(String, Plan)>,
    /// `__type(name:)` named a type the model lacks (answered null): a table made a moment ago may be it.
    pub unknown_type: bool,
}

impl QueryPlan {
    /// The answer, from the statement's row (`None` if there was no statement).
    pub fn shape(&self, row: Option<&Value>) -> Out {
        let vals = row.map(flat).unwrap_or_default();
        shape_fields(&self.fields, &vals)
    }
}

pub fn plan_query<'a>(cx: &Ctx<'a>, op: &'a Operation) -> R<QueryPlan> {
    let mut p = Planner { cx, st: Stmt::default(), aliases: 0, depth: 0, write: None, cte: None, missed_type: false };
    let sel: Vec<&Selection> = op.selection.iter().collect();
    let mut row = RowSql::default();
    let mut fields = vec![];
    for m in cx.collect("Query", &sel)? {
        let plan = p.query_field(&mut row, &m)?;
        fields.push((m.key.clone(), plan));
    }
    let stmt = if row.exprs.is_empty() {
        None
    } else {
        let mut st = p.st;
        st.sql = format!("select cast({} as text)", row.sql());
        Some(st)
    };
    Ok(QueryPlan { stmt, fields, unknown_type: p.missed_type })
}

/// One root field of a mutation: its statement, the most rows it may change, and how to shape its row.
pub struct MutationStep {
    pub key: String,
    pub stmt: Stmt,
    pub at_most: Option<i64>,
    plan: Plan,
}

impl MutationStep {
    /// The rows it changed (for `atMost`), from its row.
    pub fn affected(&self, row: &Value) -> i64 {
        match &self.plan {
            Plan::Response { pos, .. } => flat(row).get(*pos).and_then(|v| v.get(0)).and_then(Value::as_i64).unwrap_or(0),
            _ => 0,
        }
    }
    pub fn shape(&self, row: &Value) -> Out {
        shape(&self.plan, &flat(row))
    }
}

/// Each root field of a mutation, planned before any runs (so a bad field changes nothing). `Typename` fields
/// need no statement; they come back as constant steps.
pub enum Step {
    Const(String, Out),
    Run(MutationStep),
}

pub fn plan_mutation<'a>(cx: &Ctx<'a>, op: &'a Operation) -> R<Vec<Step>> {
    if !cx.model.mutation {
        return Err(GqlError { unknown_root: true, ..GqlError::new("this schema has no mutations for your role") });
    }
    let mt = cx.model.ty("Mutation").ok_or_else(|| GqlError::new("the schema has no Mutation type"))?;
    let sel: Vec<&Selection> = op.selection.iter().collect();
    let mut steps = vec![];
    for m in cx.collect("Mutation", &sel)? {
        if m.name() == "__typename" {
            steps.push(Step::Const(m.key.clone(), Out::Raw(json!("Mutation"))));
            continue;
        }
        let fd = mt.field(m.name()).ok_or_else(|| GqlError { unknown_root: true, ..cx.unknown("Mutation", &m.key, &m) })?;
        shape_ok(cx.model, fd, &m)?;
        let args = cx.args(fd, m.first())?;
        let mut p = Planner { cx, st: Stmt::default(), aliases: 0, depth: 0, write: None, cte: None, missed_type: false };
        let mut row = RowSql::default();
        let (plan, at_most) = match &fd.res {
            Res::Insert(ti) => (p.insert(&mut row, *ti, &args, &m)?, None),
            Res::Update(ti) => (p.update(&mut row, *ti, &args, &m)?, args.get("atMost").and_then(Value::as_i64)),
            Res::Delete(ti) => (p.delete(&mut row, *ti, &args, &m)?, args.get("atMost").and_then(Value::as_i64)),
            Res::Function(fi) => (p.function(&mut row, *fi, &args, &m, true)?, None),
            _ => return Err(cx.unknown("Mutation", &m.key, &m)),
        };
        let mut st = p.st;
        let with = [p.write, p.cte].into_iter().flatten().collect::<Vec<_>>();
        let with = if with.is_empty() { String::new() } else { format!("with {} ", with.join(", ")) };
        st.sql = format!("{with}select cast({} as text)", row.sql());
        steps.push(Step::Run(MutationStep { key: m.key.clone(), stmt: st, at_most, plan }));
    }
    Ok(steps)
}

impl<'c, 'a> Planner<'c, 'a> {
    /// `affectedCount` and `records` over the CTE `w` of the changed rows.
    fn response(&mut self, row: &mut RowSql, ti: usize, m: &Merged<'a>) -> R<Plan> {
        let t = self.table(ti);
        let resp_ty = self
            .model()
            .ty("Mutation")
            .and_then(|x| x.field(m.name()))
            .map(|f| f.ty.base().to_string())
            .ok_or_else(|| self.cx.unknown("Mutation", &m.key, m))?;
        let mut parts = vec![];
        let mut records = "null".to_string();
        for f in self.cx.collect(&resp_ty, &m.sub())? {
            match f.name() {
                "__typename" => parts.push((f.key.clone(), RespPart::Typename(resp_ty.clone()))),
                "affectedCount" => parts.push((f.key.clone(), RespPart::Count)),
                "records" => {
                    let rfd = self.model().ty(&resp_ty).and_then(|x| x.field("records")).ok_or_else(|| self.cx.unknown(&resp_ty, &f.key, &f))?;
                    shape_ok(self.model(), rfd, &f)?;
                    if !t.select {
                        return Err(GqlError::at(format!("your role may not select {}, so its records can't be returned", t.type_name), f.first().pos));
                    }
                    let a = self.alias();
                    self.deeper(f.first().pos)?;
                    let (inner, fields) = self.row(ti, &a, &f.sub())?;
                    self.depth -= 1;
                    if records != "null" {
                        return Err(GqlError::at("select records once per mutation", f.first().pos));
                    }
                    records = format!("(select coalesce(json_agg(r.v), '[]') from (select {inner} as v from w as {a}) r)");
                    parts.push((f.key.clone(), RespPart::Records(fields)));
                }
                _ => return Err(self.cx.unknown(&resp_ty, &f.key, &f)),
            }
        }
        let pos = row.push(format!("json_build_array((select count(*) from w), {records})"));
        Ok(Plan::Response { pos, fields: parts })
    }

    fn insert(&mut self, row: &mut RowSql, ti: usize, args: &Map<String, Value>, m: &Merged<'a>) -> R<Plan> {
        let t = self.table(ti);
        let objects = args.get("objects").and_then(Value::as_array).cloned().unwrap_or_default();
        if objects.is_empty() {
            return Err(GqlError::at("objects is empty: give at least one row", m.first().pos));
        }
        // every column any row names, in the table's order; a row that leaves one out takes its default
        let cols: Vec<&Col> = t.cols.iter().filter(|c| objects.iter().any(|o| o.get(&c.field).is_some())).collect();
        let cols = if cols.is_empty() { vec![&t.cols[0]] } else { cols };
        let mut values = vec![];
        for o in &objects {
            let vs: Vec<String> = cols
                .iter()
                .map(|c| match o.get(&c.field) {
                    Some(v) => self.st.param(text_of(v, c), &c.sql_ty),
                    None => "default".into(),
                })
                .collect();
            values.push(format!("({})", vs.join(", ")));
        }
        let names: Vec<String> = cols.iter().map(|c| ident(&c.name)).collect();
        self.write = Some(format!("w as (insert into {} ({}) values {} returning *)", t.sql(), names.join(", "), values.join(", ")));
        self.response(row, ti, m)
    }

    fn update(&mut self, row: &mut RowSql, ti: usize, args: &Map<String, Value>, m: &Merged<'a>) -> R<Plan> {
        let t = self.table(ti);
        let set = args.get("set").and_then(Value::as_object).cloned().unwrap_or_default();
        let mut sets = vec![];
        for (k, v) in &set {
            let (_, c) = t.col_by_field(k).ok_or_else(|| GqlError::at(format!("{} has no column {k}", t.type_name), m.first().pos))?;
            let p = self.st.param(text_of(v, c), &c.sql_ty);
            sets.push(format!("{} = {p}", ident(&c.name)));
        }
        if sets.is_empty() {
            return Err(GqlError::at("set names no column: give at least one", m.first().pos));
        }
        let w = self.filter(t, None, args.get("filter").unwrap_or(&Value::Null))?;
        self.write = Some(format!("w as (update {} set {} where {w} returning *)", t.sql(), sets.join(", ")));
        self.response(row, ti, m)
    }

    fn delete(&mut self, row: &mut RowSql, ti: usize, args: &Map<String, Value>, m: &Merged<'a>) -> R<Plan> {
        let t = self.table(ti);
        let w = self.filter(t, None, args.get("filter").unwrap_or(&Value::Null))?;
        self.write = Some(format!("w as (delete from {} where {w} returning *)", t.sql()));
        self.response(row, ti, m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::schema;
    use crate::parse::parse;

    fn model(role: &str) -> Model {
        let (s, x) = schema();
        Model::build(&s, &x, role, 1000)
    }

    fn query(m: &Model, q: &str, vars: Value) -> R<QueryPlan> {
        let doc = parse(q).unwrap();
        let op = pick(&doc, None)?;
        let vars = variables(m, op, vars.as_object().unwrap())?;
        let cx = Ctx { model: m, doc: &doc, vars };
        plan_query(&cx, op)
    }

    #[test]
    fn a_collection_is_one_statement() {
        let m = model("authenticated");
        let p = query(
            &m,
            r#"query($n: Int!) { blogCollection(first: $n, filter: {name: {startsWith: "a_"}, or: [{id: {eq: "5"}}, {mood: {is: NULL}}]}, orderBy: [{name: DescNullsLast}]) {
                totalCount
                edges { cursor node { nodeId id name blogPostCollection(first: 2) { edges { node { title blog { name } } } } } }
                pageInfo { hasNextPage endCursor }
            } }"#,
            json!({"n": 5}),
        )
        .unwrap();
        let st = p.stmt.unwrap();
        assert!(st.sql.starts_with("select cast(json_build_array(json_build_array(json_build_array((select coalesce(json_agg(r.v), '[]')"), "{}", st.sql);
        assert!(st.sql.contains("cast(t1.\"name\" as text) like cast($1::text as text)"), "{}", st.sql);
        assert!(st.sql.contains("(t1.\"id\" = cast($2::text as bigint) or t1.\"mood\" is null)"), "{}", st.sql);
        assert!(st.sql.contains("order by t1.\"name\" desc nulls last, t1.\"id\" asc nulls last limit 6 offset 0"), "{}", st.sql);
        assert!(st.sql.contains("where t2.\"blog_id\" = t1.\"id\""), "{}", st.sql);
        assert!(st.sql.contains("from \"public\".\"blog\" as t3 where t3.\"id\" = t2.\"blog_id\" limit 1"), "{}", st.sql);
        // a relationship's page is picked by key, not from a derived table
        assert!(st.sql.contains("and t2.\"id\" in (select t4.\"id\" from \"public\".\"blog_post\" as t4 where t4.\"blog_id\" = t1.\"id\" order by t4.\"id\" asc nulls last limit 3 offset 0))"), "{}", st.sql);
        assert!(st.sql.contains("(select count(*) from \"public\".\"blog\" as"), "{}", st.sql);
        assert_eq!(st.params[0], "a\\_%");
        assert_eq!(st.params[1], "5");
    }

    #[test]
    fn answers_are_shaped_from_rows() {
        let m = model("authenticated");
        let p = query(&m, "{ a: blogCollection(first: 1) { __typename edges { cursor node { nodeId id } } pageInfo { hasNextPage hasPreviousPage startCursor } } }", json!({})).unwrap();
        // two rows read for a page of one: there is a next page
        let edge = |c: &str, id: i64| json!([[c], [[["public", "blog", id], c]]]);
        let row = json!([[[[edge("1", 1), edge("2", 2)], null, null]]]);
        let out = p.shape(Some(&row)).value();
        let cur = B64.encode("[\"1\"]");
        let node = B64.encode("[\"public\",\"blog\",1]");
        assert_eq!(
            out,
            json!({"a": {"__typename": "BlogConnection", "edges": [{"cursor": cur, "node": {"nodeId": node, "id": "1"}}], "pageInfo": {"hasNextPage": true, "hasPreviousPage": false, "startCursor": cur}}})
        );
        assert_eq!(decode_node_id(&node), Some(("public".into(), "blog".into(), vec![Some("1".into())])));
    }

    #[test]
    fn mistakes_are_named() {
        let m = model("anon");
        let e = |q: &str, v: Value| query(&m, q, v).err().unwrap().message;
        assert!(e("{ blogCollection { nope } }", json!({})).contains("Cannot query field \"nope\" on type \"BlogConnection\""));
        assert!(e("{ secretsCollection { totalCount } }", json!({})).contains("Cannot query field \"secretsCollection\""));
        assert!(e("query($n: Int!) { blogCollection(first: $n) { totalCount } }", json!({})).contains("was not provided"));
        assert!(e("{ blogCollection(first: \"x\") { totalCount } }", json!({})).contains("not a valid Int"));
        assert!(e("{ blogCollection(filter: {nope: {eq: 1}}) { totalCount } }", json!({})).contains("has no field \"nope\""));
        assert!(e("{ blogCollection(first: 1, last: 1) { totalCount } }", json!({})).contains("not both"));
        assert!(e("{ blogCollection { edges { node { name { x } } } } }", json!({})).contains("must not have a selection"));
        assert!(e("{ blogCollection }", json!({})).contains("must have a selection"));
        assert!(e("{ blogCollection(after: \"!!\") { totalCount edges { cursor } } }", json!({})).contains("cursor"));
        assert!(e("{ ...F } fragment F on Query { ...F }", json!({})).contains("within itself"));
        assert!(query(&m, "{ blogCollection { totalCount @skip(if: true) } }", json!({})).is_ok());
    }

    #[test]
    fn introspection_needs_no_statement() {
        let m = model("anon");
        let p = query(&m, "{ __schema { queryType { name } mutationType { name } types { name kind } } __type(name: \"Blog\") { fields { name type { kind ofType { name } } } } }", json!({})).unwrap();
        assert!(p.stmt.is_none() && !p.unknown_type);
        // a type not in the model answers null, and asks for the schema to be read again (it may be new)
        let miss = query(&m, "{ __type(name: \"Nope\") { name } }", json!({})).unwrap();
        assert!(miss.unknown_type);
        assert_eq!(miss.shape(None).value()["__type"], Value::Null);
        let out = p.shape(None).value();
        assert_eq!(out["__schema"]["queryType"]["name"], "Query");
        assert_eq!(out["__schema"]["mutationType"], Value::Null);
        assert!(out["__schema"]["types"].as_array().unwrap().iter().any(|t| t["name"] == "__Type"));
        let id = out["__type"]["fields"].as_array().unwrap().iter().find(|f| f["name"] == "id").unwrap();
        assert_eq!(id["type"], json!({"kind": "NON_NULL", "ofType": {"name": "BigInt"}}));
    }

    #[test]
    fn mutations_are_planned_before_any_runs() {
        let m = model("authenticated");
        let doc = parse(r#"mutation { a: insertIntoBlogPostCollection(objects: [{id: 1, blogId: "1"}, {id: 2, blogId: "1", title: "t"}]) { affectedCount records { id title } } b: updateBlogCollection(set: {name: "x"}, filter: {id: {eq: "1"}}, atMost: 2) { affectedCount } }"#).unwrap();
        let op = pick(&doc, None).unwrap();
        let cx = Ctx { model: &m, doc: &doc, vars: Map::new() };
        let steps = plan_mutation(&cx, op).unwrap();
        let Step::Run(a) = &steps[0] else { panic!() };
        assert!(a.stmt.sql.starts_with("with w as (insert into \"public\".\"blog_post\" (\"id\", \"blog_id\", \"title\") values (cast($1::text as integer), cast($2::text as bigint), default), (cast($3::text as integer), cast($4::text as bigint), cast($5::text as text)) returning *) select"), "{}", a.stmt.sql);
        let Step::Run(b) = &steps[1] else { panic!() };
        assert_eq!(b.at_most, Some(2));
        assert!(b.stmt.sql.starts_with("with w as (update \"public\".\"blog\" set \"name\" = cast($1::text as text) where \"id\" = cast($2::text as bigint) returning *)"), "{}", b.stmt.sql);
        assert_eq!(b.affected(&json!([[[3, null]]])), 3);
        let bad = parse("mutation { deleteFromBlogCollection(filter: {id: {eq: \"1\"}}) { affectedCount records { nope } } }").unwrap();
        assert!(plan_mutation(&Ctx { model: &m, doc: &bad, vars: Map::new() }, pick(&bad, None).unwrap()).is_err());
    }
}
