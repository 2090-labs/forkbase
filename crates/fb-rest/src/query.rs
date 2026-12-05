//! The query string, read the way PostgREST reads it (so supabase-js and plain curl work):
//!
//! - `select=id,title,writer:author,tags(name)`: columns, `alias:column`, `*`, and embedded tables to any depth
//!   (`rel(...)`, `alias:rel(...)`, `author(name,org(name,country(name)))`), through a many-to-many junction table,
//!   told apart with `rel!fk_name(...)` or `rel!column(...)` (or the junction's name), joined with `rel!inner(...)`
//!   (only parents that have a match) or `rel!left(...)`, and spread into the parent with `...rel(cols)`;
//! - `column=op.value` filters, `not.` before the operator to negate: `eq neq gt gte lt lte like ilike` (`*` is
//!   the wildcard), `is` (`null`, `true`, `false`, `unknown`), `in.(a,b,"c,d")`, `cs` and `cd` (contains, contained);
//! - `or=(a.eq.1,b.gt.2)` and `and=(...)`, which nest: `or=(a.eq.1,and(b.gt.2,c.is.null))`;
//! - `order=col.desc.nullslast,col2,author(name).desc`, `limit`, `offset`, `on_conflict=cols`, `columns=cols`;
//! - the same for an embedded table, named by its path: `author.name=eq.x`, `author.org.country=eq.NL`,
//!   `author.or=(...)`, `author.order=name.desc`, `author.limit=2`, `author.offset=2`; and `author=is.null` /
//!   `author=not.is.null` for parents without / with one.

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Star,
    Col { name: String, alias: Option<String> },
    Embed {
        rel: String,
        /// The foreign key (its name or column), or the junction table, that picks one relationship of several.
        hint: Option<String>,
        alias: Option<String>,
        items: Vec<Item>,
        /// `!inner`: only parents with a matching row.
        inner: bool,
        /// `...rel(cols)`: its columns go into the parent's object.
        spread: bool,
    },
}

impl Item {
    /// The name an embed is reached by in the query string: its alias, else its table.
    pub fn embed_name(&self) -> Option<&str> {
        match self {
            Item::Embed { rel, alias, .. } => Some(alias.as_deref().unwrap_or(rel)),
            _ => None,
        }
    }
}

/// The deepest embeds go: deep enough for any schema, shallow enough that a query can't be made huge.
pub const MAX_DEPTH: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Eq,
    Neq,
    Gt,
    Gte,
    Lt,
    Lte,
    Like,
    Ilike,
    Is,
    In,
    Cs,
    Cd,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    One(String),
    List(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Cond {
    Leaf { col: String, op: Op, val: Val },
    And(Vec<Cond>),
    Or(Vec<Cond>),
    Not(Box<Cond>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Order {
    /// The to-one embeds the column is in (`author(name)`: `["author"]`); empty for the table's own column.
    pub path: Vec<String>,
    pub col: String,
    pub desc: bool,
    /// Some(true): nulls first; Some(false): nulls last; None: the database's default.
    pub nulls_first: Option<bool>,
}

/// Filters, order and paging of an embedded table's rows (`author.name=eq.x`, `author.order=...`, `author.limit=2`).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Sub {
    pub filters: Vec<Cond>,
    pub order: Vec<Order>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Query {
    pub select: Vec<Item>,
    /// By embed path (`author`, `author.org`).
    pub embeds: std::collections::BTreeMap<String, Sub>,
    /// Every filter, joined by `and`.
    pub filters: Vec<Cond>,
    pub order: Vec<Order>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub on_conflict: Option<Vec<String>>,
    pub columns: Option<Vec<String>>,
}

type R<T> = Result<T, String>;

/// Splits `s` at the commas outside parentheses and double quotes.
fn split_top(s: &str) -> R<Vec<String>> {
    let (mut out, mut cur, mut depth, mut quoted) = (vec![], String::new(), 0i32, false);
    for ch in s.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                cur.push(ch);
            }
            '(' if !quoted => {
                depth += 1;
                cur.push(ch);
            }
            ')' if !quoted => {
                depth -= 1;
                if depth < 0 {
                    return Err(format!("a ')' without its '(' in {s:?}"));
                }
                cur.push(ch);
            }
            ',' if !quoted && depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    if depth != 0 || quoted {
        return Err(format!("unbalanced parentheses or quotes in {s:?}"));
    }
    out.push(cur);
    Ok(out.into_iter().map(|x| x.trim().to_string()).collect())
}

fn name(s: &str) -> R<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 63 || s.chars().any(|c| c.is_control() || c == '"' || c == '(' || c == ')' || c == ',') {
        return Err(format!("{s:?} is not a column or table name"));
    }
    Ok(s.to_string())
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s[1..s.len() - 1].replace("\\\"", "\"").replace("\\\\", "\\")
    } else {
        s.to_string()
    }
}

