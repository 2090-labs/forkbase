//! The checks a declared agent's SQL passes before it runs: exactly one statement, starting with a word its tool
//! allows. The grants of the agent's own role keep it to its tables; these checks keep it from leaving that role
//! (`SET`, `RESET`, a second statement) or reaching past its action tools (`NOTIFY`, `COPY`, ...), none of which can
//! appear inside a SELECT, INSERT, UPDATE or DELETE.

/// Statements a query may start with.
const READS: &[&str] = &["select", "with", "values", "table"];
/// Statements a change may start with.
const WRITES: &[&str] = &["insert", "update", "delete", "with"];

/// Whether `sql` may run as a `sql_query` (`write` false) or a `sql_execute` (`write` true).
pub fn check(sql: &str, write: bool) -> Result<(), String> {
    let words = words(sql)?;
    let Some(first) = words.first() else { return Err("the statement is empty".into()) };
    let allowed = if write { WRITES } else { READS };
    if !allowed.contains(&first.as_str()) {
        return Err(if write {
            format!("sql_execute runs one INSERT, UPDATE or DELETE, not {}", first.to_uppercase())
        } else {
            format!("sql_query runs one SELECT (or WITH), not {}; changes go through sql_execute", first.to_uppercase())
        });
    }
    if !write && words.iter().any(|w| matches!(w.as_str(), "insert" | "update" | "delete" | "merge")) {
        return Err("sql_query reads only; changes go through sql_execute".into());
    }
    Ok(())
}

/// The statement's bare words, lowercased, outside quotes, comments and dollar-quoted text. An error when it holds
/// more than one statement.
fn words(sql: &str) -> Result<Vec<String>, String> {
    let s: Vec<char> = sql.chars().collect();
    let mut out = vec![];
    let mut cur = String::new();
    let mut i = 0;
    let mut ended = false;
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur).to_lowercase());
        }
    };
    while i < s.len() {
        let c = s[i];
        if ended && !c.is_whitespace() && c != ';' {
            // anything but a comment after the end is a second statement
            if !(c == '-' && s.get(i + 1) == Some(&'-')) && !(c == '/' && s.get(i + 1) == Some(&'*')) {
                return Err("one statement at a time".into());
            }
        }
        match c {
            '\'' | '"' => {
                flush(&mut cur, &mut out);
                i += 1;
                loop {
                    match s.get(i) {
                        None => return Err("a quote isn't closed".into()),
                        Some(&q) if q == c => {
                            if s.get(i + 1) == Some(&c) {
                                i += 2;
                                continue;
                            }
                            break;
                        }
                        _ => i += 1,
                    }
                }
            }
            '-' if s.get(i + 1) == Some(&'-') => {
                flush(&mut cur, &mut out);
                while i < s.len() && s[i] != '\n' {
                    i += 1;
                }
            }
            '/' if s.get(i + 1) == Some(&'*') => {
                flush(&mut cur, &mut out);
                let mut depth = 0;
                loop {
                    match (s.get(i), s.get(i + 1)) {
                        (None, _) => return Err("a comment isn't closed".into()),
                        (Some('/'), Some('*')) => {
                            depth += 1;
                            i += 2;
                        }
                        (Some('*'), Some('/')) => {
                            depth -= 1;
                            i += 2;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => i += 1,
                    }
                }
                continue;
            }
            '$' if cur.is_empty() => {
                // $tag$ ... $tag$, or a parameter ($1)
                let mut j = i + 1;
                while j < s.len() && (s[j].is_alphanumeric() || s[j] == '_') {
                    j += 1;
                }
                if s.get(j) == Some(&'$') && !s.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                    let tag: String = s[i..=j].iter().collect();
                    let rest: String = s[j + 1..].iter().collect();
                    let end = rest.find(&tag).ok_or("a $$ string isn't closed")?;
                    i = j + 1 + rest[..end].chars().count() + tag.chars().count();
                    continue;
                }
                i = j;
                continue;
            }
            ';' => {
                flush(&mut cur, &mut out);
                ended = true;
            }
            c if c.is_alphanumeric() || c == '_' => cur.push(c),
            _ => flush(&mut cur, &mut out),
        }
        i += 1;
    }
    flush(&mut cur, &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::check;

    #[test]
    fn lets_one_statement_of_its_kind_through() {
        assert!(check("select * from claims where id = $1", false).is_ok());
        assert!(check("select 'a; notify x' from t; -- done", false).is_ok());
        assert!(check("with x as (select 1) select * from x", false).is_ok());
        assert!(check("update claims set status = 'approved' where id = $1", true).is_ok());
        assert!(check("insert into notes(body) values ($$it's; fine$$)", true).is_ok());
        assert!(check("insert into t(a) values (1) on conflict (a) do update set a = 2", true).is_ok());
        assert!(check("select 1; select 2", false).is_err());
        assert!(check("set role postgres", false).is_err());
        assert!(check("update claims set x = 1", false).is_err());
        assert!(check("select 1", true).is_err());
        assert!(check("notify email, 'x'", true).is_err());
        assert!(check("with x as (delete from t returning *) select * from x", false).is_err());
        assert!(check("select set_config('role', 'postgres', false)", false).is_ok(), "functions aren't words it reads; the role's grants stop them");
        assert!(check("drop table claims", true).is_err());
        assert!(check("select 'open", false).is_err());
    }
}
