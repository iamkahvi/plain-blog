use crate::content::{Article, Book, BookYear, Page, YearGroup};
use chrono::NaiveDate;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// A small Go-template subset for the site layout.
pub struct Template {
    name: String,
    root: Vec<Node>,
    defs: HashMap<String, Vec<Node>>,
    capacity: usize,
}
impl Template {
    /// Read and parse one template file from disk.
    pub fn parse_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let source = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("template")
            .to_owned();
        let mut p = Parser {
            tokens: scan(&source)?,
            at: 0,
        };
        let (nodes, stop) = p.nodes(true)?;
        if stop.is_some() {
            return Err(format!("{}: unexpected block close", path.display()));
        }
        let mut defs = HashMap::new();
        let root = take_defs(nodes, &mut defs)?;
        defs.insert(name.clone(), root.clone());
        let capacity = defs.values().map(|n| size(n)).sum();
        Ok(Self {
            name,
            root,
            defs,
            capacity,
        })
    }
    /// Render this template with a page as its root data.
    pub fn render(&self, page: &Page) -> Result<String, String> {
        let data = page_value(page);
        let book_bodies = if page.kind == "books" {
            page.book_years
                .iter()
                .flat_map(|year| &year.books)
                .map(|book| book.body.len())
                .sum()
        } else {
            0
        };
        let mut out = String::with_capacity(
            self.capacity
                .saturating_add(page.article.body.len())
                .saturating_add(book_bodies),
        );
        self.named(&self.name, &self.root, data, &mut out, 0)?;
        Ok(out)
    }
    fn named(
        &self,
        name: &str,
        nodes: &[Node],
        data: Value,
        out: &mut String,
        depth: usize,
    ) -> Result<(), String> {
        if depth >= 100 {
            return Err(format!("template {name:?}: maximum call depth exceeded"));
        }
        let mut env = Env::new(data);
        self.nodes(nodes, &mut env, out, depth + 1)
            .map_err(|e| format!("template {name:?}: {e}"))
    }
    fn nodes(
        &self,
        nodes: &[Node],
        env: &mut Env,
        out: &mut String,
        depth: usize,
    ) -> Result<(), String> {
        for n in nodes {
            match n {
                Node::Text(s) => out.push_str(s),
                Node::Eval(s) => {
                    let value = eval(s, env)?;
                    if in_fragment_href(out) {
                        write_url_fragment(out, &value);
                    } else {
                        write_value(out, &value);
                    }
                }
                Node::If(branches, other) => {
                    let mut selected = None;
                    for (test, body) in branches {
                        if truth(&eval(test, env)?) {
                            selected = Some(body);
                            break;
                        }
                    }
                    self.nodes(selected.unwrap_or(other), env, out, depth)?
                }
                Node::With(test, body, other) => {
                    let v = eval(test, env)?;
                    if truth(&v) {
                        let old = std::mem::replace(&mut env.dot, v);
                        let result = self.nodes(body, env, out, depth);
                        env.dot = old;
                        result?
                    } else {
                        self.nodes(other, env, out, depth)?
                    }
                }
                Node::Range(test, vars, body, other) => {
                    env.push();
                    let entries = range_values(eval(test, env)?)?;
                    if entries.is_empty() {
                        self.nodes(other, env, out, depth)?
                    } else {
                        for (key, item) in entries {
                            let old = std::mem::replace(&mut env.dot, item.clone());
                            match vars.as_slice() {
                                [v] => env.set(v, item),
                                [i, v] => {
                                    env.set(i, key);
                                    env.set(v, item)
                                }
                                _ => {}
                            }
                            let result = self.nodes(body, env, out, depth);
                            env.dot = old;
                            result?;
                        }
                    }
                    env.pop()
                }
                Node::Template(name, expr) => {
                    let data = expr
                        .as_ref()
                        .map(|s| eval(s, env))
                        .transpose()?
                        .unwrap_or(Value::Null);
                    let body = self
                        .defs
                        .get(name)
                        .ok_or_else(|| format!("no such template {name:?}"))?;
                    self.named(name, body, data, out, depth)?
                }
                Node::Define(_, _) => {}
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
enum Node {
    Text(String),
    Eval(String),
    If(Vec<(String, Vec<Node>)>, Vec<Node>),
    With(String, Vec<Node>, Vec<Node>),
    Range(String, Vec<String>, Vec<Node>, Vec<Node>),
    Template(String, Option<String>),
    Define(String, Vec<Node>),
}
#[derive(Clone)]
enum Tok {
    Text(String),
    Action(String),
}
#[derive(Clone)]
enum Stop {
    Else(String),
    End,
}
struct Parser {
    tokens: Vec<Tok>,
    at: usize,
}
impl Parser {
    fn nodes(&mut self, top: bool) -> Result<(Vec<Node>, Option<Stop>), String> {
        let mut out = vec![];
        while let Some(t) = self.tokens.get(self.at).cloned() {
            self.at += 1;
            match t {
                Tok::Text(s) => out.push(Node::Text(s)),
                Tok::Action(raw) => {
                    let s = raw.trim();
                    if s == "end" {
                        return Ok((out, Some(Stop::End)));
                    }
                    if s == "else" || s.starts_with("else ") {
                        return Ok((out, Some(Stop::Else(s[4..].trim().into()))));
                    }
                    let (cmd, rest) = s.split_once(char::is_whitespace).unwrap_or((s, ""));
                    match cmd {
                        "if" => out.push(self.if_node(rest.trim())?),
                        "with" => out.push(self.with_node(rest.trim())?),
                        "range" => out.push(self.range_node(rest.trim())?),
                        "define" | "block" => {
                            let (name, tail) = take_name(rest)?;
                            if cmd == "define" && !top {
                                return Err("define is only valid at the top level".into());
                            }
                            let (body, end) = self.nodes(false)?;
                            if !matches!(end, Some(Stop::End)) {
                                return Err(format!("{cmd} {name:?}: missing end"));
                            }
                            if cmd == "define" {
                                out.push(Node::Define(name, body))
                            } else {
                                out.push(Node::Define(name.clone(), body));
                                out.push(Node::Template(name, nonempty(tail).map(str::to_owned)))
                            }
                        }
                        "template" => {
                            let (name, tail) = take_name(rest)?;
                            out.push(Node::Template(name, nonempty(tail).map(str::to_owned)))
                        }
                        "" => {}
                        _ if s.starts_with("/*") && s.ends_with("*/") => {}
                        _ => out.push(Node::Eval(s.into())),
                    }
                }
            }
        }
        Ok((out, None))
    }
    fn if_node(&mut self, first: &str) -> Result<Node, String> {
        let (mut test, mut branches) = (first.to_owned(), vec![]);
        loop {
            let (body, stop) = self.nodes(false)?;
            branches.push((test, body));
            match stop {
                Some(Stop::End) => return Ok(Node::If(branches, vec![])),
                Some(Stop::Else(s)) if s.is_empty() => {
                    let (other, end) = self.nodes(false)?;
                    if !matches!(end, Some(Stop::End)) {
                        return Err("if block: missing end".into());
                    }
                    return Ok(Node::If(branches, other));
                }
                Some(Stop::Else(s)) if s.starts_with("if ") => test = s[3..].trim().into(),
                _ => return Err("if block: invalid else or missing end".into()),
            }
        }
    }
    fn with_node(&mut self, test: &str) -> Result<Node, String> {
        let (body, stop) = self.nodes(false)?;
        let other = self.else_body(stop, "with")?;
        Ok(Node::With(test.into(), body, other))
    }
    fn range_node(&mut self, s: &str) -> Result<Node, String> {
        let (vars, test) = if let Some(i) = find_top(s, ":=").or_else(|| find_top(s, "=")) {
            let n = if s[i..].starts_with(":=") { 2 } else { 1 };
            (
                s[..i]
                    .split(',')
                    .map(str::trim)
                    .map(str::to_owned)
                    .collect(),
                s[i + n..].trim(),
            )
        } else {
            (vec![], s)
        };
        let (body, stop) = self.nodes(false)?;
        let other = self.else_body(stop, "range")?;
        Ok(Node::Range(test.into(), vars, body, other))
    }
    fn else_body(&mut self, stop: Option<Stop>, kind: &str) -> Result<Vec<Node>, String> {
        match stop {
            Some(Stop::End) => Ok(vec![]),
            Some(Stop::Else(s)) if s.is_empty() => {
                let (v, end) = self.nodes(false)?;
                if matches!(end, Some(Stop::End)) {
                    Ok(v)
                } else {
                    Err(format!("{kind} block: missing end"))
                }
            }
            _ => Err(format!("{kind} block: invalid else or missing end")),
        }
    }
}
fn take_defs(nodes: Vec<Node>, defs: &mut HashMap<String, Vec<Node>>) -> Result<Vec<Node>, String> {
    let mut root = vec![];
    for n in nodes {
        if let Node::Define(k, v) = n {
            if defs.insert(k.clone(), v).is_some() {
                return Err(format!("template {k:?} is defined more than once"));
            }
        } else {
            root.push(n)
        }
    }
    Ok(root)
}
fn size(nodes: &[Node]) -> usize {
    nodes
        .iter()
        .map(|n| match n {
            Node::Text(s) => s.len(),
            Node::If(b, e) => b.iter().map(|(_, n)| size(n)).sum::<usize>() + size(e),
            Node::With(_, b, e) | Node::Range(_, _, b, e) => size(b) + size(e),
            Node::Define(_, b) => size(b),
            _ => 0,
        })
        .sum()
}

fn scan(s: &str) -> Result<Vec<Tok>, String> {
    let (mut out, mut at, mut trim) = (vec![], 0, false);
    while let Some(rel) = s[at..].find("{{") {
        let open = at + rel;
        let mut text = s[at..open].to_owned();
        if trim {
            text = text.trim_start_matches(char::is_whitespace).into();
            trim = false
        }
        if !text.is_empty() {
            if let Some(Tok::Text(last)) = out.last_mut() {
                last.push_str(&text)
            } else {
                out.push(Tok::Text(text))
            }
        }
        let left = s.as_bytes().get(open + 2) == Some(&b'-')
            && s.as_bytes()
                .get(open + 3)
                .is_some_and(u8::is_ascii_whitespace);
        let start = open + if left { 3 } else { 2 };
        if left {
            if let Some(Tok::Text(last)) = out.last_mut() {
                last.truncate(last.trim_end_matches(char::is_whitespace).len());
                if last.is_empty() {
                    out.pop();
                }
            }
        }
        let end = action_end(s, start)?;
        let mut action = s[start..end].to_owned();
        if action.ends_with('-')
            && action[..action.len() - 1]
                .chars()
                .last()
                .is_some_and(char::is_whitespace)
        {
            let n = action.len() - 1;
            action.truncate(action[..n].trim_end_matches(char::is_whitespace).len());
            trim = true
        }
        out.push(Tok::Action(action));
        at = end + 2;
    }
    let mut tail = s[at..].to_owned();
    if trim {
        tail = tail.trim_start_matches(char::is_whitespace).into()
    }
    if !tail.is_empty() {
        if let Some(Tok::Text(last)) = out.last_mut() {
            last.push_str(&tail)
        } else {
            out.push(Tok::Text(tail))
        }
    }
    Ok(out)
}
fn action_end(s: &str, from: usize) -> Result<usize, String> {
    if s[from..].starts_with("/*") {
        return s[from..]
            .find("*/}}")
            .map(|n| from + n + 2)
            .ok_or_else(|| "unterminated template comment".into());
    }
    let b = s.as_bytes();
    let (mut i, mut q, mut esc) = (from, 0u8, false);
    while i + 1 < b.len() {
        if q != 0 {
            if esc {
                esc = false
            } else if b[i] == b'\\' && q != b'`' {
                esc = true
            } else if b[i] == q {
                q = 0
            }
        } else if matches!(b[i], b'\'' | b'"' | b'`') {
            q = b[i]
        } else if b[i..].starts_with(b"}}") {
            return Ok(i);
        }
        i += 1
    }
    Err("unterminated template action".into())
}
fn nonempty(s: &str) -> Option<&str> {
    (!s.trim().is_empty()).then_some(s.trim())
}
fn take_name(s: &str) -> Result<(String, &str), String> {
    let w = words(s)?;
    let first = *w.first().ok_or("template name is missing")?;
    let name =
        unquote(first).ok_or_else(|| format!("template name must be quoted, got {first:?}"))?;
    Ok((name, s[first.len()..].trim()))
}

#[derive(Clone)]
enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Str(Arc<str>),
    Html(Arc<str>),
    List(Arc<[Value]>),
    Obj(Arc<BTreeMap<&'static str, Value>>),
    Func(String),
    Method(Box<Value>),
}
struct Env {
    root: Value,
    dot: Value,
    vars: Vec<HashMap<String, Value>>,
}
impl Env {
    fn new(v: Value) -> Self {
        let mut m = HashMap::new();
        m.insert("$".into(), v.clone());
        Self {
            root: v.clone(),
            dot: v,
            vars: vec![m],
        }
    }
    fn push(&mut self) {
        self.vars.push(HashMap::new())
    }
    fn pop(&mut self) {
        self.vars.pop();
    }
    fn set(&mut self, k: &str, v: Value) {
        self.vars.last_mut().unwrap().insert(k.into(), v);
    }
    fn get(&self, k: &str) -> Option<Value> {
        self.vars.iter().rev().find_map(|m| m.get(k).cloned())
    }
}
fn eval(s: &str, e: &Env) -> Result<Value, String> {
    let mut prev = None;
    for part in split_top(s, '|') {
        let w = words(part)?;
        if w.is_empty() {
            return Err("empty pipeline command".into());
        }
        let name = w[0];
        if name == "and" || name == "or" {
            let and = name == "and";
            let mut last = None;
            let mut decided = false;
            for a in &w[1..] {
                let v = atom(a, e)?;
                if truth(&v) == !and {
                    last = Some(v);
                    decided = true;
                    break;
                }
                last = Some(v);
            }
            if !decided {
                if let Some(v) = prev.take() {
                    last = Some(v);
                }
            }
            prev = last;
            continue;
        }
        let first = atom(name, e)?;
        let mut args = vec![];
        for a in &w[1..] {
            args.push(atom(a, e)?)
        }
        if let Some(v) = prev.take() {
            args.push(v)
        }
        prev = Some(match first {
            Value::Func(f) => call(&f, args)?,
            Value::Method(v) => link(*v, args)?,
            v if args.is_empty() => v,
            _ => return Err("cannot pass arguments to a value".into()),
        })
    }
    prev.ok_or_else(|| "empty pipeline".into())
}
fn atom(s: &str, e: &Env) -> Result<Value, String> {
    if s.starts_with('(') && s.ends_with(')') {
        return eval(&s[1..s.len() - 1], e);
    }
    if let Some(v) = unquote(s) {
        return Ok(Value::Str(v.into()));
    }
    match s {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        "nil" => return Ok(Value::Null),
        "." => return Ok(e.dot.clone()),
        _ => {}
    }
    if let Ok(n) = s.parse() {
        return Ok(Value::Int(n));
    }
    if s.starts_with('.') || s.starts_with('$') {
        return path(s, e);
    }
    Ok(Value::Func(s.into()))
}
fn path(s: &str, e: &Env) -> Result<Value, String> {
    let (base, rest) = if let Some(r) = s.strip_prefix("$.") {
        (&e.root, r)
    } else if s == "$" {
        return Ok(e.root.clone());
    } else if let Some(r) = s.strip_prefix('$') {
        let (n, tail) = r.split_once('.').unwrap_or((r, ""));
        let key = format!("${n}");
        return fields(
            e.get(&key)
                .ok_or_else(|| format!("undefined variable {key}"))?,
            tail,
        );
    } else {
        (&e.dot, s.trim_start_matches('.'))
    };
    fields(base.clone(), rest)
}
fn fields(mut v: Value, s: &str) -> Result<Value, String> {
    for key in s.split('.').filter(|s| !s.is_empty()) {
        if key == "Link" {
            v = Value::Method(Box::new(v));
            continue;
        }
        v = match v {
            Value::Obj(m) => m
                .get(key)
                .cloned()
                .ok_or_else(|| format!("can't evaluate field {key}"))?,
            Value::Null => return Err(format!("can't evaluate field {key} on nil")),
            _ => return Err(format!("can't evaluate field {key}")),
        }
    }
    Ok(v)
}
fn link(v: Value, mut a: Vec<Value>) -> Result<Value, String> {
    if a.len() != 1 {
        return Err("Link method requires one argument".into());
    }
    let Value::Obj(m) = v else {
        return Err("Link method requires an article".into());
    };
    let mut m = m.as_ref().clone();
    m.insert("Rel", a.remove(0));
    Ok(Value::Obj(Arc::new(m)))
}
fn call(name: &str, a: Vec<Value>) -> Result<Value, String> {
    let count = |n| {
        if a.len() == n {
            Ok(())
        } else {
            Err(format!("{name} requires {n} argument(s)"))
        }
    };
    match name {
        "shortDate" => {
            count(1)?;
            let s = text(&a[0]);
            Ok(Value::Str(
                format!(
                    "{}.{}",
                    s.get(5..7).ok_or("shortDate: invalid date")?,
                    s.get(8..10).ok_or("shortDate: invalid date")?
                )
                .into(),
            ))
        }
        "date" => {
            count(1)?;
            let d = NaiveDate::parse_from_str(&text(&a[0]), "%Y-%m-%d")
                .map_err(|e| format!("date: {e}"))?;
            Ok(Value::Str(
                d.format("%B %-d, %Y").to_string().to_lowercase().into(),
            ))
        }
        "not" => {
            count(1)?;
            Ok(Value::Bool(!truth(&a[0])))
        }
        "eq" | "ne" | "ge" | "gt" | "le" | "lt" => {
            if a.len() < 2 {
                return Err(format!("{name} requires at least two arguments"));
            }
            let ord = cmp(&a[0], &a[1])?;
            Ok(Value::Bool(if name == "eq" {
                a[1..].iter().any(|x| equal(&a[0], x))
            } else {
                match name {
                    "ne" => ord != std::cmp::Ordering::Equal,
                    "ge" => ord != std::cmp::Ordering::Less,
                    "gt" => ord == std::cmp::Ordering::Greater,
                    "le" => ord != std::cmp::Ordering::Greater,
                    _ => ord == std::cmp::Ordering::Less,
                }
            }))
        }
        _ => Err(format!("unknown function {name}")),
    }
}
fn equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Str(a), Value::Str(b)) | (Value::Html(a), Value::Html(b)) => a == b,
        (Value::Str(a), Value::Html(b)) | (Value::Html(a), Value::Str(b)) => a == b,
        _ => false,
    }
}
fn cmp(a: &Value, b: &Value) -> Result<std::cmp::Ordering, String> {
    match (a, b) {
        (Value::Str(a), Value::Str(b)) | (Value::Html(a), Value::Html(b)) => Ok(a.cmp(b)),
        (Value::Int(a), Value::Int(b)) => Ok(a.cmp(b)),
        _ if equal(a, b) => Ok(std::cmp::Ordering::Equal),
        _ => Err("incompatible comparison".into()),
    }
}
fn truth(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Int(v) => *v != 0,
        Value::Str(v) | Value::Html(v) => !v.is_empty(),
        Value::List(v) => !v.is_empty(),
        Value::Obj(v) => !v.is_empty(),
        _ => true,
    }
}
fn text(v: &Value) -> String {
    match v {
        Value::Str(s) | Value::Html(s) => s.to_string(),
        _ => display(v),
    }
}
fn display(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".into(),
        Value::Bool(v) => v.to_string(),
        Value::Int(v) => v.to_string(),
        Value::Str(v) | Value::Html(v) => v.to_string(),
        Value::List(v) => format!("[{}]", v.iter().map(display).collect::<Vec<_>>().join(" ")),
        Value::Obj(_) => "map[...]".into(),
        Value::Func(v) => v.clone(),
        Value::Method(_) => "Link".into(),
    }
}
fn range_values(v: Value) -> Result<Vec<(Value, Value)>, String> {
    match v {
        Value::Null => Ok(vec![]),
        Value::List(v) => Ok(v
            .iter()
            .cloned()
            .enumerate()
            .map(|(i, v)| (Value::Int(i as i64), v))
            .collect()),
        Value::Obj(v) => Ok(v
            .iter()
            .map(|(k, v)| (Value::Str((*k).into()), v.clone()))
            .collect()),
        _ => Err("range requires a list or object".into()),
    }
}
fn write_value(o: &mut String, v: &Value) {
    if let Value::Html(s) = v {
        o.push_str(s)
    } else {
        for c in display(v).chars() {
            o.push_str(match c {
                '&' => "&amp;",
                '+' => "&#43;",
                '<' => "&lt;",
                '>' => "&gt;",
                '"' => "&#34;",
                '\'' => "&#39;",
                _ => {
                    o.push(c);
                    continue;
                }
            })
        }
    }
}
// Detect the literal `href="#` prefix without a full HTML context state machine.
fn in_fragment_href(out: &str) -> bool {
    let Some(tag_start) = out.rfind('<') else {
        return false;
    };
    let tag = &out[tag_start..];
    if tag.contains('>') {
        return false;
    }
    let Some(attr_start) = tag.rfind("href=\"") else {
        return false;
    };
    if attr_start > 1 && !tag.as_bytes()[attr_start - 1].is_ascii_whitespace() {
        return false;
    }
    let value = &tag[attr_start + "href=\"".len()..];
    value.starts_with('#') && !value.contains('"')
}
fn write_url_fragment(o: &mut String, v: &Value) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in display(v).bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            o.push(byte as char);
        } else {
            o.push('%');
            o.push(HEX[(byte >> 4) as usize] as char);
            o.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
}
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut q, mut esc, mut d) = (0u8, false, 0i32);
    let (mut start, mut out) = (0, vec![]);
    for (i, &c) in b.iter().enumerate() {
        if q != 0 {
            if esc {
                esc = false
            } else if c == b'\\' && q != b'`' {
                esc = true
            } else if c == q {
                q = 0
            }
        } else if matches!(c, b'\'' | b'"' | b'`') {
            q = c
        } else if c == b'(' {
            d += 1
        } else if c == b')' {
            d -= 1
        } else if d == 0 && c == sep as u8 {
            out.push(s[start..i].trim());
            start = i + 1
        }
    }
    out.push(s[start..].trim());
    out
}
fn find_top(s: &str, needle: &str) -> Option<usize> {
    let b = s.as_bytes();
    let (mut q, mut esc, mut d) = (0u8, false, 0i32);
    let mut i = 0;
    while i + needle.len() <= b.len() {
        let c = b[i];
        if q != 0 {
            if esc {
                esc = false
            } else if c == b'\\' && q != b'`' {
                esc = true
            } else if c == q {
                q = 0
            }
        } else if matches!(c, b'\'' | b'"' | b'`') {
            q = c
        } else if c == b'(' {
            d += 1
        } else if c == b')' {
            d -= 1
        } else if d == 0 && b[i..].starts_with(needle.as_bytes()) {
            return Some(i);
        }
        i += 1
    }
    None
}
fn words(s: &str) -> Result<Vec<&str>, String> {
    let b = s.as_bytes();
    let (mut i, mut out) = (0, vec![]);
    while i < b.len() {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1
        }
        if i == b.len() {
            break;
        }
        let start = i;
        let (mut q, mut esc, mut d) = (0u8, false, 0i32);
        while i < b.len() {
            let c = b[i];
            if q != 0 {
                if esc {
                    esc = false
                } else if c == b'\\' && q != b'`' {
                    esc = true
                } else if c == q {
                    q = 0
                }
            } else if matches!(c, b'\'' | b'"' | b'`') {
                q = c
            } else if c == b'(' {
                d += 1
            } else if c == b')' {
                d -= 1
            } else if c.is_ascii_whitespace() && d == 0 {
                break;
            }
            i += 1
        }
        if q != 0 || d != 0 {
            return Err(format!("invalid expression near {:?}", &s[start..]));
        }
        out.push(&s[start..i])
    }
    Ok(out)
}
fn unquote(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() < 2 || !matches!(b[0], b'\'' | b'"' | b'`') || *b.last()? != b[0] {
        return None;
    }
    if b[0] == b'`' {
        return Some(s[1..s.len() - 1].into());
    }
    let mut o = String::new();
    let mut c = s[1..s.len() - 1].chars();
    while let Some(ch) = c.next() {
        if ch != '\\' {
            o.push(ch);
            continue;
        }
        o.push(match c.next()? {
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            '\\' => '\\',
            '"' => '"',
            '\'' => '\'',
            x => x,
        })
    }
    Some(o)
}