pub fn parse_select(s: &str, depth: u8) -> R<Vec<Item>> {
    let mut items = vec![];
    for part in split_top(s)? {
        if part.is_empty() {
            continue;
        }
        let (spread, part) = match part.strip_prefix("...") {
            Some(r) => (true, r.trim().to_string()),
            None => (false, part),
        };
        let (alias, rest) = match part.split_once(':') {
            Some((a, r)) if !a.contains('(') && !r.starts_with(':') => (Some(name(a)?), r.trim()),
            _ => (None, part.as_str()),
        };
        // `...a:x(y)` and `a:...x(y)` alike: PostgREST refuses an alias on a spread
        if (spread || rest.starts_with("...")) && alias.is_some() {
            return Err(format!("{part:?}: a spread embed takes no alias (its columns take the parent's names)"));
        }
        if let Some(open) = rest.find('(') {
            if !rest.ends_with(')') {
                return Err(format!("{part:?}: an embedded table is rel(columns)"));
            }
            if depth + 1 >= MAX_DEPTH {
                return Err(format!("{part:?}: tables embed at most {} levels deep", MAX_DEPTH - 1));
            }
            let head = &rest[..open];
            let mut bits = head.split('!');
            let rel = name(bits.next().unwrap_or(""))?;
            let (mut hint, mut inner) = (None, false);
            for b in bits {
                match b.trim() {
                    "inner" => inner = true,
                    "left" => inner = false,
                    h if hint.is_none() => hint = Some(name(h)?),
                    h => return Err(format!("{part:?}: one hint per embed ({h:?} is a second)")),
                }
            }
            let inner_items = parse_select(&rest[open + 1..rest.len() - 1], depth + 1)?;
            let items_in = if inner_items.is_empty() { vec![Item::Star] } else { inner_items };
            items.push(Item::Embed { rel, hint, alias, items: items_in, inner, spread });
        } else if spread {
            return Err(format!("...{part}: only an embedded table spreads, as ...rel(columns)"));
        } else if rest == "*" {
            if alias.is_some() {
                return Err("* takes no alias".into());
            }
            items.push(Item::Star);
        } else {
            if rest.contains("->") || rest.contains("::") {
                return Err(format!("{part:?}: JSON paths and casts in select are not supported yet"));
            }
            items.push(Item::Col { name: name(rest)?, alias });
        }
    }
    Ok(items)
}

fn op_of(s: &str) -> R<Op> {
    Ok(match s {
        "eq" => Op::Eq,
        "neq" => Op::Neq,
        "gt" => Op::Gt,
        "gte" => Op::Gte,
        "lt" => Op::Lt,
        "lte" => Op::Lte,
        "like" => Op::Like,
        "ilike" => Op::Ilike,
        "is" => Op::Is,
        "in" => Op::In,
        "cs" => Op::Cs,
        "cd" => Op::Cd,
        o => return Err(format!("unknown operator {o:?}: use eq, neq, gt, gte, lt, lte, like, ilike, is, in, cs or cd")),
    })
}

