//! The query string, read the way PostgREST reads it (so supabase-js and plain curl work):
//!
//! - `select=id,title,writer:author,tags(name)`: columns, `alias:column`, `*`, and one level of embedded tables
//!   (`rel(...)`, `alias:rel(...)`, `rel!fk_column(...)` when two keys join the same tables);
//! - `column=op.value` filters, `not.` before the operator to negate: `eq neq gt gte lt lte like ilike` (`*` is
//!   the wildcard), `is` (`null`, `true`, `false`, `unknown`), `in.(a,b,"c,d")`, `cs` and `cd` (contains, contained);
//! - `or=(a.eq.1,b.gt.2)` and `and=(...)`, which nest: `or=(a.eq.1,and(b.gt.2,c.is.null))`;
//! - `order=col.desc.nullslast,col2`, `limit`, `offset`, `on_conflict=cols`, `columns=cols`.

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Star,
    Col { name: String, alias: Option<String> },
    Embed { rel: String, hint: Option<String>, alias: Option<String>, items: Vec<Item> },
}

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
    pub col: String,
    pub desc: bool,
    /// Some(true): nulls first; Some(false): nulls last; None: the database's default.
    pub nulls_first: Option<bool>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Query {
    pub select: Vec<Item>,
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
        let (alias, rest) = match part.split_once(':') {
            Some((a, r)) if !a.contains('(') => (Some(name(a)?), r.trim()),
            _ => (None, part.as_str()),
        };
        if let Some(open) = rest.find('(') {
            if !rest.ends_with(')') {
                return Err(format!("{part:?}: an embedded table is rel(columns)"));
            }
            if depth > 0 {
                return Err(format!("{part:?}: tables embed one level deep"));
            }
            let head = &rest[..open];
            let (rel, hint) = match head.split_once('!') {
                Some((r, h)) => (name(r)?, Some(name(h)?)),
                None => (name(head)?, None),
            };
            let inner = parse_select(&rest[open + 1..rest.len() - 1], depth + 1)?;
            items.push(Item::Embed { rel, hint, alias, items: if inner.is_empty() { vec![Item::Star] } else { inner } });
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
        let mut bits = part.split('.');
        let col = name(bits.next().unwrap_or(""))?;
        let mut o = Order { col, desc: false, nulls_first: None };
        for b in bits {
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
                    return Err(format!("{k}: filters on embedded tables are not supported yet"));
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

    #[test]
    fn select_lists() {
        assert_eq!(
            parse_select("id, w:title ,tags(name),author:users!writer(*)", 0).unwrap(),
            vec![
                col("id"),
                Item::Col { name: "title".into(), alias: Some("w".into()) },
                Item::Embed { rel: "tags".into(), hint: None, alias: None, items: vec![col("name")] },
                Item::Embed { rel: "users".into(), hint: Some("writer".into()), alias: Some("author".into()), items: vec![Item::Star] },
            ]
        );
        assert!(parse_select("a(b(c))", 0).is_err(), "one level");
        assert!(parse_select("a(b", 0).is_err());
        assert!(parse_select("data->x", 0).is_err());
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
        assert!(Query::parse(Some("tags.name=eq.x")).is_err());
    }

    #[test]
    fn order_limit_offset() {
        let q = Query::parse(Some("order=created.desc.nullslast,id&limit=10&offset=20&on_conflict=email")).unwrap();
        assert_eq!(q.order[0], Order { col: "created".into(), desc: true, nulls_first: Some(false) });
        assert_eq!(q.order[1], Order { col: "id".into(), desc: false, nulls_first: None });
        assert_eq!((q.limit, q.offset), (Some(10), Some(20)));
        assert_eq!(q.on_conflict, Some(vec!["email".to_string()]));
        assert!(Query::parse(Some("limit=-1")).is_err());
        assert!(Query::parse(Some("order=a.sideways")).is_err());
    }
}