macro_rules! obj{($($k:literal=>$v:expr),*$(,)?)=>{{let mut m=BTreeMap::new();$(m.insert($k,$v);)*Value::Obj(Arc::new(m))}}}
fn string(s: &str) -> Value {
    Value::Str(Arc::from(s))
}
fn article(a: &Article) -> Value {
    obj! {"Title"=>string(&a.title),"Description"=>string(&a.description),"Date"=>string(&a.date),"URL"=>string(&a.url),"Substack"=>string(&a.substack),"Author"=>string(&a.author),"Permalink"=>string(&a.permalink),"Render"=>string(&a.render),"Published"=>a.published.map(Value::Bool).unwrap_or(Value::Null),"Body"=>Value::Html(Arc::from(a.body.as_str()))}
}
fn book(b: &Book) -> Value {
    let Value::Obj(m) = article(b) else {
        unreachable!()
    };
    let mut m = m.as_ref().clone();
    m.insert("ID", string(&b.id));
    Value::Obj(Arc::new(m))
}
fn year(y: &YearGroup) -> Value {
    obj! {"Year"=>string(&y.year),"Articles"=>Value::List(y.articles.iter().map(article).collect::<Vec<_>>().into())}
}
fn book_year(y: &BookYear) -> Value {
    obj! {"Year"=>string(&y.year),"Books"=>Value::List(y.books.iter().map(book).collect::<Vec<_>>().into())}
}
fn page_value(p: &Page) -> Value {
    obj! {"Title"=>string(&p.title),"Kind"=>string(&p.kind),"SiteTitle"=>string(&p.site_title),"WritingURL"=>string(&p.writing_url),"Description"=>string(&p.description),"Canonical"=>string(&p.canonical),"Nav"=>Value::List(p.nav.iter().map(|n|obj!{"Title"=>string(&n.title),"URL"=>string(&n.url)}).collect::<Vec<_>>().into()),"Article"=>article(&p.article),"Previous"=>p.previous.as_ref().map(article).unwrap_or(Value::Null),"Next"=>p.next.as_ref().map(article).unwrap_or(Value::Null),"Years"=>Value::List(p.years.iter().map(year).collect::<Vec<_>>().into()),"BookYears"=>Value::List(p.book_years.iter().map(book_year).collect::<Vec<_>>().into())}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env,
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = env::temp_dir().join(format!(
                "template-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn put(&self, s: &str) -> PathBuf {
            let p = self.0.join("test.html");
            fs::write(&p, s).unwrap();
            p
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn page() -> Page {
        Page {
            title: "A <title>".into(),
            kind: "article".into(),
            site_title: "Site".into(),
            description: "A & B".into(),
            canonical: "https://example.test/".into(),
            writing_url: "/writing/".into(),
            article: Article {
                title: "A <title>".into(),
                date: "2024-02-03".into(),
                body: "<p>raw & html</p>".into(),
                ..Article::default()
            },
            nav: vec![crate::content::NavLink {
                title: "Home".into(),
                url: "/".into(),
            }],
            ..Page::default()
        }
    }
    fn render(s: &str, p: &Page) -> Result<String, String> {
        let t = Temp::new();
        Template::parse_file(t.put(s))?.render(p)
    }
    #[test]
    fn layout_renders() {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates/layout.html");
        let o = Template::parse_file(p).unwrap().render(&page()).unwrap();
        assert!(o.contains("<title>A &lt;title&gt; | Site</title>"));
        assert!(o.contains("content=\"A &amp; B\""));
        assert!(o.contains("<p>raw & html</p>"));
        assert!(o.contains("<a href=\"/\">Home</a>"));
    }
    #[test]
    fn blocks_ranges_pipelines_and_methods() {
        let mut p = page();
        p.previous = Some(Article {
            title: "Older".into(),
            ..Article::default()
        });
        let o=render("{{- .Article.Date | shortDate -}}|{{if ne .Kind \"empty\"}}{{range $i, $link := .Nav}}{{$i}}={{$link.Title}}{{else}}none{{end}}{{else}}empty{{end}}|{{with .Previous}}{{template \"part\" (.Link \"prev\")}}{{end}}{{define \"part\"}}{{if eq .Rel \"prev\"}}prev:{{end}}{{.Title}}{{end}}",&p).unwrap();
        assert_eq!(o, "02.03|0=Home|prev:Older");
    }
    #[test]
    fn escapes_dynamic_values_and_trusts_body() {
        let mut p = page();
        p.title = "a+b & <x> \"q\"".into();
        assert_eq!(render("{{.Title}}|{{.Article.Body}}|<a title=\"{{.Title}}\">x</a>",&p).unwrap(),"a&#43;b &amp; &lt;x&gt; &#34;q&#34;|<p>raw & html</p>|<a title=\"a&#43;b &amp; &lt;x&gt; &#34;q&#34;\">x</a>");
    }
    #[test]
    fn escapes_dynamic_fragment_urls_like_go_templates() {
        let mut p = page();
        p.book_years = vec![BookYear {
            year: "2024".into(),
            books: [
                "daisy-jones-&-the-six",
                "harry-potter-books-6,7",
                "the-7½-deaths-of-evelyn-hardcastle",
            ]
            .into_iter()
            .map(|id| Book {
                article: Article::default(),
                id: id.into(),
            })
            .collect(),
        }];
        let output = render(
            "{{range .BookYears}}{{range .Books}}<article id=\"{{.ID}}\"><a href=\"#{{.ID}}\">{{.ID}}</a></article>{{end}}{{end}}",
            &p,
        )
        .unwrap();
        assert_eq!(
            output,
            "<article id=\"daisy-jones-&amp;-the-six\"><a href=\"#daisy-jones-%26-the-six\">daisy-jones-&amp;-the-six</a></article><article id=\"harry-potter-books-6,7\"><a href=\"#harry-potter-books-6%2c7\">harry-potter-books-6,7</a></article><article id=\"the-7½-deaths-of-evelyn-hardcastle\"><a href=\"#the-7%c2%bd-deaths-of-evelyn-hardcastle\">the-7½-deaths-of-evelyn-hardcastle</a></article>"
        );
    }

    #[test]
    fn handles_else_if_trim_and_errors() {
        assert_eq!(render("A {{if eq .Kind \"home\"}}home{{else if eq .Kind \"article\"}}post{{else}}other{{end}} B",&page()).unwrap(),"A post B");
        assert_eq!(render("A {{- .Kind -}} B", &page()).unwrap(), "AarticleB");
        assert!(render("{{if .Kind}}open", &page()).is_err());
        assert!(render("{{template \"missing\" .}}", &page())
            .unwrap_err()
            .contains("no such template"));
    }

    #[test]
    fn handles_empty_ranges_and_short_circuit_logic() {
        assert_eq!(
            render("{{if or .Previous .Next}}links{{else}}none{{end}}|{{range .Years}}{{.Year}}{{else}}empty{{end}}|{{or true (index nil 0)}}|{{\"fallback\" | or \"\"}}", &page()).unwrap(),
            "none|empty|true|fallback"
        );
    }

    #[test]
    fn renders_book_fields_and_html_body() {
        let mut page = page();
        page.kind = "books".into();
        page.book_years = vec![BookYear {
            year: "2020".into(),
            books: vec![Book {
                article: Article {
                    title: "Example book".into(),
                    author: "A writer".into(),
                    date: "2020-02-03".into(),
                    body: "<p>Book notes</p>".into(),
                    ..Article::default()
                },
                id: "example-book".into(),
            }],
        }];
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates/layout.html");
        let output = Template::parse_file(path).unwrap().render(&page).unwrap();
        assert!(output.contains("<article class=\"book\" id=\"example-book\">"));
        assert!(output.contains("by A writer · <time datetime=\"2020-02-03\">02.03</time>"));
        assert!(output.contains("<p>Book notes</p>"));
    }
}