/// `[not.]op.value` for column `col`.
fn leaf(col: &str, spec: &str) -> R<Cond> {
    let (negate, spec) = match spec.strip_prefix("not.") {
        Some(r) => (true, r),
        None => (false, spec),
    };
    let (op, v) = spec.split_once('.').ok_or_else(|| format!("{col}={spec}: write op.value, e.g. eq.5"))?;
    let op = op_of(op)?;
    let val = match op {
        Op::In => {
            let inner = v
                .strip_prefix('(')
                .and_then(|x| x.strip_suffix(')'))
                .ok_or_else(|| format!("{col}=in.{v}: write in.(a,b)"))?;
            if inner.trim().is_empty() { Val::List(vec![]) } else { Val::List(split_top(inner)?.iter().map(|x| unquote(x)).collect()) }
        }
        Op::Is => match v.to_ascii_lowercase().as_str() {
            "null" | "true" | "false" | "unknown" => Val::One(v.to_ascii_lowercase()),
            _ => return Err(format!("{col}=is.{v}: is takes null, true, false or unknown")),
        },
        Op::Like | Op::Ilike => Val::One(unquote(v).replace('*', "%")),
        _ => Val::One(unquote(v)),
    };
    let c = Cond::Leaf { col: name(col)?, op, val };
    Ok(if negate { Cond::Not(Box::new(c)) } else { c })
}

/// The inside of `or=(...)` / `and=(...)`: `a.eq.1,b.gt.2,and(c.eq.1,d.eq.2),not.or(...)`.
fn logic(inner: &str) -> R<Vec<Cond>> {
    let mut out = vec![];
    for part in split_top(inner)? {
        if part.is_empty() {
            continue;
        }
        let (negate, p) = match part.strip_prefix("not.") {
            Some(r) if r.starts_with("and(") || r.starts_with("or(") => (true, r),
            _ => (false, part.as_str()),
        };
        let c = if let Some(r) = p.strip_prefix("and(").and_then(|r| r.strip_suffix(')')) {
            Cond::And(logic(r)?)
        } else if let Some(r) = p.strip_prefix("or(").and_then(|r| r.strip_suffix(')')) {
            Cond::Or(logic(r)?)
        } else {
            let (col, spec) = p.split_once('.').ok_or_else(|| format!("{p:?}: write column.op.value"))?;
            leaf(col, spec)?
        };
        out.push(if negate { Cond::Not(Box::new(c)) } else { c });
    }
    Ok(out)
}

fn group(v: &str) -> R<&str> {
    v.strip_prefix('(').and_then(|x| x.strip_suffix(')')).ok_or_else(|| format!("{v:?}: write (a.eq.1,b.eq.2)"))
}

fn order(s: &str) -> R<Vec<Order>> {
    let mut out = vec![];
    for part in split_top(s)? {
        if part.is_empty() {
            continue;
        }
        // `author(org(name)).desc`: the column inside to-one embeds, then the direction
        let (target, dirs) = match part.rfind(')') {
            Some(i) => (&part[..=i], &part[i + 1..]),
            None => match part.find('.') {
                Some(i) => (&part[..i], &part[i..]),
                None => (part.as_str(), ""),
            },
        };
        let mut path = vec![];
        let mut col = target;
        while let Some(open) = col.find('(') {
            let close = col.strip_suffix(')').ok_or_else(|| format!("order {part:?}: write rel(column).desc"))?;
            path.push(name(&col[..open])?);
            col = &close[open + 1..];
        }
        let mut o = Order { path, col: name(col)?, desc: false, nulls_first: None };
        for b in dirs.split('.').filter(|b| !b.is_empty()) {
            match b {
                "asc" => o.desc = false,
                "desc" => o.desc = true,
                "nullsfirst" => o.nulls_first = Some(true),
                "nullslast" => o.nulls_first = Some(false),
                x => return Err(format!("order {part:?}: {x:?} is not asc, desc, nullsfirst or nullslast")),
            }
        }
        out.push(o);
    }
    Ok(out)
}

fn cols(s: &str) -> R<Vec<String>> {
    split_top(s)?.iter().filter(|x| !x.is_empty()).map(|x| name(x)).collect()
}

fn number(k: &str, v: &str) -> R<u64> {
    v.trim().parse().map_err(|_| format!("{k}={v}: a whole number"))
}

