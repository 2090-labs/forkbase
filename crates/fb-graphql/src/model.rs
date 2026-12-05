//! The GraphQL schema, made from the REST API's schema cache (tables, views, columns, primary keys, foreign keys,
//! functions) and what `Extras` reads besides it (enums, comments, each role's privileges), following pg_graphql's
//! conventions: a `<Type>Collection` connection per table on `Query`, `node(nodeId:)`, filters and orderings per
//! column, `insertInto`/`update`/`deleteFrom<Type>Collection` on `Mutation`, relationships from foreign keys, functions
//! as fields (stable and immutable ones on `Query`, volatile ones on `Mutation`). Names are inflected to camelCase
//! when the schema's comment says `@graphql({"inflect_names": true})`, as pg_graphql does.
//!
//! A model is made per role: a table appears only if the role may select, insert, update or delete it, and each
//! entry point only if the role holds that privilege (pg_graphql's rule); a function only if it may execute it.

use fb_db::{Db, DbError};
use fb_rest::schema::{self as rs, Returns, Schema};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A reference to a type: a name, a list of one, or one that is never null.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeRef {
    Named(String),
    List(Box<TypeRef>),
    NonNull(Box<TypeRef>),
}

impl TypeRef {
    pub fn named(n: &str) -> TypeRef {
        TypeRef::Named(n.to_string())
    }
    pub fn nn(self) -> TypeRef {
        TypeRef::NonNull(Box::new(self))
    }
    pub fn list(self) -> TypeRef {
        TypeRef::List(Box::new(self))
    }
    /// The name under every list and non-null.
    pub fn base(&self) -> &str {
        match self {
            TypeRef::Named(n) => n,
            TypeRef::List(t) | TypeRef::NonNull(t) => t.base(),
        }
    }
}

impl std::fmt::Display for TypeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeRef::Named(n) => write!(f, "{n}"),
            TypeRef::List(t) => write!(f, "[{t}]"),
            TypeRef::NonNull(t) => write!(f, "{t}!"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Scalar,
    Object,
    Interface,
    Enum,
    InputObject,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Scalar => "SCALAR",
            Kind::Object => "OBJECT",
            Kind::Interface => "INTERFACE",
            Kind::Enum => "ENUM",
            Kind::InputObject => "INPUT_OBJECT",
        }
    }
}

/// An argument or an input object's field.
#[derive(Debug, Clone)]
pub struct InputDef {
    pub name: String,
    pub description: Option<String>,
    pub ty: TypeRef,
    /// Its default, as JSON and as GraphQL writes it (for introspection).
    pub default: Option<(Value, String)>,
}

impl InputDef {
    fn new(name: &str, ty: TypeRef) -> InputDef {
        InputDef { name: name.into(), description: None, ty, default: None }
    }
}

/// What a field answers with: how the executor computes it.
#[derive(Debug, Clone, PartialEq)]
pub enum Res {
    /// Answered from the type's own value (introspection, connections' parts, responses' parts).
    Plain,
    /// A table's column (index into `Table::cols`).
    Column(usize),
    NodeId,
    /// The one row of `table` whose `their` column equals this row's `ours`.
    ToOne { table: usize, their: String, ours: String },
    /// The rows of `table` whose `their` column equals this row's `ours`, as a connection.
    ToMany { table: usize, their: String, ours: String },
    Collection(usize),
    Node,
    Function(usize),
    Insert(usize),
    Update(usize),
    Delete(usize),
}

#[derive(Debug, Clone)]
pub struct FieldDef {
    pub name: String,
    pub description: Option<String>,
    pub args: Vec<InputDef>,
    pub ty: TypeRef,
    pub res: Res,
}

impl FieldDef {
    fn plain(name: &str, ty: TypeRef) -> FieldDef {
        FieldDef { name: name.into(), description: None, args: vec![], ty, res: Res::Plain }
    }
}

/// What a type stands for, to the executor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Meta {
    Plain,
    Query,
    Mutation,
    Table(usize),
    Connection(usize),
    Edge(usize),
    PageInfo,
    /// A mutation's answer: `affectedCount` and `records` of the table.
    Response(usize),
}

#[derive(Debug, Clone)]
pub struct TypeDef {
    pub name: String,
    pub kind: Kind,
    pub description: Option<String>,
    pub fields: Vec<FieldDef>,
    pub interfaces: Vec<String>,
    pub possible: Vec<String>,
    pub enum_values: Vec<String>,
    pub inputs: Vec<InputDef>,
    pub meta: Meta,
}

impl TypeDef {
    fn new(name: &str, kind: Kind, meta: Meta) -> TypeDef {
        TypeDef {
            name: name.into(),
            kind,
            description: None,
            fields: vec![],
            interfaces: vec![],
            possible: vec![],
            enum_values: vec![],
            inputs: vec![],
            meta,
        }
    }
    fn described(mut self, d: &str) -> TypeDef {
        self.description = Some(d.into());
        self
    }
    pub fn field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }
    pub fn input(&self, name: &str) -> Option<&InputDef> {
        self.inputs.iter().find(|f| f.name == name)
    }
}

/// A column's GraphQL scalar.
#[derive(Debug, Clone, PartialEq)]
pub enum Scalar {
    Int,
    BigInt,
    Float,
    BigFloat,
    String,
    Boolean,
    Uuid,
    Date,
    Datetime,
    Time,
    Json,
    Opaque,
    /// A database enum, by its GraphQL type name.
    Enum(String),
}

impl Scalar {
    pub fn name(&self) -> &str {
        match self {
            Scalar::Int => "Int",
            Scalar::BigInt => "BigInt",
            Scalar::Float => "Float",
            Scalar::BigFloat => "BigFloat",
            Scalar::String => "String",
            Scalar::Boolean => "Boolean",
            Scalar::Uuid => "UUID",
            Scalar::Date => "Date",
            Scalar::Datetime => "Datetime",
            Scalar::Time => "Time",
            Scalar::Json => "JSON",
            Scalar::Opaque => "Opaque",
            Scalar::Enum(n) => n,
        }
    }
    /// Sent as text, so no precision is lost on the way (and JSON as its text, as pg_graphql does).
    pub fn as_text(&self) -> bool {
        matches!(self, Scalar::BigInt | Scalar::BigFloat | Scalar::Json)
    }
    /// Whether rows can be ordered and compared by it.
    pub fn orderable(&self) -> bool {
        !matches!(self, Scalar::Json | Scalar::Opaque)
    }
    /// Its filter input type (`IntFilter`, ...), or `None` when it has none.
    pub fn filter(&self, list: bool) -> Option<String> {
        if matches!(self, Scalar::Json) {
            return None;
        }
        if list {
            return if matches!(self, Scalar::Opaque) { None } else { Some(format!("{}ListFilter", self.name())) };
        }
        Some(format!("{}Filter", self.name()))
    }
}

