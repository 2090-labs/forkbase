//! GraphQL's executable documents (operations and fragments), read from text: the lexer and a recursive-descent
//! parser for the October 2021 spec's executable grammar. Type-system definitions (`type`, `schema`, ...) are not
//! executable and are refused. Nesting is limited, so a hostile document can't exhaust the stack.

use std::collections::HashMap;

/// Where a token starts: 1-based line and column, as GraphQL errors report it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Pos {
    pub line: usize,
    pub column: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SyntaxError {
    pub message: String,
    pub pos: Pos,
}

/// The deepest selection sets, lists or objects may nest.
const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Var(String),
    /// The digits as written (they may not fit an `i64`).
    Int(String),
    Float(String),
    String(String),
    Bool(bool),
    Null,
    Enum(String),
    List(Vec<Value>),
    Object(Vec<(String, Value)>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Type {
    Named(String),
    List(Box<Type>),
    NonNull(Box<Type>),
}

impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Type::Named(n) => write!(f, "{n}"),
            Type::List(t) => write!(f, "[{t}]"),
            Type::NonNull(t) => write!(f, "{t}!"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Directive {
    pub name: String,
    pub args: Vec<(String, Value)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub alias: Option<String>,
    pub name: String,
    pub args: Vec<(String, Value)>,
    pub directives: Vec<Directive>,
    pub selection: Vec<Selection>,
    pub pos: Pos,
}

impl Field {
    /// The key it answers under: its alias, else its name.
    pub fn key(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Selection {
    Field(Field),
    Spread { name: String, directives: Vec<Directive>, pos: Pos },
    Inline { on: Option<String>, directives: Vec<Directive>, selection: Vec<Selection> },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OpKind {
    Query,
    Mutation,
    Subscription,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VarDef {
    pub name: String,
    pub ty: Type,
    pub default: Option<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Operation {
    pub kind: OpKind,
    pub name: Option<String>,
    pub vars: Vec<VarDef>,
    pub directives: Vec<Directive>,
    pub selection: Vec<Selection>,
    pub pos: Pos,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fragment {
    pub name: String,
    pub on: String,
    pub directives: Vec<Directive>,
    pub selection: Vec<Selection>,
}

#[derive(Debug, Clone, Default)]
pub struct Document {
    pub operations: Vec<Operation>,
    pub fragments: HashMap<String, Fragment>,
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Punct(char),
    Spread,
    Name(String),
    Int(String),
    Float(String),
    Str(String),
    Eof,
}

impl Tok {
    fn describe(&self) -> String {
        match self {
            Tok::Punct(c) => format!("\"{c}\""),
            Tok::Spread => "\"...\"".into(),
            Tok::Name(n) => format!("Name \"{n}\""),
            Tok::Int(n) => format!("Int \"{n}\""),
            Tok::Float(n) => format!("Float \"{n}\""),
            Tok::Str(s) => format!("String {:?}", s),
            Tok::Eof => "<EOF>".into(),
        }
    }
}

fn lex(src: &str) -> Result<Vec<(Tok, Pos)>, SyntaxError> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = vec![];
    let (mut i, mut line, mut col) = (0usize, 1usize, 1usize);
    let err = |m: String, line: usize, column: usize| SyntaxError { message: format!("Syntax Error: {m}"), pos: Pos { line, column } };
    while i < chars.len() {
        let c = chars[i];
        let pos = Pos { line, column: col };
        match c {
            '\u{feff}' | ' ' | '\t' | ',' => {
                i += 1;
                col += 1;
            }
            '\n' => {
                i += 1;
                line += 1;
                col = 1;
            }
            '\r' => {
                i += 1;
                if chars.get(i) == Some(&'\n') {
                    i += 1;
                }
                line += 1;
                col = 1;
            }
            '#' => {
                while i < chars.len() && chars[i] != '\n' && chars[i] != '\r' {
                    i += 1;
                }
            }
            '!' | '$' | '&' | '(' | ')' | ':' | '=' | '@' | '[' | ']' | '{' | '}' | '|' => {
                out.push((Tok::Punct(c), pos));
                i += 1;
                col += 1;
            }
            '.' => {
                if chars.get(i + 1) == Some(&'.') && chars.get(i + 2) == Some(&'.') {
                    out.push((Tok::Spread, pos));
                    i += 3;
                    col += 3;
                } else {
                    return Err(err("Unexpected \".\"; a spread is written \"...\"".into(), line, col));
                }
            }
            c if c == '_' || c.is_ascii_alphabetic() => {
                let start = i;
                while i < chars.len() && (chars[i] == '_' || chars[i].is_ascii_alphanumeric()) {
                    i += 1;
                }
                col += i - start;
                out.push((Tok::Name(chars[start..i].iter().collect()), pos));
            }
            c if c == '-' || c.is_ascii_digit() => {
                let start = i;
                if chars[i] == '-' {
                    i += 1;
                }
                let digits = |i: &mut usize| {
                    let s = *i;
                    while *i < chars.len() && chars[*i].is_ascii_digit() {
                        *i += 1;
                    }
                    *i - s
                };
                let int_start = i;
                if digits(&mut i) == 0 {
                    return Err(err("Invalid number: expected a digit".into(), line, col));
                }
                if chars[int_start] == '0' && i - int_start > 1 {
                    return Err(err("Invalid number: unexpected digit after 0".into(), line, col));
                }
                let mut float = false;
                if chars.get(i) == Some(&'.') {
                    float = true;
                    i += 1;
                    if digits(&mut i) == 0 {
                        return Err(err("Invalid number: expected a digit after \".\"".into(), line, col));
                    }
                }
                if matches!(chars.get(i), Some('e' | 'E')) {
                    float = true;
                    i += 1;
                    if matches!(chars.get(i), Some('+' | '-')) {
                        i += 1;
                    }
                    if digits(&mut i) == 0 {
                        return Err(err("Invalid number: expected a digit in the exponent".into(), line, col));
                    }
                }
                if chars.get(i).is_some_and(|c| *c == '_' || c.is_ascii_alphabetic() || *c == '.') {
                    return Err(err("Invalid number: a name can't follow it directly".into(), line, col));
                }
                let text: String = chars[start..i].iter().collect();
                col += i - start;
                out.push((if float { Tok::Float(text) } else { Tok::Int(text) }, pos));
            }
            '"' => {
                if chars.get(i + 1) == Some(&'"') && chars.get(i + 2) == Some(&'"') {
                    // a block string: raw, then its common indentation removed
                    i += 3;
                    col += 3;
                    let mut raw = String::new();
                    loop {
                        let Some(&ch) = chars.get(i) else { return Err(err("Unterminated string".into(), pos.line, pos.column)) };
                        if ch == '"' && chars.get(i + 1) == Some(&'"') && chars.get(i + 2) == Some(&'"') {
                            i += 3;
                            col += 3;
                            break;
                        }
                        if ch == '\\' && chars.get(i + 1) == Some(&'"') && chars.get(i + 2) == Some(&'"') && chars.get(i + 3) == Some(&'"') {
                            raw.push_str("\"\"\"");
                            i += 4;
                            col += 4;
                            continue;
                        }
                        raw.push(ch);
                        i += 1;
                        if ch == '\n' {
                            line += 1;
                            col = 1;
                        } else {
                            col += 1;
                        }
                    }
                    out.push((Tok::Str(block_string(&raw)), pos));
                } else {
                    i += 1;
                    col += 1;
                    let mut s = String::new();
                    loop {
                        let Some(&ch) = chars.get(i) else { return Err(err("Unterminated string".into(), pos.line, pos.column)) };
                        match ch {
                            '"' => {
                                i += 1;
                                col += 1;
                                break;
                            }
                            '\n' | '\r' => return Err(err("Unterminated string".into(), pos.line, pos.column)),
                            '\\' => {
                                let e = chars.get(i + 1).copied();
                                i += 2;
                                col += 2;
                                match e {
                                    Some('"') => s.push('"'),
                                    Some('\\') => s.push('\\'),
                                    Some('/') => s.push('/'),
                                    Some('b') => s.push('\u{8}'),
                                    Some('f') => s.push('\u{c}'),
                                    Some('n') => s.push('\n'),
                                    Some('r') => s.push('\r'),
                                    Some('t') => s.push('\t'),
                                    Some('u') => {
                                        let hex = |at: usize| -> Option<u32> {
                                            let h: String = chars.get(at..at + 4)?.iter().collect();
                                            u32::from_str_radix(&h, 16).ok()
                                        };
                                        let Some(mut cp) = hex(i) else {
                                            return Err(err("Invalid Unicode escape sequence".into(), line, col));
                                        };
                                        i += 4;
                                        col += 4;
                                        // a surrogate pair, written as two escapes
                                        if (0xD800..0xDC00).contains(&cp) && chars.get(i) == Some(&'\\') && chars.get(i + 1) == Some(&'u') {
                                            if let Some(lo) = hex(i + 2).filter(|lo| (0xDC00..0xE000).contains(lo)) {
                                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                                i += 6;
                                                col += 6;
                                            }
                                        }
                                        match char::from_u32(cp) {
                                            Some(ch) => s.push(ch),
                                            None => return Err(err("Invalid Unicode escape sequence".into(), line, col)),
                                        }
                                    }
                                    _ => return Err(err("Invalid character escape sequence".into(), line, col)),
                                }
                            }
                            ch => {
                                s.push(ch);
                                i += 1;
                                col += 1;
                            }
                        }
                    }
                    out.push((Tok::Str(s), pos));
                }
            }
            c => return Err(err(format!("Unexpected character {c:?}"), line, col)),
        }
    }
    out.push((Tok::Eof, Pos { line, column: col }));
    Ok(out)
}

/// A block string's value: common indentation and blank first and last lines removed.
fn block_string(raw: &str) -> String {
    let lines: Vec<&str> = raw.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let indent = lines
        .iter()
        .skip(1)
        .filter(|l| l.chars().any(|c| c != ' ' && c != '\t'))
        .map(|l| l.chars().take_while(|c| *c == ' ' || *c == '\t').count())
        .min()
        .unwrap_or(0);
    let mut out: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| if i == 0 { l.to_string() } else { l.chars().skip(indent).collect() })
        .collect();
    let blank = |l: &String| l.chars().all(|c| c == ' ' || c == '\t');
    while out.first().is_some_and(blank) {
        out.remove(0);
    }
    while out.last().is_some_and(blank) {
        out.pop();
    }
    out.join("\n")
}

struct P {
    toks: Vec<(Tok, Pos)>,
    at: usize,
    depth: usize,
}

type R<T> = Result<T, SyntaxError>;

impl P {
    fn peek(&self) -> &Tok {
        &self.toks[self.at].0
    }
    fn pos(&self) -> Pos {
        self.toks[self.at].1
    }
    fn next(&mut self) -> (Tok, Pos) {
        let t = self.toks[self.at].clone();
        if self.at + 1 < self.toks.len() {
            self.at += 1;
        }
        t
    }
    fn fail<T>(&self, expected: &str) -> R<T> {
        Err(SyntaxError {
            message: format!("Syntax Error: Expected {expected}, found {}.", self.peek().describe()),
            pos: self.pos(),
        })
    }
    fn is(&self, c: char) -> bool {
        *self.peek() == Tok::Punct(c)
    }
    fn eat(&mut self, c: char) -> bool {
        if self.is(c) {
            self.next();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, c: char) -> R<()> {
        if self.eat(c) { Ok(()) } else { self.fail(&format!("\"{c}\"")) }
    }
    fn name(&mut self) -> R<String> {
        match self.peek().clone() {
            Tok::Name(n) => {
                self.next();
                Ok(n)
            }
            _ => self.fail("Name"),
        }
    }
    fn keyword(&self, k: &str) -> bool {
        matches!(self.peek(), Tok::Name(n) if n == k)
    }
    fn deeper(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(SyntaxError { message: format!("Syntax Error: the document nests deeper than {MAX_DEPTH} levels"), pos: self.pos() });
        }
        Ok(())
    }

    fn document(&mut self) -> R<Document> {
        let mut d = Document::default();
        if *self.peek() == Tok::Eof {
            return self.fail("a query, mutation, subscription or fragment");
        }
        while *self.peek() != Tok::Eof {
            if self.is('{') {
                let pos = self.pos();
                let selection = self.selection_set()?;
                d.operations.push(Operation { kind: OpKind::Query, name: None, vars: vec![], directives: vec![], selection, pos });
                continue;
            }
            let Tok::Name(word) = self.peek().clone() else { return self.fail("a query, mutation, subscription or fragment") };
            match word.as_str() {
                "query" | "mutation" | "subscription" => {
                    let pos = self.pos();
                    self.next();
                    let kind = match word.as_str() {
                        "query" => OpKind::Query,
                        "mutation" => OpKind::Mutation,
                        _ => OpKind::Subscription,
                    };
                    let name = if matches!(self.peek(), Tok::Name(_)) { Some(self.name()?) } else { None };
                    let vars = if self.is('(') { self.var_defs()? } else { vec![] };
                    let directives = self.directives(false)?;
                    let selection = self.selection_set()?;
                    d.operations.push(Operation { kind, name, vars, directives, selection, pos });
                }
                "fragment" => {
                    let pos = self.pos();
                    self.next();
                    let name = self.name()?;
                    if name == "on" {
                        return Err(SyntaxError { message: "Syntax Error: a fragment can't be named \"on\"".into(), pos });
                    }
                    if !self.keyword("on") {
                        return self.fail("\"on\"");
                    }
                    self.next();
                    let on = self.name()?;
                    let directives = self.directives(false)?;
                    let selection = self.selection_set()?;
                    if d.fragments.contains_key(&name) {
                        return Err(SyntaxError { message: format!("There can be only one fragment named \"{name}\"."), pos });
                    }
                    d.fragments.insert(name.clone(), Fragment { name, on, directives, selection });
                }
                _ => {
                    return Err(SyntaxError {
                        message: format!(
                            "Syntax Error: Unexpected Name \"{word}\": only queries, mutations, subscriptions and fragments can be executed"
                        ),
                        pos: self.pos(),
                    });
                }
            }
        }
        Ok(d)
    }

    fn var_defs(&mut self) -> R<Vec<VarDef>> {
        self.expect('(')?;
        let mut out = vec![];
        while !self.eat(')') {
            self.expect('$')?;
            let name = self.name()?;
            self.expect(':')?;
            let ty = self.type_ref()?;
            let default = if self.eat('=') { Some(self.value(true)?) } else { None };
            self.directives(true)?;
            out.push(VarDef { name, ty, default });
        }
        if out.is_empty() {
            return self.fail("a variable");
        }
        Ok(out)
    }

    fn type_ref(&mut self) -> R<Type> {
        self.deeper()?;
        let t = if self.eat('[') {
            let inner = self.type_ref()?;
            self.expect(']')?;
            Type::List(Box::new(inner))
        } else {
            Type::Named(self.name()?)
        };
        self.depth -= 1;
        Ok(if self.eat('!') { Type::NonNull(Box::new(t)) } else { t })
    }

    fn directives(&mut self, constant: bool) -> R<Vec<Directive>> {
        let mut out = vec![];
        while self.eat('@') {
            let name = self.name()?;
            let args = if self.is('(') { self.arguments(constant)? } else { vec![] };
            out.push(Directive { name, args });
        }
        Ok(out)
    }

    fn arguments(&mut self, constant: bool) -> R<Vec<(String, Value)>> {
        self.expect('(')?;
        let mut out: Vec<(String, Value)> = vec![];
        while !self.eat(')') {
            let pos = self.pos();
            let n = self.name()?;
            self.expect(':')?;
            let v = self.value(constant)?;
            if out.iter().any(|(k, _)| *k == n) {
                return Err(SyntaxError { message: format!("There can be only one argument named \"{n}\"."), pos });
            }
            out.push((n, v));
        }
        if out.is_empty() {
            return self.fail("an argument");
        }
        Ok(out)
    }

    fn value(&mut self, constant: bool) -> R<Value> {
        self.deeper()?;
        let v = match self.peek().clone() {
            Tok::Punct('$') if !constant => {
                self.next();
                Value::Var(self.name()?)
            }
            Tok::Punct('[') => {
                self.next();
                let mut items = vec![];
                while !self.eat(']') {
                    items.push(self.value(constant)?);
                }
                Value::List(items)
            }
            Tok::Punct('{') => {
                self.next();
                let mut fields: Vec<(String, Value)> = vec![];
                while !self.eat('}') {
                    let pos = self.pos();
                    let n = self.name()?;
                    self.expect(':')?;
                    let v = self.value(constant)?;
                    if fields.iter().any(|(k, _)| *k == n) {
                        return Err(SyntaxError { message: format!("There can be only one input field named \"{n}\"."), pos });
                    }
                    fields.push((n, v));
                }
                Value::Object(fields)
            }
            Tok::Int(n) => {
                self.next();
                Value::Int(n)
            }
            Tok::Float(n) => {
                self.next();
                Value::Float(n)
            }
            Tok::Str(s) => {
                self.next();
                Value::String(s)
            }
            Tok::Name(n) => {
                self.next();
                match n.as_str() {
                    "true" => Value::Bool(true),
                    "false" => Value::Bool(false),
                    "null" => Value::Null,
                    _ => Value::Enum(n),
                }
            }
            _ => return self.fail(if constant { "a constant value" } else { "a value" }),
        };
        self.depth -= 1;
        Ok(v)
    }

    fn selection_set(&mut self) -> R<Vec<Selection>> {
        self.deeper()?;
        self.expect('{')?;
        let mut out = vec![];
        while !self.eat('}') {
            out.push(self.selection()?);
        }
        if out.is_empty() {
            return self.fail("a field");
        }
        self.depth -= 1;
        Ok(out)
    }

    fn selection(&mut self) -> R<Selection> {
        if *self.peek() == Tok::Spread {
            let pos = self.pos();
            self.next();
            if self.keyword("on") {
                self.next();
                let on = Some(self.name()?);
                let directives = self.directives(false)?;
                let selection = self.selection_set()?;
                return Ok(Selection::Inline { on, directives, selection });
            }
            if matches!(self.peek(), Tok::Name(_)) {
                let name = self.name()?;
                let directives = self.directives(false)?;
                return Ok(Selection::Spread { name, directives, pos });
            }
            let directives = self.directives(false)?;
            let selection = self.selection_set()?;
            return Ok(Selection::Inline { on: None, directives, selection });
        }
        let pos = self.pos();
        let first = self.name()?;
        let (alias, name) = if self.eat(':') { (Some(first), self.name()?) } else { (None, first) };
        let args = if self.is('(') { self.arguments(false)? } else { vec![] };
        let directives = self.directives(false)?;
        let selection = if self.is('{') { self.selection_set()? } else { vec![] };
        Ok(Selection::Field(Field { alias, name, args, directives, selection, pos }))
    }
}

/// Reads an executable document.
pub fn parse(src: &str) -> Result<Document, SyntaxError> {
    let toks = lex(src)?;
    P { toks, at: 0, depth: 0 }.document()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_operations_fragments_and_values() {
        let d = parse(
            r#"
            # a comment
            query Q($n: Int! = 3, $f: [blogFilter!]) @dir {
              a: blogCollection(first: $n, filter: {name: {eq: "x\"yé"}, id: {in: [1, 2.5e1, -3]}}, orderBy: [{id: DescNullsLast}]) {
                edges { node { ...F ... on blog { id } ... @include(if: true) { name } } }
              }
            }
            fragment F on blog { nodeId }
            mutation { deleteFromblogCollection(atMost: 1) { affectedCount } }
            "#,
        )
        .unwrap();
        assert_eq!(d.operations.len(), 2);
        let q = &d.operations[0];
        assert_eq!((q.kind, q.name.as_deref()), (OpKind::Query, Some("Q")));
        assert_eq!(q.vars[0].ty.to_string(), "Int!");
        assert_eq!(q.vars[0].default, Some(Value::Int("3".into())));
        assert_eq!(q.vars[1].ty.to_string(), "[blogFilter!]");
        let Selection::Field(f) = &q.selection[0] else { panic!() };
        assert_eq!((f.key(), f.name.as_str(), f.pos.line), ("a", "blogCollection", 4));
        let Value::Object(filter) = &f.args[1].1 else { panic!() };
        assert_eq!(filter[0].1, Value::Object(vec![("eq".into(), Value::String("x\"yé".into()))]));
        assert_eq!(
            filter[1].1,
            Value::Object(vec![("in".into(), Value::List(vec![Value::Int("1".into()), Value::Float("2.5e1".into()), Value::Int("-3".into())]))])
        );
        assert_eq!(f.args[2].1, Value::List(vec![Value::Object(vec![("id".into(), Value::Enum("DescNullsLast".into()))])]));
        assert_eq!(d.fragments["F"].on, "blog");
        assert_eq!(d.operations[1].kind, OpKind::Mutation);
    }

    #[test]
    fn block_strings_lose_their_indentation() {
        let d = parse("{ f(s: \"\"\"\n    hello\n      world\n    \"\"\") }").unwrap();
        let Selection::Field(f) = &d.operations[0].selection[0] else { panic!() };
        assert_eq!(f.args[0].1, Value::String("hello\n  world".into()));
    }

    #[test]
    fn bad_documents_say_where() {
        let e = parse("{ a(x: ) }").unwrap_err();
        assert_eq!(e.pos, Pos { line: 1, column: 8 });
        assert!(e.message.contains("Expected a value"), "{}", e.message);
        assert!(parse("").is_err());
        assert!(parse("{ }").is_err());
        assert!(parse("type Q { a: Int }").unwrap_err().message.contains("only queries"));
        assert!(parse("{ a(x: 01) }").is_err());
        assert!(parse("{ a(x: \"open) }").is_err());
        let deep = format!("{}{}", "{ a ".repeat(100), "}".repeat(100));
        assert!(parse(&deep).unwrap_err().message.contains("nests deeper"));
        assert!(parse("query ($a: Int = $b) { a }").is_err(), "a default is constant");
    }
}