impl Query {
    pub fn parse(raw: Option<&str>) -> R<Query> {
        let mut q = Query::default();
        let mut select = None;
        for (k, v) in url::form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
            match k.as_ref() {
                "select" => select = Some(v.to_string()),
                "order" => q.order = order(&v)?,
                "limit" => q.limit = Some(number(&k, &v)?),
                "offset" => q.offset = Some(number(&k, &v)?),
                "on_conflict" => q.on_conflict = Some(cols(&v)?),
                "columns" => q.columns = Some(cols(&v)?),
                // the API key, for clients that can't send headers (it is read from there too)
                "apikey" => {}
                "or" => q.filters.push(Cond::Or(logic(group(&v)?)?)),
                "and" => q.filters.push(Cond::And(logic(group(&v)?)?)),
                "not.or" => q.filters.push(Cond::Not(Box::new(Cond::Or(logic(group(&v)?)?)))),
                "not.and" => q.filters.push(Cond::Not(Box::new(Cond::And(logic(group(&v)?)?)))),
                k if k.contains('.') => {
                    // `author.not.or`, `author.order`, ..., or a filter on an embedded column: `author.org.name`
                    let (path, what) = match k.strip_suffix(".not.or").or(k.strip_suffix(".not.and")) {
                        Some(p) => (p, &k[p.len() + 1..]),
                        None => k.rsplit_once('.').unwrap_or(("", k)),
                    };
                    if path.split('.').any(|p| name(p).is_err()) {
                        return Err(format!("{k}: write path.column, e.g. author.name=eq.x"));
                    }
                    let sub = q.embeds.entry(path.to_string()).or_default();
                    match what {
                        "order" => sub.order = order(&v)?,
                        "limit" => sub.limit = Some(number(k, &v)?),
                        "offset" => sub.offset = Some(number(k, &v)?),
                        "or" => sub.filters.push(Cond::Or(logic(group(&v)?)?)),
                        "and" => sub.filters.push(Cond::And(logic(group(&v)?)?)),
                        "not.or" => sub.filters.push(Cond::Not(Box::new(Cond::Or(logic(group(&v)?)?)))),
                        "not.and" => sub.filters.push(Cond::Not(Box::new(Cond::And(logic(group(&v)?)?)))),
                        col => sub.filters.push(leaf(col, &v)?),
                    }
                }
                k => q.filters.push(leaf(k, &v)?),
            }
        }
        q.select = match select {
            Some(s) => {
                let items = parse_select(&s, 0)?;
                if items.is_empty() { vec![Item::Star] } else { items }
            }
            None => vec![Item::Star],
        };
        Ok(q)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(n: &str) -> Item {
        Item::Col { name: n.into(), alias: None }
    }

    fn embed(rel: &str, hint: Option<&str>, alias: Option<&str>, items: Vec<Item>) -> Item {
        Item::Embed { rel: rel.into(), hint: hint.map(Into::into), alias: alias.map(Into::into), items, inner: false, spread: false }
    }

    #[test]
    fn select_lists() {
        assert_eq!(
            parse_select("id, w:title ,tags(name),author:users!writer(*)", 0).unwrap(),
            vec![
                col("id"),
                Item::Col { name: "title".into(), alias: Some("w".into()) },
                embed("tags", None, None, vec![col("name")]),
                embed("users", Some("writer"), Some("author"), vec![Item::Star]),
            ]
        );
        assert!(parse_select("a(b", 0).is_err());
        assert!(parse_select("data->x", 0).is_err());
        assert!(parse_select("...x", 0).is_err(), "only an embed spreads");
        assert!(parse_select("a:...x(y)", 0).is_err());
        assert!(parse_select("a!b!c(x)", 0).is_err(), "one hint");
        assert!(parse_select("a(b(c(d(e(f(g(h(i)))))))", 0).is_err(), "too deep");
    }