#[derive(Debug, Clone)]
pub struct Col {
    /// Its SQL name.
    pub name: String,
    /// Its GraphQL field name.
    pub field: String,
    /// The SQL type values are cast to.
    pub sql_ty: String,
    pub scalar: Scalar,
    pub list: bool,
    pub nullable: bool,
    pub has_default: bool,
    pub description: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub view: bool,
    /// Its GraphQL type name.
    pub type_name: String,
    /// Whether its schema inflects names (`@graphql({"inflect_names": true})`).
    pub inflect: bool,
    pub cols: Vec<Col>,
    /// Its primary key's columns (indexes into `cols`); empty: rows page by offset and have no `nodeId`.
    pub pk: Vec<usize>,
    pub select: bool,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
}

impl Table {
    pub fn sql(&self) -> String {
        format!("{}.{}", rs::ident(&self.schema), rs::ident(&self.name))
    }
    pub fn col_by_field(&self, field: &str) -> Option<(usize, &Col)> {
        self.cols.iter().enumerate().find(|(_, c)| c.field == field)
    }
    pub fn col_by_name(&self, name: &str) -> Option<&Col> {
        self.cols.iter().find(|c| c.name == name)
    }
    pub fn node(&self) -> bool {
        !self.pk.is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct FnArg {
    pub name: String,
    pub field: String,
    pub sql_ty: String,
    pub scalar: Scalar,
    pub list: bool,
    pub has_default: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FnRet {
    Void,
    /// One value, or (`set`) a list of them.
    Scalar { scalar: Scalar, list: bool, set: bool },
    /// One row of a table.
    Row(usize),
    /// Rows of a table, as a connection.
    Rows(usize),
}

#[derive(Debug, Clone)]
pub struct Func {
    pub schema: String,
    pub name: String,
    pub field: String,
    pub args: Vec<FnArg>,
    pub ret: FnRet,
    /// volatile: a mutation.
    pub mutation: bool,
}

impl Func {
    pub fn sql(&self) -> String {
        format!("{}.{}", rs::ident(&self.schema), rs::ident(&self.name))
    }
}

/// What the role may do to a table or call.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Grants {
    pub select: bool,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
}

/// What the catalog says beyond the REST schema cache. Read once per schema version, for every role.
#[derive(Debug, Default, Clone)]
pub struct Extras {
    /// enum type name to its labels, in order.
    pub enums: BTreeMap<String, Vec<String>>,
    /// schema to its comment.
    pub schema_comments: HashMap<String, String>,
    /// (schema, table) to its comment.
    pub table_comments: HashMap<(String, String), String>,
    /// (schema, table, column) to its comment.
    pub column_comments: HashMap<(String, String, String), String>,
    /// (schema, function) to its comment.
    pub function_comments: HashMap<(String, String), String>,
    /// (role, schema, table) to its privileges.
    pub tables: HashMap<(String, String, String), Grants>,
    /// (role, schema, function) to whether it may be executed (every overload).
    pub functions: HashMap<(String, String, String), bool>,
    /// (schema, function) to whether it returns a set, from its declared result (`SETOF ...`, `TABLE(...)`):
    /// the Chronos engine's `proretset` is true for every function returning a table's row type, `setof` or not.
    pub function_sets: HashMap<(String, String), bool>,
}

/// The roles a model is made for.
pub const ROLES: [&str; 3] = fb_rest::ROLES;

impl Extras {
    pub async fn load(db: &Db, schemas: &[String]) -> Result<Extras, DbError> {
        let c = db.conn().await?;
        let mut x = Extras::default();
        let rows = c
            .query(
                "select t.typname::text, e.enumlabel::text from pg_enum e join pg_type t on t.oid = e.enumtypid \
                 join pg_namespace n on n.oid = t.typnamespace \
                 where n.nspname not in ('pg_catalog', 'information_schema') order by t.typname, e.enumsortorder",
                &[],
            )
            .await?;
        for r in rows {
            x.enums.entry(r.get::<_, String>(0)).or_default().push(r.get(1));
        }
        let privs = |obj: &str, what: &[&str]| {
            ROLES
                .iter()
                .flat_map(|r| what.iter().map(move |w| format!("{f}('{r}', {obj}, '{w}')", f = if *w == "EXECUTE" { "has_function_privilege" } else { "has_table_privilege" })))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let kinds = ["SELECT", "INSERT", "UPDATE", "DELETE"];
        for s in schemas {
            if let Some(r) = c
                .query_opt("select obj_description(n.oid, 'pg_namespace') from pg_namespace n where n.nspname = $1", &[s])
                .await?
            {
                if let Some(t) = r.get::<_, Option<String>>(0) {
                    x.schema_comments.insert(s.clone(), t);
                }
            }
            let q = format!(
                "select c.relname::text, obj_description(c.oid, 'pg_class'), {} from pg_class c \
                 join pg_namespace n on n.oid = c.relnamespace where n.nspname = $1 and c.relkind in ('r', 'v', 'm', 'p', 'f')",
                privs("c.oid", &kinds)
            );
            for r in c.query(&q, &[s]).await? {
                let t: String = r.get(0);
                if let Some(d) = r.get::<_, Option<String>>(1) {
                    x.table_comments.insert((s.clone(), t.clone()), d);
                }
                for (i, role) in ROLES.iter().enumerate() {
                    let b = |k: usize| r.get::<_, Option<bool>>(2 + i * 4 + k).unwrap_or(false);
                    x.tables.insert(
                        (role.to_string(), s.clone(), t.clone()),
                        Grants { select: b(0), insert: b(1), update: b(2), delete: b(3) },
                    );
                }
            }
            let cols = c
                .query(
                    "select c.relname::text, a.attname::text, col_description(c.oid, a.attnum) from pg_attribute a \
                     join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace \
                     where n.nspname = $1 and a.attnum > 0 and not a.attisdropped and col_description(c.oid, a.attnum) is not null",
                    &[s],
                )
                .await?;
            for r in cols {
                if let Some(d) = r.get::<_, Option<String>>(2) {
                    x.column_comments.insert((s.clone(), r.get(0), r.get(1)), d);
                }
            }
            let q = format!(
                "select p.proname::text, obj_description(p.oid, 'pg_proc'), pg_get_function_result(p.oid), {} from pg_proc p \
                 join pg_namespace n on n.oid = p.pronamespace where n.nspname = $1 and p.prokind = 'f'",
                privs("p.oid", &["EXECUTE"])
            );
            for r in c.query(&q, &[s]).await? {
                let f: String = r.get(0);
                if let Some(d) = r.get::<_, Option<String>>(1) {
                    x.function_comments.insert((s.clone(), f.clone()), d);
                }
                let result = r.get::<_, Option<String>>(2).unwrap_or_default();
                let result = result.trim();
                let set = result.starts_with("SETOF ") || result.starts_with("TABLE(");
                let e = x.function_sets.entry((s.clone(), f.clone())).or_insert(set);
                *e = *e || set;
                for (i, role) in ROLES.iter().enumerate() {
                    let ok = r.get::<_, Option<bool>>(3 + i).unwrap_or(false);
                    let e = x.functions.entry((role.to_string(), s.clone(), f.clone())).or_insert(true);
                    *e = *e && ok;
                }
            }
        }
        Ok(x)
    }
}

/// A comment's `@graphql({...})` directive, and the rest of it (the description).
pub fn directive(comment: Option<&String>) -> (Value, Option<String>) {
    let Some(c) = comment else { return (json!({}), None) };
    let Some(at) = c.find("@graphql(") else {
        let d = c.trim();
        return (json!({}), (!d.is_empty()).then(|| d.to_string()));
    };
    let after = &c[at + "@graphql(".len()..];
    let mut it = serde_json::Deserializer::from_str(after).into_iter::<Value>();
    let (v, used) = match it.next() {
        Some(Ok(v)) => (v, it.byte_offset()),
        _ => {
            tracing::warn!("graphql: a comment's @graphql(...) is not JSON, so it is ignored: {c}");
            (json!({}), 0)
        }
    };
    let tail = after[used..].trim_start();
    let tail = tail.strip_prefix(')').unwrap_or(tail);
    let desc = format!("{}{}", &c[..at], tail);
    let desc = desc.trim();
    (if v.is_object() { v } else { json!({}) }, (!desc.is_empty()).then(|| desc.to_string()))
}

/// A valid GraphQL name.
pub fn valid(n: &str) -> bool {
    let mut cs = n.chars();
    cs.next().is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && cs.all(|c| c == '_' || c.is_ascii_alphanumeric())
        && !n.starts_with("__")
}

/// `blog_post` as `BlogPost`.
pub fn pascal(s: &str) -> String {
    s.split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

/// `blog_post` as `blogPost`.
pub fn camel(s: &str) -> String {
    lower_first(&pascal(s))
}

pub fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// The scalar a SQL type maps to (pg_graphql's mapping), and whether it is an array; enums by their GraphQL name.
pub fn scalar_of(sql_ty: &str, enums: &HashMap<String, String>) -> (Scalar, bool) {
    let t = sql_ty.trim();
    if let Some(inner) = t.strip_suffix("[]") {
        let (s, _) = scalar_of(inner, enums);
        return (s, true);
    }
    let bare = t.trim_matches('"').replace("\"\"", "\"");
    let short = bare.rsplit('.').next().unwrap_or(&bare).trim_matches('"').to_string();
    if let Some(e) = enums.get(&short) {
        return (Scalar::Enum(e.clone()), false);
    }
    let base = t.split('(').next().unwrap_or(t).trim();
    let s = match base {
        "smallint" | "integer" | "int" | "int2" | "int4" | "serial" | "smallserial" => Scalar::Int,
        "bigint" | "int8" | "bigserial" => Scalar::BigInt,
        "real" | "double precision" | "float4" | "float8" => Scalar::Float,
        "numeric" | "decimal" => Scalar::BigFloat,
        "text" | "character varying" | "varchar" | "character" | "char" | "bpchar" | "name" | "citext" => Scalar::String,
        "boolean" | "bool" => Scalar::Boolean,
        "uuid" => Scalar::Uuid,
        "date" => Scalar::Date,
        "timestamp with time zone" | "timestamp without time zone" | "timestamptz" | "timestamp" => Scalar::Datetime,
        "time with time zone" | "time without time zone" | "time" | "timetz" => Scalar::Time,
        "json" | "jsonb" => Scalar::Json,
        _ => Scalar::Opaque,
    };
    (s, false)
}

pub const SCALARS: [(&str, &str); 14] = [
    ("Int", "A whole number from -2^31 to 2^31 - 1."),
    ("Float", "A double-precision number."),
    ("String", "UTF-8 text."),
    ("Boolean", "true or false."),
    ("ID", "A unique identifier, as a string."),
    ("BigInt", "An integer that may not fit 32 bits, as a string."),
    ("BigFloat", "An arbitrary-precision number, as a string."),
    ("Cursor", "A position in a collection, opaque."),
    ("Date", "A date, as an ISO 8601 string."),
    ("Datetime", "A point in time, as an ISO 8601 string."),
    ("JSON", "A JSON value, as its text."),
    ("Opaque", "A value of a type GraphQL has no scalar for, as JSON."),
    ("Time", "A time of day, as an ISO 8601 string."),
    ("UUID", "A universally unique identifier, as a string."),
];

/// The scalars filters exist for, and their operators.
fn filter_ops(scalar: &str) -> Vec<&'static str> {
    match scalar {
        "String" => vec!["eq", "gt", "gte", "ilike", "in", "iregex", "is", "like", "lt", "lte", "neq", "regex", "startsWith"],
        "Boolean" => vec!["eq", "is"],
        "UUID" | "ID" => vec!["eq", "in", "is", "neq"],
        "Opaque" => vec!["eq", "is"],
        _ => vec!["eq", "gt", "gte", "in", "is", "lt", "lte", "neq"],
    }
}

#[derive(Debug)]
pub struct Model {
    pub types: BTreeMap<String, TypeDef>,
    pub mutation: bool,
    pub tables: Vec<Table>,
    pub funcs: Vec<Func>,
    /// Rows a page gives without `first` or `last`, and the most it gives.
    pub page: u64,
}

impl Model {
    pub fn ty(&self, name: &str) -> Option<&TypeDef> {
        self.types.get(name)
    }

    /// The table a type is the row of (`Meta::Table`).
    pub fn table_of_type(&self, name: &str) -> Option<usize> {
        match self.types.get(name)?.meta {
            Meta::Table(i) => Some(i),
            _ => None,
        }
    }

    /// Makes the model `role` sees. `max_rows` caps every page.
    pub fn build(s: &Schema, x: &Extras, role: &str, max_rows: u64) -> Model {
        let mut b = Builder { m: Model { types: BTreeMap::new(), mutation: false, tables: vec![], funcs: vec![], page: 30 }, used: HashSet::new() };
        b.build(s, x, role, max_rows);
        b.m
    }
}

struct Builder {
    m: Model,
    /// Type names taken.
    used: HashSet<String>,
}

impl Builder {
    fn add(&mut self, t: TypeDef) {
        self.used.insert(t.name.clone());
        self.m.types.insert(t.name.clone(), t);
    }

    fn build(&mut self, s: &Schema, x: &Extras, role: &str, max_rows: u64) {
        let opts = |schema: &str| directive(x.schema_comments.get(schema)).0;
        let first_schema = s.tables.keys().next().map(|k| k.0.clone());
        if let Some(fs) = &first_schema {
            if let Some(n) = opts(fs)["max_rows"].as_u64().filter(|n| *n > 0) {
                self.m.page = n;
            }
        }
        self.m.page = self.m.page.min(max_rows).max(1);
        for t in ["Query", "Mutation", "PageInfo", "Node", "FilterIs", "OrderByDirection"] {
            self.used.insert(t.into());
        }
        for (n, _) in SCALARS {
            self.used.insert(n.into());
        }
        // enums: their type names, once
        let mut enum_names: HashMap<String, String> = HashMap::new();
        for (name, labels) in &x.enums {
            let inflect = s.tables.keys().any(|k| opts(&k.0)["inflect_names"] == true);
            let gname = if inflect { pascal(name) } else { name.clone() };
            if !valid(&gname) || self.used.contains(&gname) || !labels.iter().all(|l| valid(l)) {
                continue;
            }
            let mut t = TypeDef::new(&gname, Kind::Enum, Meta::Plain);
            t.enum_values = labels.clone();
            self.add(t);
            enum_names.insert(name.clone(), gname);
        }

        // tables
        for ((schema, name), t) in &s.tables {
            let g = x.tables.get(&(role.to_string(), schema.clone(), name.clone())).copied().unwrap_or_default();
            if !(g.select || g.insert || g.update || g.delete) {
                continue;
            }
            let inflect = opts(schema)["inflect_names"] == true;
            let (dir, _) = directive(x.table_comments.get(&(schema.clone(), name.clone())));
            let mut tname = dir["name"].as_str().map(String::from).unwrap_or_else(|| if inflect { pascal(name) } else { name.clone() });
            if self.used.contains(&tname) && first_schema.as_deref() != Some(schema) {
                tname = if inflect { pascal(&format!("{schema}_{name}")) } else { format!("{schema}_{name}") };
            }
            if !valid(&tname) || self.used.contains(&tname) {
                tracing::warn!("graphql: {schema}.{name} is left out: its type name {tname:?} is not a valid name or is taken");
                continue;
            }
            for suffix in ["Connection", "Edge", "Filter", "OrderBy", "InsertInput", "UpdateInput", "InsertResponse", "UpdateResponse", "DeleteResponse"] {
                self.used.insert(format!("{tname}{suffix}"));
            }
            self.used.insert(tname.clone());
            let mut cols = vec![];
            for c in &t.columns {
                let (cdir, cdesc) = directive(x.column_comments.get(&(schema.clone(), name.clone(), c.name.clone())));
                let field = cdir["name"].as_str().map(String::from).unwrap_or_else(|| if inflect { camel(&c.name) } else { c.name.clone() });
                if !valid(&field) || field == "nodeId" || cols.iter().any(|x: &Col| x.field == field) {
                    continue;
                }
                let (scalar, list) = scalar_of(&c.ty, &enum_names);
                cols.push(Col {
                    name: c.name.clone(),
                    field,
                    sql_ty: c.ty.clone(),
                    scalar,
                    list,
                    nullable: c.nullable,
                    has_default: c.has_default,
                    description: cdesc,
                });
            }
            let mut pk_names: Vec<String> = t.pk.clone();
            if pk_names.is_empty() {
                if let Some(a) = dir["primary_key_columns"].as_array() {
                    pk_names = a.iter().filter_map(|v| v.as_str().map(String::from)).collect();
                }
            }
            let pk: Vec<usize> = pk_names.iter().filter_map(|p| cols.iter().position(|c| c.name == *p)).collect();
            let pk = if pk.len() == pk_names.len() { pk } else { vec![] };
            let view = t.view;
            self.m.tables.push(Table {
                schema: schema.clone(),
                name: name.clone(),
                view,
                type_name: tname,
                inflect,
                cols,
                pk,
                select: g.select,
                insert: g.insert && !view,
                update: g.update && !view,
                delete: g.delete && !view,
            });
        }

        // functions: not overloaded, every argument named and typed
        for ((schema, name), fs) in &s.functions {
            if fs.len() != 1 || !x.functions.get(&(role.to_string(), schema.clone(), name.clone())).copied().unwrap_or(false) {
                continue;
            }
            let f = &fs[0];
            // the declared result says whether it is a set, where the catalog read it (the engine's proretset is wrong)
            let set = f.set && x.function_sets.get(&(schema.clone(), name.clone())).copied().unwrap_or(true);
            let inflect = opts(schema)["inflect_names"] == true;
            let (dir, _) = directive(x.function_comments.get(&(schema.clone(), name.clone())));
            let field = dir["name"].as_str().map(String::from).unwrap_or_else(|| if inflect { camel(name) } else { name.clone() });
            if !valid(&field) {
                continue;
            }
            let mut args = vec![];
            let mut ok = true;
            for a in &f.args {
                let (Some(ty), false) = (&a.ty, a.name.is_empty()) else {
                    ok = false;
                    break;
                };
                let (scalar, list) = scalar_of(ty, &enum_names);
                let afield = if inflect { camel(&a.name) } else { a.name.clone() };
                if !valid(&afield) {
                    ok = false;
                    break;
                }
                args.push(FnArg { name: a.name.clone(), field: afield, sql_ty: ty.clone(), scalar, list, has_default: a.has_default });
            }
            if !ok {
                continue;
            }
            let table_ix = |ts: &str, tn: &str| self.m.tables.iter().position(|t| t.schema == ts && t.name == tn && t.select);
            let ret = match &f.returns {
                Returns::Void => FnRet::Void,
                Returns::Scalar(t) => {
                    let (scalar, list) = scalar_of(t, &enum_names);
                    FnRet::Scalar { scalar, list, set }
                }
                Returns::Table(ts, tn) => match table_ix(ts, tn) {
                    Some(i) if set => FnRet::Rows(i),
                    Some(i) => FnRet::Row(i),
                    None => continue,
                },
                Returns::Columns(_) => continue,
            };
            self.m.funcs.push(Func { schema: schema.clone(), name: name.clone(), field, args, ret, mutation: !f.read_only });
        }

        self.standard();
        let descs: Vec<Option<String>> = self
            .m
            .tables
            .iter()
            .map(|t| directive(x.table_comments.get(&(t.schema.clone(), t.name.clone()))).1)
            .collect();
        for i in 0..self.m.tables.len() {
            self.table_types(s, i, inflect_of(&opts(&self.m.tables[i].schema)), descs[i].clone());
        }
        self.roots();
    }

    /// The types every schema has: scalars, filters, `PageInfo`, `Node`, `FilterIs`, `OrderByDirection`.
    fn standard(&mut self) {
        for (n, d) in SCALARS {
            self.add(TypeDef::new(n, Kind::Scalar, Meta::Plain).described(d));
        }
        let mut is = TypeDef::new("FilterIs", Kind::Enum, Meta::Plain);
        is.enum_values = vec!["NULL".into(), "NOT_NULL".into()];
        self.add(is);
        let mut dir = TypeDef::new("OrderByDirection", Kind::Enum, Meta::Plain).described("Ascending or descending, and where nulls go.");
        dir.enum_values = vec!["AscNullsFirst".into(), "AscNullsLast".into(), "DescNullsFirst".into(), "DescNullsLast".into()];
        self.add(dir);
        let mut scalar_names: Vec<String> =
            SCALARS.iter().filter(|(n, _)| !matches!(*n, "JSON" | "Cursor")).map(|(n, _)| n.to_string()).collect();
        let enums: Vec<String> = self.m.types.values().filter(|t| t.kind == Kind::Enum && t.name != "FilterIs" && t.name != "OrderByDirection").map(|t| t.name.clone()).collect();
        scalar_names.extend(enums.iter().cloned());
        for n in &scalar_names {
            let ops = if enums.contains(n) { vec!["eq", "in", "is", "neq"] } else { filter_ops(n) };
            let mut f = TypeDef::new(&format!("{n}Filter"), Kind::InputObject, Meta::Plain)
                .described(&format!("Compares a {n} with each operator given; all must hold."));
            for op in ops {
                let ty = match op {
                    "in" => TypeRef::named(n).nn().list(),
                    "is" => TypeRef::named("FilterIs"),
                    "like" | "ilike" | "regex" | "iregex" | "startsWith" => TypeRef::named("String"),
                    _ => TypeRef::named(n),
                };
                f.inputs.push(InputDef::new(op, ty));
            }
            self.add(f);
            if n == "ID" || n == "Opaque" {
                continue;
            }
            let mut l = TypeDef::new(&format!("{n}ListFilter"), Kind::InputObject, Meta::Plain)
                .described(&format!("Compares a list of {n}."));
            for op in ["containedBy", "contains", "eq", "is", "overlaps"] {
                let ty = if op == "is" { TypeRef::named("FilterIs") } else { TypeRef::named(n).nn().list() };
                l.inputs.push(InputDef::new(op, ty));
            }
            self.add(l);
        }
        let mut p = TypeDef::new("PageInfo", Kind::Object, Meta::PageInfo);
        p.fields = vec![
            FieldDef::plain("endCursor", TypeRef::named("String")),
            FieldDef::plain("hasNextPage", TypeRef::named("Boolean").nn()),
            FieldDef::plain("hasPreviousPage", TypeRef::named("Boolean").nn()),
            FieldDef::plain("startCursor", TypeRef::named("String")),
        ];
        self.add(p);
        let mut node = TypeDef::new("Node", Kind::Interface, Meta::Plain).described("A row that can be fetched again by its nodeId.");
        node.fields = vec![FieldDef {
            description: Some("Identifies the row: its table and primary key, encoded.".into()),
            ..FieldDef::plain("nodeId", TypeRef::named("ID").nn())
        }];
        node.possible = self.m.tables.iter().filter(|t| t.node() && t.select).map(|t| t.type_name.clone()).collect();
        self.add(node);
    }

    /// Paging, filter and order arguments of a collection of table `i`.
    fn collection_args(&self, i: usize) -> Vec<InputDef> {
        let t = &self.m.tables[i];
        let tn = &t.type_name;
        let mut a = vec![
            InputDef { description: Some("At most this many rows, from the start.".into()), ..InputDef::new("first", TypeRef::named("Int")) },
            InputDef { description: Some("At most this many rows, from the end.".into()), ..InputDef::new("last", TypeRef::named("Int")) },
            InputDef { description: Some("Rows before this cursor.".into()), ..InputDef::new("before", TypeRef::named("Cursor")) },
            InputDef { description: Some("Rows after this cursor.".into()), ..InputDef::new("after", TypeRef::named("Cursor")) },
            InputDef { description: Some("Skip this many rows.".into()), ..InputDef::new("offset", TypeRef::named("Int")) },
            InputDef { description: Some("Only rows these conditions hold for.".into()), ..InputDef::new("filter", TypeRef::named(&format!("{tn}Filter"))) },
        ];
        if t.cols.iter().any(|c| c.scalar.orderable() && !c.list) {
            a.push(InputDef {
                description: Some("The order of the rows.".into()),
                ..InputDef::new("orderBy", TypeRef::named(&format!("{tn}OrderBy")).nn().list())
            });
        }
        a
    }

    fn table_types(&mut self, s: &Schema, i: usize, inflect: bool, desc: Option<String>) {
        let t = self.m.tables[i].clone();
        let tn = t.type_name.clone();
        let mut obj = TypeDef::new(&tn, Kind::Object, Meta::Table(i));
        obj.description = desc;
        if t.node() {
            obj.interfaces.push("Node".into());
            obj.fields.push(FieldDef { res: Res::NodeId, ..FieldDef::plain("nodeId", TypeRef::named("ID").nn()) });
        }
        for (ci, c) in t.cols.iter().enumerate() {
            let base = TypeRef::named(c.scalar.name());
            let ty = if c.list { base.list() } else { base };
            let ty = if c.nullable { ty } else { ty.nn() };
            obj.fields.push(FieldDef { name: c.field.clone(), description: c.description.clone(), args: vec![], ty, res: Res::Column(ci) });
        }
        // relationships, from foreign keys between tables this role may select
        if t.select {
            for fk in &s.fks {
                // this table references another: one row (when it is the referencing side)
                if fk.schema == t.schema && fk.table == t.name {
                    let Some(oi) = self.m.tables.iter().position(|o| o.schema == fk.ref_schema && o.name == fk.ref_table && o.select) else { continue };
                    let Some(local) = t.col_by_name(&fk.column) else { continue };
                    let base = fk.column.strip_suffix("_id").filter(|b| !b.is_empty()).map(String::from).unwrap_or_else(|| fk.ref_table.clone());
                    let mut name = if inflect { camel(&base) } else { base };
                    if obj.field(&name).is_some() {
                        name = if inflect { camel(&format!("{}_by_{}", fk.ref_table, fk.column)) } else { format!("{}By_{}", fk.ref_table, fk.column) };
                    }
                    if !valid(&name) || obj.field(&name).is_some() {
                        continue;
                    }
                    let ty = TypeRef::named(&self.m.tables[oi].type_name);
                    let ty = if local.nullable { ty } else { ty.nn() };
                    obj.fields.push(FieldDef {
                        name,
                        description: None,
                        args: vec![],
                        ty,
                        res: Res::ToOne { table: oi, their: fk.ref_column.clone(), ours: fk.column.clone() },
                    });
                }
                // another table references this one: its rows, or one row when its key column is its whole primary key
                if fk.ref_schema == t.schema && fk.ref_table == t.name {
                    let Some(oi) = self.m.tables.iter().position(|o| o.schema == fk.schema && o.name == fk.table && o.select) else { continue };
                    let o = self.m.tables[oi].clone();
                    let one = o.pk.len() == 1 && o.cols[o.pk[0]].name == fk.column;
                    if one {
                        let mut name = if inflect { camel(&o.name) } else { o.name.clone() };
                        if obj.field(&name).is_some() {
                            name = if inflect { camel(&format!("{}_by_{}", o.name, fk.column)) } else { format!("{}By_{}", o.name, fk.column) };
                        }
                        if !valid(&name) || obj.field(&name).is_some() {
                            continue;
                        }
                        obj.fields.push(FieldDef {
                            name,
                            description: None,
                            args: vec![],
                            ty: TypeRef::named(&o.type_name),
                            res: Res::ToOne { table: oi, their: fk.column.clone(), ours: fk.ref_column.clone() },
                        });
                    } else {
                        let coll = if o.inflect { lower_first(&o.type_name) } else { o.type_name.clone() };
                        let mut name = format!("{coll}Collection");
                        if obj.field(&name).is_some() {
                            name = format!("{name}By{}", if inflect { pascal(&fk.column) } else { format!("_{}", fk.column) });
                        }
                        if !valid(&name) || obj.field(&name).is_some() {
                            continue;
                        }
                        obj.fields.push(FieldDef {
                            name,
                            description: None,
                            args: self.collection_args(oi),
                            ty: TypeRef::named(&format!("{}Connection", o.type_name)),
                            res: Res::ToMany { table: oi, their: fk.column.clone(), ours: fk.ref_column.clone() },
                        });
                    }
                }
            }
        }
        self.add(obj);

        // connection and edge
        let mut conn = TypeDef::new(&format!("{tn}Connection"), Kind::Object, Meta::Connection(i));
        conn.fields = vec![
            FieldDef::plain("edges", TypeRef::named(&format!("{tn}Edge")).nn().list().nn()),
            FieldDef::plain("pageInfo", TypeRef::named("PageInfo").nn()),
            FieldDef { description: Some("How many rows the filter matches in all.".into()), ..FieldDef::plain("totalCount", TypeRef::named("Int").nn()) },
        ];
        self.add(conn);
        let mut edge = TypeDef::new(&format!("{tn}Edge"), Kind::Object, Meta::Edge(i));
        edge.fields = vec![FieldDef::plain("cursor", TypeRef::named("String").nn()), FieldDef::plain("node", TypeRef::named(&tn).nn())];
        self.add(edge);

        // filter and order
        let mut f = TypeDef::new(&format!("{tn}Filter"), Kind::InputObject, Meta::Plain)
            .described("Conditions on the rows; all given must hold.");
        for c in &t.cols {
            if let Some(ft) = c.scalar.filter(c.list) {
                if self.m.types.contains_key(&ft) {
                    f.inputs.push(InputDef::new(&c.field, TypeRef::named(&ft)));
                }
            }
        }
        if t.node() {
            f.inputs.push(InputDef::new("nodeId", TypeRef::named("IDFilter")));
        }
        let me = TypeRef::named(&format!("{tn}Filter"));
        f.inputs.push(InputDef { description: Some("Every one of these holds.".into()), ..InputDef::new("and", me.clone().nn().list()) });
        f.inputs.push(InputDef { description: Some("At least one of these holds.".into()), ..InputDef::new("or", me.clone().nn().list()) });
        f.inputs.push(InputDef { description: Some("This does not hold.".into()), ..InputDef::new("not", me) });
        self.add(f);
        let orderable: Vec<&Col> = t.cols.iter().filter(|c| c.scalar.orderable() && !c.list).collect();
        if !orderable.is_empty() {
            let mut o = TypeDef::new(&format!("{tn}OrderBy"), Kind::InputObject, Meta::Plain);
            for c in orderable {
                o.inputs.push(InputDef::new(&c.field, TypeRef::named("OrderByDirection")));
            }
            self.add(o);
        }

        // writes
        if t.insert {
            let mut ins = TypeDef::new(&format!("{tn}InsertInput"), Kind::InputObject, Meta::Plain);
            for c in &t.cols {
                ins.inputs.push(InputDef::new(&c.field, col_input(c)));
            }
            self.add(ins);
        }
        if t.update {
            let mut up = TypeDef::new(&format!("{tn}UpdateInput"), Kind::InputObject, Meta::Plain);
            for c in &t.cols {
                up.inputs.push(InputDef::new(&c.field, col_input(c)));
            }
            self.add(up);
        }
        for (what, on) in [("Insert", t.insert), ("Update", t.update), ("Delete", t.delete)] {
            if !on {
                continue;
            }
            let mut r = TypeDef::new(&format!("{tn}{what}Response"), Kind::Object, Meta::Response(i));
            r.fields = vec![
                FieldDef { description: Some("How many rows were changed.".into()), ..FieldDef::plain("affectedCount", TypeRef::named("Int").nn()) },
                FieldDef { description: Some("The changed rows.".into()), ..FieldDef::plain("records", TypeRef::named(&tn).nn().list().nn()) },
            ];
            self.add(r);
        }
    }

    fn roots(&mut self) {
        let mut q = TypeDef::new("Query", Kind::Object, Meta::Query).described("The entry points for reading.");
        let mut m = TypeDef::new("Mutation", Kind::Object, Meta::Mutation).described("The entry points for writing.");
        q.fields.push(FieldDef {
            name: "node".into(),
            description: Some("A row by its nodeId.".into()),
            args: vec![InputDef::new("nodeId", TypeRef::named("ID").nn())],
            ty: TypeRef::named("Node"),
            res: Res::Node,
        });
        for i in 0..self.m.tables.len() {
            let t = self.m.tables[i].clone();
            let tn = &t.type_name;
            let coll = if t.inflect { lower_first(tn) } else { tn.clone() };
            if t.select {
                q.fields.push(FieldDef {
                    name: format!("{coll}Collection"),
                    description: Some(format!("The rows of {}.{}.", t.schema, t.name)),
                    args: self.collection_args(i),
                    ty: TypeRef::named(&format!("{tn}Connection")),
                    res: Res::Collection(i),
                });
            }
            let filter = TypeRef::named(&format!("{tn}Filter"));
            let at_most = || InputDef {
                description: Some("Fail, changing nothing, if more rows than this would change.".into()),
                default: Some((json!(1), "1".into())),
                ..InputDef::new("atMost", TypeRef::named("Int").nn())
            };
            if t.insert {
                m.fields.push(FieldDef {
                    name: format!("insertInto{tn}Collection"),
                    description: Some(format!("Adds rows to {}.{}.", t.schema, t.name)),
                    args: vec![InputDef::new("objects", TypeRef::named(&format!("{tn}InsertInput")).nn().list().nn())],
                    ty: TypeRef::named(&format!("{tn}InsertResponse")),
                    res: Res::Insert(i),
                });
            }
            if t.update {
                m.fields.push(FieldDef {
                    name: format!("update{tn}Collection"),
                    description: Some(format!("Changes the rows of {}.{} the filter matches.", t.schema, t.name)),
                    args: vec![InputDef::new("set", TypeRef::named(&format!("{tn}UpdateInput")).nn()), InputDef::new("filter", filter.clone()), at_most()],
                    ty: TypeRef::named(&format!("{tn}UpdateResponse")).nn(),
                    res: Res::Update(i),
                });
            }
            if t.delete {
                m.fields.push(FieldDef {
                    name: format!("deleteFrom{tn}Collection"),
                    description: Some(format!("Deletes the rows of {}.{} the filter matches.", t.schema, t.name)),
                    args: vec![InputDef::new("filter", filter), at_most()],
                    ty: TypeRef::named(&format!("{tn}DeleteResponse")).nn(),
                    res: Res::Delete(i),
                });
            }
        }
        for fi in 0..self.m.funcs.len() {
            let f = self.m.funcs[fi].clone();
            let mut args: Vec<InputDef> = f
                .args
                .iter()
                .map(|a| {
                    let base = TypeRef::named(a.scalar.name());
                    let ty = if a.list { base.list() } else { base };
                    InputDef::new(&a.field, if a.has_default { ty } else { ty.nn() })
                })
                .collect();
            let ty = match &f.ret {
                FnRet::Void => TypeRef::named("Opaque"),
                FnRet::Scalar { scalar, list, set } => {
                    let base = TypeRef::named(scalar.name());
                    let base = if *list { base.list() } else { base };
                    if *set { base.list() } else { base }
                }
                FnRet::Row(t) => TypeRef::named(&self.m.tables[*t].type_name),
                FnRet::Rows(t) => {
                    args.extend(self.collection_args(*t));
                    TypeRef::named(&format!("{}Connection", self.m.tables[*t].type_name))
                }
            };
            // a name an argument and the paging arguments both use: the function stays out
            let mut seen = HashSet::new();
            if !args.iter().all(|a| seen.insert(a.name.clone())) {
                continue;
            }
            let fd = FieldDef { name: f.field.clone(), description: Some(format!("Calls {}.{}.", f.schema, f.name)), args, ty, res: Res::Function(fi) };
            let root = if f.mutation { &mut m } else { &mut q };
            if root.field(&fd.name).is_none() {
                root.fields.push(fd);
            }
        }
        self.m.mutation = !m.fields.is_empty();
        self.add(q);
        if self.m.mutation {
            self.add(m);
        }
        for t in crate::introspect::types() {
            self.add(t);
        }
    }
}

fn inflect_of(opts: &Value) -> bool {
    opts["inflect_names"] == true
}

/// A column's input type: never non-null (a write may leave it out).
fn col_input(c: &Col) -> TypeRef {
    let base = TypeRef::named(c.scalar.name());
    if c.list { base.list() } else { base }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use fb_rest::schema::{Column, Fk, Table as RTable};

    pub fn schema() -> (Schema, Extras) {
        let col = |n: &str, ty: &str, nullable: bool| Column { name: n.into(), ty: ty.into(), nullable, has_default: false, generated: false };
        let mut s = Schema::default();
        s.tables.insert(
            ("public".into(), "blog".into()),
            RTable {
                schema: "public".into(),
                name: "blog".into(),
                view: false,
                columns: vec![col("id", "bigint", false), col("name", "text", false), col("mood", "\"mood\"", true), col("data", "jsonb", true), col("created_at", "timestamp with time zone", true)],
                pk: vec!["id".into()],
            },
        );
        s.tables.insert(
            ("public".into(), "blog_post".into()),
            RTable {
                schema: "public".into(),
                name: "blog_post".into(),
                view: false,
                columns: vec![col("id", "integer", false), col("blog_id", "bigint", false), col("title", "text", true), col("tags", "text[]", true)],
                pk: vec!["id".into()],
            },
        );
        s.tables.insert(
            ("public".into(), "secrets".into()),
            RTable { schema: "public".into(), name: "secrets".into(), view: false, columns: vec![col("id", "integer", false)], pk: vec!["id".into()] },
        );
        s.fks.push(Fk {
            name: "blog_post_blog_id_fkey".into(),
            schema: "public".into(),
            table: "blog_post".into(),
            column: "blog_id".into(),
            ref_schema: "public".into(),
            ref_table: "blog".into(),
            ref_column: "id".into(),
        });
        s.functions.insert(
            ("public".into(), "add".into()),
            vec![rs::Function {
                schema: "public".into(),
                name: "add".into(),
                args: vec![rs::Arg { name: "a".into(), ty: Some("integer".into()), has_default: false }],
                returns: Returns::Scalar("integer".into()),
                set: false,
                read_only: true,
            }],
        );
        s.functions.insert(
            ("public".into(), "bump".into()),
            vec![rs::Function { schema: "public".into(), name: "bump".into(), args: vec![], returns: Returns::Table("public".into(), "blog".into()), set: true, read_only: false }],
        );
        let mut x = Extras::default();
        x.enums.insert("mood".into(), vec!["sad".into(), "happy".into()]);
        x.schema_comments.insert("public".into(), "@graphql({\"inflect_names\": true})".into());
        x.table_comments.insert(("public".into(), "blog".into()), "Blogs. @graphql({\"name\": \"Blog\"})".into());
        let all = Grants { select: true, insert: true, update: true, delete: true };
        // anon may only read: no Mutation for it, as pg_graphql leaves the type out when nothing is writable
        let read = Grants { select: true, ..Grants::default() };
        for r in ROLES {
            x.tables.insert((r.into(), "public".into(), "blog".into()), if r == "anon" { read } else { all });
            x.tables.insert((r.into(), "public".into(), "blog_post".into()), if r == "anon" { read } else { all });
            x.tables.insert((r.into(), "public".into(), "secrets".into()), if r == "service_role" { all } else { Grants::default() });
            x.functions.insert((r.into(), "public".into(), "add".into()), true);
            x.functions.insert((r.into(), "public".into(), "bump".into()), r != "anon");
        }
        (s, x)
    }

    #[test]
    fn names_follow_pg_graphql() {
        let (s, x) = schema();
        let m = Model::build(&s, &x, "authenticated", 1000);
        let q = m.ty("Query").unwrap();
        let names: Vec<&str> = q.fields.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"blogCollection") && names.contains(&"blogPostCollection") && names.contains(&"node") && names.contains(&"add"), "{names:?}");
        assert!(!names.contains(&"secretsCollection"), "not granted");
        let mu: Vec<&str> = m.ty("Mutation").unwrap().fields.iter().map(|f| f.name.as_str()).collect();
        assert!(mu.contains(&"insertIntoBlogPostCollection") && mu.contains(&"updateBlogCollection") && mu.contains(&"deleteFromBlogCollection") && mu.contains(&"bump"), "{mu:?}");
        let blog = m.ty("Blog").unwrap();
        assert_eq!(blog.description.as_deref(), Some("Blogs."));
        assert_eq!(blog.field("createdAt").unwrap().ty.to_string(), "Datetime");
        assert_eq!(blog.field("id").unwrap().ty.to_string(), "BigInt!");
        assert_eq!(blog.field("mood").unwrap().ty.to_string(), "Mood");
        assert_eq!(blog.field("data").unwrap().ty.to_string(), "JSON");
        assert_eq!(blog.field("blogPostCollection").unwrap().ty.to_string(), "BlogPostConnection");
        let post = m.ty("BlogPost").unwrap();
        assert_eq!(post.field("blog").unwrap().ty.to_string(), "Blog!");
        assert_eq!(post.field("tags").unwrap().ty.to_string(), "[String]");
        assert_eq!(post.interfaces, ["Node"]);
        let f = m.ty("BlogFilter").unwrap();
        assert!(f.input("mood").is_some() && f.input("data").is_none() && f.input("nodeId").is_some() && f.input("or").is_some());
        assert!(m.ty("MoodFilter").is_some() && m.ty("StringListFilter").is_some());
        let order = m.ty("BlogOrderBy").unwrap();
        assert!(order.input("data").is_none() && order.input("createdAt").is_some());
        let up = q.field("blogCollection").unwrap();
        assert_eq!(up.args.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["first", "last", "before", "after", "offset", "filter", "orderBy"]);
        let update = m.ty("Mutation").unwrap().field("updateBlogCollection").unwrap();
        assert_eq!(update.args[2].default.as_ref().map(|d| d.1.as_str()), Some("1"));

        let anon = Model::build(&s, &x, "anon", 1000);
        assert!(anon.ty("Mutation").is_none(), "anon may only select");
        assert!(anon.ty("BlogPostInsertInput").is_none());
        // a function whose declared result is one row (no SETOF) answers one row, whatever proretset said
        let mut one = x.clone();
        one.function_sets.insert(("public".into(), "bump".into()), false);
        let m1 = Model::build(&s, &one, "authenticated", 1000);
        assert_eq!(m1.ty("Mutation").unwrap().field("bump").unwrap().ty.to_string(), "Blog");
        assert_eq!(m.ty("Mutation").unwrap().field("bump").unwrap().ty.to_string(), "BlogConnection");
        let svc = Model::build(&s, &x, "service_role", 1000);
        assert!(svc.ty("Query").unwrap().field("secretsCollection").is_some(), "no inflection beyond the name: {:?}", svc.ty("Query").unwrap().fields.iter().map(|f| &f.name).collect::<Vec<_>>());
    }

    #[test]
    fn directives_and_inflection() {
        let (d, desc) = directive(Some(&"Hello @graphql({\"name\": \"X\", \"a\": [1]}) there".to_string()));
        assert_eq!(d["name"], "X");
        assert_eq!(desc.as_deref(), Some("Hello  there"));
        assert_eq!(directive(Some(&"plain".to_string())).1.as_deref(), Some("plain"));
        assert_eq!(pascal("blog_post"), "BlogPost");
        assert_eq!(camel("created_at"), "createdAt");
        assert!(valid("a_1") && !valid("1a") && !valid("my table") && !valid("__x"));
        let e = HashMap::new();
        assert_eq!(scalar_of("character varying", &e), (Scalar::String, false));
        assert_eq!(scalar_of("int4[]", &e), (Scalar::Int, true));
        assert_eq!(scalar_of("numeric", &e), (Scalar::BigFloat, false));
        assert_eq!(scalar_of("point", &e), (Scalar::Opaque, false));
    }

    #[test]
    fn without_inflection_names_stay() {
        let (s, mut x) = schema();
        x.schema_comments.clear();
        x.table_comments.clear();
        let m = Model::build(&s, &x, "service_role", 1000);
        let q = m.ty("Query").unwrap();
        assert!(q.field("blog_postCollection").is_some() && q.field("blogCollection").is_some());
        assert!(m.ty("Mutation").unwrap().field("insertIntoblog_postCollection").is_some());
        assert!(m.ty("blog").unwrap().field("created_at").is_some());
        assert!(m.ty("blog").unwrap().field("blog_postCollection").is_some());
        assert_eq!(m.ty("mood").unwrap().enum_values, ["sad", "happy"]);
    }
}