    #[test]
    fn embeds_nest_join_and_spread() {
        let items = parse_select("id,author!inner(name,org(name,country(name))),...editor!editor_id(name),tags!left(*)", 0).unwrap();
        assert_eq!(items.len(), 4);
        let Item::Embed { rel, inner, items: a, .. } = &items[1] else { panic!() };
        assert_eq!((rel.as_str(), *inner), ("author", true));
        let Item::Embed { items: org, .. } = &a[1] else { panic!() };
        assert_eq!(org[1], embed("country", None, None, vec![col("name")]));
        let Item::Embed { spread, hint, .. } = &items[2] else { panic!() };
        assert!(*spread && hint.as_deref() == Some("editor_id"));
        assert_eq!(items[3].embed_name(), Some("tags"));
    }

    #[test]
    fn embedded_filters_order_and_paging() {
        let q = Query::parse(Some(
            "select=id,author(name,org(name))&author.name=eq.x&author.org.country=eq.NL&author.or=(a.eq.1,b.eq.2)\
             &author.order=name.desc&author.limit=2&author.offset=1&order=author(name).desc.nullslast,id&author.not.and=(a.eq.1)",
        ))
        .unwrap();
        let a = &q.embeds["author"];
        assert_eq!(a.filters[0], Cond::Leaf { col: "name".into(), op: Op::Eq, val: Val::One("x".into()) });
        assert!(matches!(a.filters[1], Cond::Or(_)));
        assert!(matches!(&a.filters[2], Cond::Not(c) if matches!(**c, Cond::And(_))));
        assert_eq!((a.limit, a.offset), (Some(2), Some(1)));
        assert_eq!(a.order[0], Order { path: vec![], col: "name".into(), desc: true, nulls_first: None });
        assert_eq!(q.embeds["author.org"].filters.len(), 1);
        assert_eq!(q.order[0], Order { path: vec!["author".into()], col: "name".into(), desc: true, nulls_first: Some(false) });
        assert_eq!(q.order[1].col, "id");
        let q = Query::parse(Some("order=a(b(c)).asc")).unwrap();
        assert_eq!(q.order[0].path, vec!["a".to_string(), "b".to_string()]);
        assert!(Query::parse(Some("order=a(b.desc")).is_err());
    }

    #[test]
    fn filters_and_logic() {
        let q = Query::parse(Some("id=eq.5&name=not.ilike.*ann*&n=in.(1,2,\"3,4\")&x=is.NULL&or=(a.eq.1,and(b.gt.2,c.not.is.null))")).unwrap();
        assert_eq!(q.filters[0], Cond::Leaf { col: "id".into(), op: Op::Eq, val: Val::One("5".into()) });
        assert_eq!(
            q.filters[1],
            Cond::Not(Box::new(Cond::Leaf { col: "name".into(), op: Op::Ilike, val: Val::One("%ann%".into()) }))
        );
        assert_eq!(q.filters[2], Cond::Leaf { col: "n".into(), op: Op::In, val: Val::List(vec!["1".into(), "2".into(), "3,4".into()]) });
        assert_eq!(q.filters[3], Cond::Leaf { col: "x".into(), op: Op::Is, val: Val::One("null".into()) });
        let Cond::Or(parts) = &q.filters[4] else { panic!() };
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[1], Cond::And(v) if matches!(&v[1], Cond::Not(_))));
        assert_eq!(q.select, vec![Item::Star]);
        assert!(Query::parse(Some("id=equals.5")).is_err());
        assert!(Query::parse(Some("id=5")).is_err());
        assert!(Query::parse(Some("tags.name=eq.x")).unwrap().embeds.contains_key("tags"));
    }

    #[test]
    fn order_limit_offset() {
        let q = Query::parse(Some("order=created.desc.nullslast,id&limit=10&offset=20&on_conflict=email")).unwrap();
        assert_eq!(q.order[0], Order { path: vec![], col: "created".into(), desc: true, nulls_first: Some(false) });
        assert_eq!(q.order[1], Order { path: vec![], col: "id".into(), desc: false, nulls_first: None });
        assert_eq!((q.limit, q.offset), (Some(10), Some(20)));
        assert_eq!(q.on_conflict, Some(vec!["email".to_string()]));
        assert!(Query::parse(Some("limit=-1")).is_err());
        assert!(Query::parse(Some("order=a.sideways")).is_err());
    }
}
