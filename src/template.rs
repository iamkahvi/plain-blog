use crate::content::{Article, Book, BookYear, NavLink, Page, YearGroup};
use chrono::NaiveDate;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// A limited evaluator for the Go template syntax that this project uses.
///
/// It does not implement full `text/template` or `html/template` semantics.
pub struct Template {
    root_name: String,
    root: Vec<Node>,
    definitions: HashMap<String, Vec<Node>>,
    validation: Result<(), String>,
    output_capacity: usize,
}

impl Template {
    /// Read and parse one template file from disk.
    pub fn parse_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let path = path.as_ref();
        let source =
            fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let root_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("template")
            .to_owned();
        let tokens =
            scan_template(&source).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut parser = Parser {
            tokens,
            at: 0,
            range_depth: 0,
        };
        let (nodes, stop) = parser
            .parse_nodes(true)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if stop.is_some() {
            return Err(format!("{}: unexpected block close", path.display()));
        }
        let mut definitions = HashMap::new();
        let root = extract_definitions(nodes, &mut definitions)?;
        definitions.insert(root_name.clone(), root.clone());
        let output_capacity = definitions
            .values()
            .map(|nodes| static_text_size(nodes))
            .fold(0usize, usize::saturating_add);
        let mut validation_context = HtmlContext::default();
        let validation = validate_context_nodes(
            &root,
            &definitions,
            &mut validation_context,
            &mut vec![root_name.clone()],
            0,
        );
        Ok(Self {
            root_name,
            root,
            definitions,
            validation,
            output_capacity,
        })
    }

    /// Render this template with a page as its root data.
    pub fn render(&self, page: &Page) -> Result<String, String> {
        self.validation.clone()?;
        let root = Arc::new(page_value(page));
        let mut env = Env::new(root.clone());
        let mut context = HtmlContext::default();
        let book_body_capacity = if page.kind == "books" {
            page.book_years
                .iter()
                .flat_map(|year| &year.books)
                .map(|book| book.body.len())
                .fold(0usize, usize::saturating_add)
        } else {
            0
        };
        let mut output = String::with_capacity(
            self.output_capacity
                .saturating_add(page.article.body.len())
                .saturating_add(book_body_capacity),
        );
        let mut depth = 0;
        self.render_named(
            &self.root_name,
            &self.root,
            root,
            &mut env,
            &mut context,
            &mut output,
            &mut depth,
        )?;
        if context.mode != Mode::Text {
            return Err(format!(
                "template {:?}: output ends in an incomplete HTML context",
                self.root_name
            ));
        }
        Ok(output)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_named(
        &self,
        name: &str,
        nodes: &[Node],
        data: Arc<Value>,
        env: &mut Env,
        context: &mut HtmlContext,
        output: &mut String,
        depth: &mut usize,
    ) -> Result<(), String> {
        if *depth > 100 {
            return Err(format!(
                "template {name:?}: maximum template call depth exceeded"
            ));
        }
        *depth += 1;
        let old_root = env.root.clone();
        let old_dot = env.dot.clone();
        let old_vars = std::mem::replace(&mut env.vars, vec![HashMap::new()]);
        env.root = data.clone();
        env.dot = data.clone();
        env.vars[0].insert("$".to_owned(), data);
        let result = self
            .render_nodes(nodes, env, context, output, depth)
            .and_then(|flow| {
                if flow == Flow::Normal {
                    Ok(())
                } else {
                    Err("break or continue escaped a range".to_owned())
                }
            });
        env.root = old_root;
        env.dot = old_dot;
        env.vars = old_vars;
        *depth -= 1;
        result.map_err(|error| format!("template {name:?}: {error}"))
    }

    fn render_nodes(
        &self,
        nodes: &[Node],
        env: &mut Env,
        context: &mut HtmlContext,
        output: &mut String,
        depth: &mut usize,
    ) -> Result<Flow, String> {
        for node in nodes {
            match node {
                Node::Text(text) => {
                    context.consume_literal(text, |literal| output.push_str(literal));
                }
                Node::Eval(action) => {
                    if let Some(value) = eval_action(action, env)? {
                        if let Value::SafeHtml(rendered) = &value {
                            if context.mode == Mode::Text {
                                output.push_str(rendered);
                                context.consume_dynamic(rendered);
                                continue;
                            }
                        }
                        let rendered = context.escape_value(&value)?;
                        output.push_str(&rendered);
                        context.consume_dynamic(&rendered);
                    }
                }
                Node::If {
                    branches,
                    otherwise,
                } => {
                    env.push_scope();
                    let mut selected = None;
                    for (condition, body) in branches {
                        if truth(&eval_header(condition, env)?) {
                            selected = Some(body.as_slice());
                            break;
                        }
                    }
                    let body = selected.unwrap_or(otherwise);
                    let result = self.render_nodes(body, env, context, output, depth);
                    env.pop_scope();
                    let flow = result?;
                    if flow != Flow::Normal {
                        return Ok(flow);
                    }
                }
                Node::With {
                    expression,
                    otherwise,
                    body,
                } => {
                    env.push_scope();
                    let value = eval_header(expression, env)?;
                    if truth(&value) {
                        let old_dot = std::mem::replace(&mut env.dot, Arc::new(value));
                        let result = self.render_nodes(body, env, context, output, depth);
                        env.dot = old_dot;
                        env.pop_scope();
                        let flow = result?;
                        if flow != Flow::Normal {
                            return Ok(flow);
                        }
                    } else {
                        let result = self.render_nodes(otherwise, env, context, output, depth);
                        env.pop_scope();
                        let flow = result?;
                        if flow != Flow::Normal {
                            return Ok(flow);
                        }
                    }
                }
                Node::Range {
                    expression,
                    variables,
                    otherwise,
                    body,
                } => {
                    env.push_scope();
                    let value = eval_header(expression, env)?;
                    let entries = range_values(value)?;
                    if entries.is_empty() {
                        let result = self.render_nodes(otherwise, env, context, output, depth);
                        env.pop_scope();
                        let flow = result?;
                        if flow != Flow::Normal {
                            return Ok(flow);
                        }
                        continue;
                    }
                    for (index, item) in entries {
                        let old_dot = std::mem::replace(&mut env.dot, item.clone());
                        if !variables.is_empty() {
                            if variables.len() == 1 {
                                env.assign_shared(&variables[0], item.clone(), true)?;
                            } else {
                                env.assign(&variables[0], index, true)?;
                                env.assign_shared(&variables[1], item, true)?;
                            }
                        }
                        let result = self.render_nodes(body, env, context, output, depth);
                        env.dot = old_dot;
                        match result {
                            Ok(Flow::Normal | Flow::Continue) => {}
                            Ok(Flow::Break) => break,
                            Err(error) => {
                                env.pop_scope();
                                return Err(error);
                            }
                        }
                    }
                    env.pop_scope();
                }
                Node::Template { name, data } => {
                    let name = eval_pipeline(name, env)?;
                    let name = string_value(&name);
                    let target = self
                        .definitions
                        .get(&name)
                        .ok_or_else(|| format!("no such template {name:?}"))?;
                    let data = match data {
                        Some(expression) => eval_pipeline(expression, env)?,
                        None => Value::Null,
                    };
                    self.render_named(&name, target, Arc::new(data), env, context, output, depth)?;
                }
                Node::Break => return Ok(Flow::Break),
                Node::Continue => return Ok(Flow::Continue),
                Node::Define { .. } => {}
            }
        }
        Ok(Flow::Normal)
    }
}

#[derive(Clone, Debug)]
enum Node {
    Text(String),
    Eval(String),
    If {
        branches: Vec<(String, Vec<Node>)>,
        otherwise: Vec<Node>,
    },
    With {
        expression: String,
        body: Vec<Node>,
        otherwise: Vec<Node>,
    },
    Range {
        expression: String,
        variables: Vec<String>,
        body: Vec<Node>,
        otherwise: Vec<Node>,
    },
    Template {
        name: String,
        data: Option<String>,
    },
    Define {
        name: String,
        body: Vec<Node>,
    },
    Break,
    Continue,
}

fn static_text_size(nodes: &[Node]) -> usize {
    nodes
        .iter()
        .map(|node| match node {
            Node::Text(text) => text.len(),
            Node::If {
                branches,
                otherwise,
            } => branches
                .iter()
                .map(|(_, body)| static_text_size(body))
                .fold(0usize, usize::saturating_add)
                .saturating_add(static_text_size(otherwise)),
            Node::With {
                body, otherwise, ..
            }
            | Node::Range {
                body, otherwise, ..
            } => static_text_size(body).saturating_add(static_text_size(otherwise)),
            Node::Define { body, .. } => static_text_size(body),
            Node::Eval(_) | Node::Template { .. } | Node::Break | Node::Continue => 0,
        })
        .fold(0usize, usize::saturating_add)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Normal,
    Break,
    Continue,
}

#[derive(Clone, Debug)]
enum Token {
    Text(String),
    Action(String),
}

#[derive(Clone, Debug)]
enum Stop {
    Else(String),
    End,
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    range_depth: usize,
}

impl Parser {
    fn parse_nodes(&mut self, top_level: bool) -> Result<(Vec<Node>, Option<Stop>), String> {
        let mut nodes = Vec::new();
        while let Some(token) = self.tokens.get(self.at).cloned() {
            self.at += 1;
            match token {
                Token::Text(text) => nodes.push(Node::Text(text)),
                Token::Action(action) => {
                    let action = action.trim();
                    if action == "end" {
                        return Ok((nodes, Some(Stop::End)));
                    }
                    if action == "else" || action.starts_with("else ") {
                        return Ok((nodes, Some(Stop::Else(action[4..].trim().to_owned()))));
                    }
                    if action == "if" || action.starts_with("if ") {
                        nodes.push(self.parse_if(action.strip_prefix("if").unwrap().trim())?);
                    } else if action == "with" || action.starts_with("with ") {
                        nodes.push(self.parse_with(action.strip_prefix("with").unwrap().trim())?);
                    } else if action == "range" || action.starts_with("range ") {
                        nodes.push(self.parse_range(action.strip_prefix("range").unwrap().trim())?);
                    } else if action == "define" || action.starts_with("define ") {
                        if !top_level {
                            return Err("define is only valid at the top level".to_owned());
                        }
                        let rest = action.strip_prefix("define").unwrap().trim();
                        let (name, _) = take_name(rest)?;
                        let (body, stop) = self.parse_nodes(false)?;
                        if !matches!(stop, Some(Stop::End)) {
                            return Err(format!("define {name:?}: missing end"));
                        }
                        nodes.push(Node::Define { name, body });
                    } else if action == "block" || action.starts_with("block ") {
                        let rest = action.strip_prefix("block").unwrap().trim();
                        let (name, tail) = take_name(rest)?;
                        let data = nonempty(tail).map(str::to_owned);
                        let outer_range_depth = self.range_depth;
                        self.range_depth = 0;
                        let body_result = self.parse_nodes(false);
                        self.range_depth = outer_range_depth;
                        let (body, stop) = body_result?;
                        if !matches!(stop, Some(Stop::End)) {
                            return Err(format!("block {name:?}: missing end"));
                        }
                        nodes.push(Node::Define {
                            name: name.clone(),
                            body,
                        });
                        nodes.push(Node::Template {
                            name: format!("\"{name}\""),
                            data,
                        });
                    } else if action.starts_with("template ") {
                        let (name, tail) =
                            take_name(action.strip_prefix("template ").unwrap().trim())?;
                        nodes.push(Node::Template {
                            name: format!("\"{name}\""),
                            data: nonempty(tail).map(str::to_owned),
                        });
                    } else if let Some(command) = action
                        .split(|character: char| character.is_whitespace() || character == '|')
                        .next()
                        .filter(|command| matches!(*command, "break" | "continue"))
                    {
                        if action != command {
                            return Err(format!("{command} does not accept arguments"));
                        }
                        if self.range_depth == 0 {
                            return Err(format!("{command} outside range"));
                        }
                        nodes.push(if command == "break" {
                            Node::Break
                        } else {
                            Node::Continue
                        });
                    } else if action.starts_with("/*") && action.ends_with("*/") {
                        // Template comments have no output.
                    } else if action.is_empty() {
                        // Empty actions have no output.
                    } else {
                        nodes.push(Node::Eval(action.to_owned()));
                    }
                }
            }
        }
        Ok((nodes, None))
    }

    fn parse_if(&mut self, first: &str) -> Result<Node, String> {
        if first.is_empty() {
            return Err("if requires a pipeline".to_owned());
        }
        let mut branches = Vec::new();
        let mut condition = first.to_owned();
        loop {
            let (body, stop) = self.parse_nodes(false)?;
            branches.push((condition, body));
            match stop {
                Some(Stop::End) => {
                    return Ok(Node::If {
                        branches,
                        otherwise: Vec::new(),
                    });
                }
                Some(Stop::Else(rest)) if rest.is_empty() => {
                    let (otherwise, end) = self.parse_nodes(false)?;
                    if !matches!(end, Some(Stop::End)) {
                        return Err("if block: missing end".to_owned());
                    }
                    return Ok(Node::If {
                        branches,
                        otherwise,
                    });
                }
                Some(Stop::Else(rest)) if rest == "if" || rest.starts_with("if ") => {
                    condition = rest.strip_prefix("if").unwrap().trim().to_owned();
                }
                Some(Stop::Else(_)) => return Err("unexpected text after else".to_owned()),
                None => return Err("if block: missing end".to_owned()),
            }
        }
    }

    fn parse_with(&mut self, expression: &str) -> Result<Node, String> {
        if expression.is_empty() {
            return Err("with requires a pipeline".to_owned());
        }
        let (body, stop) = self.parse_nodes(false)?;
        let otherwise = match stop {
            Some(Stop::End) => Vec::new(),
            Some(Stop::Else(rest)) if rest.is_empty() => {
                let (otherwise, end) = self.parse_nodes(false)?;
                if !matches!(end, Some(Stop::End)) {
                    return Err("with block: missing end".to_owned());
                }
                otherwise
            }
            Some(Stop::Else(_)) => return Err("unexpected text after else".to_owned()),
            None => return Err("with block: missing end".to_owned()),
        };
        Ok(Node::With {
            expression: expression.to_owned(),
            body,
            otherwise,
        })
    }

    fn parse_range(&mut self, header: &str) -> Result<Node, String> {
        let (variables, expression) = split_declaration(header);
        if expression.is_empty() {
            return Err("range requires a pipeline".to_owned());
        }
        self.range_depth += 1;
        let body_result = self.parse_nodes(false);
        self.range_depth -= 1;
        let (body, stop) = body_result?;
        let otherwise = match stop {
            Some(Stop::End) => Vec::new(),
            Some(Stop::Else(rest)) if rest.is_empty() => {
                let (otherwise, end) = self.parse_nodes(false)?;
                if !matches!(end, Some(Stop::End)) {
                    return Err("range block: missing end".to_owned());
                }
                otherwise
            }
            Some(Stop::Else(_)) => return Err("unexpected text after else".to_owned()),
            None => return Err("range block: missing end".to_owned()),
        };
        Ok(Node::Range {
            expression,
            variables,
            body,
            otherwise,
        })
    }
}

fn extract_definitions(
    nodes: Vec<Node>,
    definitions: &mut HashMap<String, Vec<Node>>,
) -> Result<Vec<Node>, String> {
    let mut root = Vec::new();
    for node in nodes {
        match node {
            Node::Define { name, body } => {
                if definitions.insert(name.clone(), body).is_some() {
                    return Err(format!("template {name:?} is defined more than once"));
                }
            }
            other => root.push(other),
        }
    }
    Ok(root)
}

fn scan_template(source: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut cursor = 0;
    let mut trim_next = false;
    while let Some(relative) = source[cursor..].find("{{") {
        let open = cursor + relative;
        let mut text = source[cursor..open].to_owned();
        if trim_next {
            text = text.trim_start_matches(char::is_whitespace).to_owned();
            trim_next = false;
        }
        if !text.is_empty() {
            if let Some(Token::Text(previous)) = tokens.last_mut() {
                previous.push_str(&text);
            } else {
                tokens.push(Token::Text(text));
            }
        }

        let trim_left = source.as_bytes().get(open + 2) == Some(&b'-')
            && source
                .as_bytes()
                .get(open + 3)
                .is_some_and(u8::is_ascii_whitespace);
        let action_start = open + if trim_left { 3 } else { 2 };
        if trim_left {
            if let Some(Token::Text(previous)) = tokens.last_mut() {
                let trimmed = previous.trim_end_matches(char::is_whitespace).len();
                previous.truncate(trimmed);
                if previous.is_empty() {
                    tokens.pop();
                }
            }
        }
        let close = find_action_end(source, action_start)?;
        let mut action = source[action_start..close].to_owned();
        let trim_right = action.ends_with('-')
            && action[..action.len() - 1]
                .chars()
                .last()
                .is_some_and(char::is_whitespace);
        if trim_right {
            let hyphen = action.len() - 1;
            let content_end = action[..hyphen].trim_end_matches(char::is_whitespace).len();
            action.truncate(content_end);
            trim_next = true;
        }
        tokens.push(Token::Action(action));
        cursor = close + 2;
    }
    let mut tail = source[cursor..].to_owned();
    if trim_next {
        tail = tail.trim_start_matches(char::is_whitespace).to_owned();
    }
    if !tail.is_empty() {
        if let Some(Token::Text(previous)) = tokens.last_mut() {
            previous.push_str(&tail);
        } else {
            tokens.push(Token::Text(tail));
        }
    }
    Ok(tokens)
}

fn find_action_end(source: &str, start: usize) -> Result<usize, String> {
    let rest = &source[start..];
    if rest.starts_with("/*") {
        let comment_end = rest
            .find("*/}}")
            .ok_or_else(|| "unterminated template comment".to_owned())?;
        return Ok(start + comment_end + 2);
    }
    let bytes = source.as_bytes();
    let mut at = start;
    let mut quote = None;
    let mut escaped = false;
    while at + 1 < bytes.len() {
        let byte = bytes[at];
        if let Some(mark) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' && mark != b'`' {
                escaped = true;
            } else if byte == mark {
                quote = None;
            }
            at += 1;
        } else if matches!(byte, b'"' | b'\'' | b'`') {
            quote = Some(byte);
            at += 1;
        } else if byte == b'}' && bytes[at + 1] == b'}' {
            return Ok(at);
        } else {
            at += 1;
        }
    }
    Err("unterminated template action".to_owned())
}

fn take_name(input: &str) -> Result<(String, &str), String> {
    let input = input.trim_start();
    let words = tokenize_words(input)?;
    let first = words
        .first()
        .ok_or_else(|| "template name is missing".to_owned())?;
    let name = parse_string_literal(first)
        .ok_or_else(|| format!("template name must be a quoted string, got {first:?}"))?;
    let tail = input
        .get(first.len()..)
        .ok_or_else(|| "invalid template name".to_owned())?
        .trim_start();
    Ok((name, tail))
}

fn split_declaration(input: &str) -> (Vec<String>, String) {
    if let Some(at) = find_operator(input, ":=") {
        let left = input[..at].trim();
        let vars = left
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect();
        return (vars, input[at + 2..].trim().to_owned());
    }
    if let Some(at) = find_operator(input, "=") {
        let left = input[..at].trim();
        if left.starts_with('$') {
            let vars = left
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect();
            return (vars, input[at + 1..].trim().to_owned());
        }
    }
    (Vec::new(), input.trim().to_owned())
}

fn find_operator(input: &str, operator: &str) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut at = 0;
    let mut quote = None;
    let mut escaped = false;
    let mut depth = 0usize;
    while at + operator.len() <= bytes.len() {
        let byte = bytes[at];
        if let Some(mark) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' && mark != b'`' {
                escaped = true;
            } else if byte == mark {
                quote = None;
            }
            at += 1;
        } else if matches!(byte, b'"' | b'\'' | b'`') {
            quote = Some(byte);
            at += 1;
        } else if byte == b'(' {
            depth += 1;
            at += 1;
        } else if byte == b')' {
            depth = depth.saturating_sub(1);
            at += 1;
        } else if depth == 0
            && bytes
                .get(at..)
                .is_some_and(|rest| rest.starts_with(operator.as_bytes()))
        {
            return Some(at);
        } else {
            at += 1;
        }
    }
    None
}

fn split_pipeline(input: &str) -> Result<Vec<&str>, String> {
    let bytes = input.as_bytes();
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut at = 0;
    let mut quote = None;
    let mut escaped = false;
    let mut depth = 0usize;
    while at < bytes.len() {
        let byte = bytes[at];
        if let Some(mark) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' && mark != b'`' {
                escaped = true;
            } else if byte == mark {
                quote = None;
            }
        } else if matches!(byte, b'"' | b'\'' | b'`') {
            quote = Some(byte);
        } else if byte == b'(' {
            depth += 1;
        } else if byte == b')' {
            depth = depth.saturating_sub(1);
        } else if byte == b'|' && depth == 0 {
            pieces.push(input[start..at].trim());
            start = at + 1;
        }
        at += 1;
    }
    if quote.is_some() || depth != 0 {
        return Err("unclosed quote or parenthesis in pipeline".to_owned());
    }
    pieces.push(input[start..].trim());
    Ok(pieces)
}

fn tokenize_words(input: &str) -> Result<Vec<&str>, String> {
    let bytes = input.as_bytes();
    let mut words = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at == bytes.len() {
            break;
        }
        let start = at;
        let mut quote = None;
        let mut escaped = false;
        let mut depth = 0usize;
        while at < bytes.len() {
            let byte = bytes[at];
            if let Some(mark) = quote {
                if escaped {
                    escaped = false;
                } else if byte == b'\\' && mark != b'`' {
                    escaped = true;
                } else if byte == mark {
                    quote = None;
                }
                at += 1;
            } else if matches!(byte, b'"' | b'\'' | b'`') {
                quote = Some(byte);
                at += 1;
            } else if byte == b'(' {
                depth += 1;
                at += 1;
            } else if byte == b')' {
                depth = depth.saturating_sub(1);
                at += 1;
            } else if byte.is_ascii_whitespace() && depth == 0 {
                break;
            } else {
                at += 1;
            }
        }
        if quote.is_some() || depth != 0 {
            return Err(format!("invalid expression near {:?}", &input[start..]));
        }
        words.push(&input[start..at]);
    }
    Ok(words)
}

fn nonempty(input: &str) -> Option<&str> {
    (!input.trim().is_empty()).then_some(input.trim())
}

fn parse_string_literal(token: &str) -> Option<String> {
    let bytes = token.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    match bytes[0] {
        b'`' if bytes[bytes.len() - 1] == b'`' => Some(token[1..token.len() - 1].to_owned()),
        b'"' | b'\'' if bytes[bytes.len() - 1] == bytes[0] => {
            unquote(&token[1..token.len() - 1]).ok()
        }
        _ => None,
    }
}

fn unquote(input: &str) -> Result<String, String> {
    let mut output = String::new();
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        let escaped = chars
            .next()
            .ok_or_else(|| "trailing escape in string".to_owned())?;
        match escaped {
            'a' => output.push('\u{0007}'),
            'b' => output.push('\u{0008}'),
            'f' => output.push('\u{000c}'),
            'n' => output.push('\n'),
            'r' => output.push('\r'),
            't' => output.push('\t'),
            'v' => output.push('\u{000b}'),
            '\\' => output.push('\\'),
            '"' => output.push('"'),
            '\'' => output.push('\''),
            'x' => output.push(read_hex(&mut chars, 2)?),
            'u' => output.push(read_hex(&mut chars, 4)?),
            'U' => output.push(read_hex(&mut chars, 8)?),
            other => return Err(format!("unknown string escape \\{other}")),
        }
    }
    Ok(output)
}

fn read_hex(chars: &mut impl Iterator<Item = char>, digits: usize) -> Result<char, String> {
    let mut value = 0u32;
    for _ in 0..digits {
        let ch = chars
            .next()
            .ok_or_else(|| "short hexadecimal escape".to_owned())?;
        value = value * 16
            + ch.to_digit(16)
                .ok_or_else(|| "invalid hexadecimal escape".to_owned())?;
    }
    char::from_u32(value).ok_or_else(|| "invalid Unicode escape".to_owned())
}

#[derive(Clone, Debug)]
enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    SafeHtml(Arc<String>),
    List(Arc<Vec<Value>>),
    Object(Arc<Vec<(String, Value)>>),
    Function(String),
    Method(String, Box<Value>),
}

impl Value {
    fn string(value: impl Into<String>) -> Self {
        Self::String(value.into())
    }
}

fn page_value(page: &Page) -> Value {
    object([
        ("Title", Value::string(&page.title)),
        ("Kind", Value::string(&page.kind)),
        ("SiteTitle", Value::string(&page.site_title)),
        ("WritingURL", Value::string(&page.writing_url)),
        ("Description", Value::string(&page.description)),
        ("Canonical", Value::string(&page.canonical)),
        (
            "Nav",
            Value::List(Arc::new(page.nav.iter().map(nav_value).collect())),
        ),
        ("Article", article_value(&page.article)),
        (
            "Previous",
            page.previous
                .as_ref()
                .map(article_value)
                .unwrap_or(Value::Null),
        ),
        (
            "Next",
            page.next.as_ref().map(article_value).unwrap_or(Value::Null),
        ),
        (
            "Years",
            Value::List(Arc::new(page.years.iter().map(year_value).collect())),
        ),
        (
            "BookYears",
            Value::List(Arc::new(
                page.book_years.iter().map(book_year_value).collect(),
            )),
        ),
    ])
}

fn article_value(article: &Article) -> Value {
    object([
        ("Title", Value::string(&article.title)),
        ("Description", Value::string(&article.description)),
        ("Date", Value::string(&article.date)),
        ("URL", Value::string(&article.url)),
        ("Substack", Value::string(&article.substack)),
        ("Author", Value::string(&article.author)),
        ("Permalink", Value::string(&article.permalink)),
        ("Render", Value::string(&article.render)),
        (
            "Published",
            article.published.map(Value::Bool).unwrap_or(Value::Null),
        ),
        ("Body", Value::SafeHtml(Arc::new(article.body.clone()))),
    ])
}

fn nav_value(link: &NavLink) -> Value {
    object([
        ("Title", Value::string(&link.title)),
        ("URL", Value::string(&link.url)),
    ])
}

fn year_value(year: &YearGroup) -> Value {
    object([
        ("Year", Value::string(&year.year)),
        (
            "Articles",
            Value::List(Arc::new(year.articles.iter().map(article_value).collect())),
        ),
    ])
}

fn book_year_value(year: &BookYear) -> Value {
    object([
        ("Year", Value::string(&year.year)),
        (
            "Books",
            Value::List(Arc::new(year.books.iter().map(book_value).collect())),
        ),
    ])
}

fn book_value(book: &Book) -> Value {
    let mut fields = match article_value(book) {
        Value::Object(fields) => fields.as_ref().clone(),
        _ => unreachable!(),
    };
    fields.push(("ID".to_owned(), Value::string(&book.id)));
    Value::Object(Arc::new(fields))
}

fn object<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Object(Arc::new(
        fields
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    ))
}

struct Env {
    root: Arc<Value>,
    dot: Arc<Value>,
    vars: Vec<HashMap<String, Arc<Value>>>,
}

impl Env {
    fn new(root: Arc<Value>) -> Self {
        let mut first = HashMap::new();
        first.insert("$".to_owned(), root.clone());
        Self {
            root: root.clone(),
            dot: root,
            vars: vec![first],
        }
    }

    fn push_scope(&mut self) {
        self.vars.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        if self.vars.len() > 1 {
            self.vars.pop();
        }
    }

    fn variable(&self, name: &str) -> Option<Arc<Value>> {
        self.vars
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).cloned())
    }

    fn assign(&mut self, name: &str, value: Value, declaration: bool) -> Result<(), String> {
        self.assign_shared(name, Arc::new(value), declaration)
    }

    fn assign_shared(
        &mut self,
        name: &str,
        value: Arc<Value>,
        declaration: bool,
    ) -> Result<(), String> {
        if !name.starts_with('$') {
            return Err(format!("invalid variable name {name:?}"));
        }
        if declaration {
            self.vars
                .last_mut()
                .expect("variable scope exists")
                .insert(name.to_owned(), value);
            return Ok(());
        }
        for scope in self.vars.iter_mut().rev() {
            if scope.contains_key(name) {
                scope.insert(name.to_owned(), value);
                return Ok(());
            }
        }
        Err(format!("undefined variable {name}"))
    }
}

fn eval_action(action: &str, env: &mut Env) -> Result<Option<Value>, String> {
    if let Some((variables, declaration, expression)) = action_assignment(action) {
        let value = eval_pipeline(&expression, env)?;
        assign_values(env, &variables, declaration, value)?;
        return Ok(None);
    }
    eval_pipeline(action, env).map(Some)
}

fn eval_header(header: &str, env: &mut Env) -> Result<Value, String> {
    // Go permits a declaration and a test, separated by a semicolon.
    if let Some(at) = find_operator(header, ";") {
        let declaration = header[..at].trim();
        if let Some((variables, is_declaration, expression)) = action_assignment(declaration) {
            let value = eval_pipeline(&expression, env)?;
            assign_values(env, &variables, is_declaration, value)?;
        }
        return eval_pipeline(header[at + 1..].trim(), env);
    }
    if let Some((variables, declaration, expression)) = action_assignment(header) {
        let value = eval_pipeline(&expression, env)?;
        assign_values(env, &variables, declaration, value.clone())?;
        return Ok(value);
    }
    eval_pipeline(header, env)
}

fn action_assignment(action: &str) -> Option<(Vec<String>, bool, String)> {
    let declaration_at = find_operator(action, ":=");
    let assign_at = declaration_at.or_else(|| find_operator(action, "="));
    let at = assign_at?;
    let op_len = if declaration_at.is_some() { 2 } else { 1 };
    let left = action[..at].trim();
    if !left.starts_with('$') {
        return None;
    }
    let variables: Vec<String> = left
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    if variables.is_empty() {
        return None;
    }
    Some((
        variables,
        op_len == 2,
        action[at + op_len..].trim().to_owned(),
    ))
}

fn assign_values(
    env: &mut Env,
    variables: &[String],
    declaration: bool,
    value: Value,
) -> Result<(), String> {
    if variables.len() > 1 {
        let values = match value {
            Value::List(values) => values,
            _ => return Err("multiple variables require a two-value range".to_owned()),
        };
        for (index, variable) in variables.iter().enumerate() {
            env.assign(
                variable,
                values.get(index).cloned().unwrap_or(Value::Null),
                declaration,
            )?;
        }
    } else {
        env.assign(&variables[0], value, declaration)?;
    }
    Ok(())
}

fn eval_pipeline(input: &str, env: &Env) -> Result<Value, String> {
    let simple = input.trim();
    if !simple.is_empty()
        && !simple.bytes().any(|byte| {
            byte.is_ascii_whitespace() || matches!(byte, b'|' | b'(' | b')' | b'\'' | b'"' | b'`')
        })
    {
        let value = eval_atom(simple, env)?;
        return match value {
            Value::Function(name) => call_function(&name, Vec::new()),
            Value::Method(name, receiver) => call_method(&name, *receiver, Vec::new()),
            value => Ok(value),
        };
    }
    let commands = split_pipeline(input)?;
    let mut previous = None;
    for command in commands {
        let words = tokenize_words(command)?;
        if words.is_empty() {
            return Err("empty pipeline command".to_owned());
        }
        let first = eval_atom(words[0], env)?;
        if let Value::Function(name) = &first {
            if matches!(name.as_str(), "and" | "or") {
                previous = Some(eval_logic(name, &words[1..], previous.take(), env)?);
                continue;
            }
        }
        let mut args = words[1..]
            .iter()
            .map(|word| eval_atom(word, env))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(value) = previous.take() {
            args.push(value);
        }
        previous = Some(match first {
            Value::Function(name) => call_function(&name, args)?,
            Value::Method(name, receiver) => call_method(&name, *receiver, args)?,
            _ if args.is_empty() => first,
            _ => return Err("cannot pass arguments to a non-function".to_owned()),
        });
    }
    previous.ok_or_else(|| "empty pipeline".to_owned())
}

fn eval_logic(
    name: &str,
    arguments: &[&str],
    previous: Option<Value>,
    env: &Env,
) -> Result<Value, String> {
    let is_and = name == "and";
    let mut last = None;
    for argument in arguments {
        let value = eval_atom(argument, env)?;
        let is_decisive = if is_and {
            !truth(&value)
        } else {
            truth(&value)
        };
        if is_decisive {
            return Ok(value);
        }
        last = Some(value);
    }
    if let Some(value) = previous {
        let is_decisive = if is_and {
            !truth(&value)
        } else {
            truth(&value)
        };
        if is_decisive {
            return Ok(value);
        }
        last = Some(value);
    }
    last.ok_or_else(|| format!("{name} requires at least one argument"))
}

fn eval_atom(token: &str, env: &Env) -> Result<Value, String> {
    if token.starts_with('(') && token.ends_with(')') {
        return eval_pipeline(&token[1..token.len() - 1], env);
    }
    if let Some(value) = parse_string_literal(token) {
        return Ok(Value::String(value));
    }
    match token {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        "nil" => return Ok(Value::Null),
        "." => return Ok((*env.dot).clone()),
        _ => {}
    }
    if let Ok(value) = token.parse::<i64>() {
        return Ok(Value::Int(value));
    }
    if token.contains('.') {
        if let Ok(value) = token.parse::<f64>() {
            return Ok(Value::Float(value));
        }
    }
    if token.starts_with('.') || token.starts_with('$') {
        return eval_path(token, env);
    }
    if is_function(token) {
        return Ok(Value::Function(token.to_owned()));
    }
    Err(format!("unknown identifier {token:?}"))
}

fn is_function(name: &str) -> bool {
    matches!(
        name,
        "shortDate"
            | "date"
            | "eq"
            | "ne"
            | "ge"
            | "gt"
            | "le"
            | "lt"
            | "or"
            | "and"
            | "not"
            | "len"
            | "index"
            | "print"
            | "printf"
            | "html"
            | "js"
            | "urlquery"
            | "println"
            | "call"
    )
}

fn eval_path(path: &str, env: &Env) -> Result<Value, String> {
    if let Some(rest) = path.strip_prefix("$.") {
        return eval_path_fields(&env.root, rest);
    }
    if path == "$" {
        return Ok((*env.root).clone());
    }
    if let Some(rest) = path.strip_prefix('$') {
        let (variable, rest) = match rest.split_once('.') {
            Some((variable, rest)) => (format!("${variable}"), rest),
            None => (format!("${rest}"), ""),
        };
        let value = env
            .variable(&variable)
            .ok_or_else(|| format!("undefined variable {variable}"))?;
        return eval_path_fields(&value, rest);
    }
    eval_path_fields(&env.dot, path.strip_prefix('.').unwrap_or(""))
}

fn eval_path_fields(value: &Value, rest: &str) -> Result<Value, String> {
    if rest.is_empty() {
        return Ok(value.clone());
    }
    let mut fields = rest.split('.').peekable();
    let mut current = value;
    while let Some(field) = fields.next() {
        if field == "Link" {
            if let Some(next) = fields.peek() {
                return Err(format!("can't evaluate field {next}"));
            }
            return Ok(Value::Method(field.to_owned(), Box::new(current.clone())));
        }
        current = get_field(current, field)?;
    }
    Ok(current.clone())
}

fn get_field<'a>(value: &'a Value, field: &str) -> Result<&'a Value, String> {
    match value {
        Value::Object(fields) => fields
            .iter()
            .find(|(name, _)| name == field)
            .map(|(_, value)| value)
            .ok_or_else(|| format!("can't evaluate field {field} on object")),
        Value::Null => Err(format!("can't evaluate field {field} on nil")),
        _ => Err(format!("can't evaluate field {field}")),
    }
}

fn call_method(name: &str, receiver: Value, args: Vec<Value>) -> Result<Value, String> {
    match name {
        "Link" if args.len() == 1 => {
            let mut fields = match receiver {
                Value::Object(fields) => fields.as_ref().clone(),
                _ => return Err("Link method requires an article".to_owned()),
            };
            fields.push(("Rel".to_owned(), Value::String(string_value(&args[0]))));
            Ok(Value::Object(Arc::new(fields)))
        }
        "Link" => Err("Link method requires one argument".to_owned()),
        _ => Err(format!("unknown method {name}")),
    }
}

fn call_function(name: &str, mut args: Vec<Value>) -> Result<Value, String> {
    match name {
        "shortDate" => {
            let value = require_string(name, &args, 1)?;
            let bytes = value.as_bytes();
            if bytes.len() < 10 {
                return Err("shortDate: string is too short".to_owned());
            }
            let month = value
                .get(5..7)
                .ok_or_else(|| "shortDate: invalid UTF-8 boundary".to_owned())?;
            let day = value
                .get(8..10)
                .ok_or_else(|| "shortDate: invalid UTF-8 boundary".to_owned())?;
            Ok(Value::String(format!("{month}.{day}")))
        }
        "date" => {
            let value = require_string(name, &args, 1)?;
            let date = NaiveDate::parse_from_str(&value, "%Y-%m-%d")
                .map_err(|error| format!("date: {error}"))?;
            Ok(Value::String(
                date.format("%B %-d, %Y").to_string().to_lowercase(),
            ))
        }
        "eq" => {
            if args.len() < 2 {
                return Err("eq requires at least two arguments".to_owned());
            }
            for value in &args[1..] {
                if equal(&args[0], value)? {
                    return Ok(Value::Bool(true));
                }
            }
            Ok(Value::Bool(false))
        }
        "ne" | "ge" | "gt" | "le" | "lt" => {
            require_count(name, &args, 2)?;
            let ordering = compare(&args[0], &args[1])?;
            let result = match name {
                "ne" => ordering != std::cmp::Ordering::Equal,
                "ge" => ordering != std::cmp::Ordering::Less,
                "gt" => ordering == std::cmp::Ordering::Greater,
                "le" => ordering != std::cmp::Ordering::Greater,
                _ => ordering == std::cmp::Ordering::Less,
            };
            Ok(Value::Bool(result))
        }
        "not" => {
            require_count(name, &args, 1)?;
            Ok(Value::Bool(!truth(&args[0])))
        }
        "and" => {
            if args.is_empty() {
                return Err("and requires at least one argument".to_owned());
            }
            let mut last = Value::Bool(true);
            for value in args {
                if !truth(&value) {
                    return Ok(value);
                }
                last = value;
            }
            Ok(last)
        }
        "or" => {
            if args.is_empty() {
                return Err("or requires at least one argument".to_owned());
            }
            let mut last = Value::Bool(false);
            for value in args {
                if truth(&value) {
                    return Ok(value);
                }
                last = value;
            }
            Ok(last)
        }
        "len" => {
            require_count(name, &args, 1)?;
            let length = match &args[0] {
                Value::String(value) => value.len(),
                Value::SafeHtml(value) => value.len(),
                Value::List(values) => values.len(),
                Value::Object(fields) => fields.len(),
                Value::Null => return Err("len of nil".to_owned()),
                _ => return Err("len requires a string, array, slice, or map".to_owned()),
            };
            Ok(Value::Int(length as i64))
        }
        "index" => index_values(&args),
        "print" => Ok(Value::String(go_print(&args))),
        "println" => Ok(Value::String(format!("{}\n", go_print(&args)))),
        "printf" => printf_values(&args),
        "call" => {
            if args.is_empty() {
                return Err("call requires a function".to_owned());
            }
            let function = args.remove(0);
            match function {
                Value::Function(function) => call_function(&function, args),
                Value::Method(method, receiver) => call_method(&method, *receiver, args),
                _ => Err("call requires a function value".to_owned()),
            }
        }
        "html" => {
            require_count(name, &args, 1)?;
            Ok(Value::String(escape_html(&display(&args[0]))))
        }
        "js" => {
            require_count(name, &args, 1)?;
            Ok(Value::String(escape_js_string(&display(&args[0]))))
        }
        "urlquery" => {
            require_count(name, &args, 1)?;
            Ok(Value::String(url_query(&display(&args[0]))))
        }
        _ => Err(format!("unknown function {name}")),
    }
}

fn require_count(name: &str, args: &[Value], count: usize) -> Result<(), String> {
    if args.len() == count {
        Ok(())
    } else {
        Err(format!(
            "{name} requires {count} argument(s), got {}",
            args.len()
        ))
    }
}

fn require_string(name: &str, args: &[Value], count: usize) -> Result<String, String> {
    require_count(name, args, count)?;
    match &args[0] {
        Value::String(value) => Ok(value.clone()),
        other => Err(format!(
            "{name} requires a string, got {}",
            type_name(other)
        )),
    }
}

fn equal(left: &Value, right: &Value) -> Result<bool, String> {
    Ok(match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Int(a), Value::Float(b)) => (*a as f64) == *b,
        (Value::Float(a), Value::Int(b)) => *a == (*b as f64),
        (Value::String(a), Value::String(b)) => a == b,
        (Value::SafeHtml(a), Value::SafeHtml(b)) => a == b,
        (Value::String(a), Value::SafeHtml(b)) => a == b.as_str(),
        (Value::SafeHtml(a), Value::String(b)) => a.as_str() == b,
        (Value::List(_), _)
        | (Value::Object(_), _)
        | (_, Value::List(_))
        | (_, Value::Object(_)) => return Err("cannot compare an uncomparable value".to_owned()),
        _ => false,
    })
}

fn compare(left: &Value, right: &Value) -> Result<std::cmp::Ordering, String> {
    use std::cmp::Ordering;
    match (left, right) {
        (Value::String(a), Value::String(b)) => Ok(a.cmp(b)),
        (Value::SafeHtml(a), Value::SafeHtml(b)) => Ok(a.cmp(b)),
        (Value::String(a), Value::SafeHtml(b)) => Ok(a.as_str().cmp(b.as_str())),
        (Value::SafeHtml(a), Value::String(b)) => Ok(a.as_str().cmp(b)),
        (Value::Int(a), Value::Int(b)) => Ok(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a
            .partial_cmp(b)
            .ok_or_else(|| "cannot compare NaN".to_owned()),
        (Value::Int(a), Value::Float(b)) => (*a as f64)
            .partial_cmp(b)
            .ok_or_else(|| "cannot compare NaN".to_owned()),
        (Value::Float(a), Value::Int(b)) => a
            .partial_cmp(&(*b as f64))
            .ok_or_else(|| "cannot compare NaN".to_owned()),
        (Value::Bool(a), Value::Bool(b)) => Ok(a.cmp(b)),
        (Value::Null, Value::Null) => Ok(Ordering::Equal),
        _ => Err(format!(
            "incompatible comparison: {} and {}",
            type_name(left),
            type_name(right)
        )),
    }
}

fn index_values(args: &[Value]) -> Result<Value, String> {
    if args.len() < 2 {
        return Err("index requires a collection and an index".to_owned());
    }
    let mut value = &args[0];
    for (offset, index) in args[1..].iter().enumerate() {
        value = match (value, index) {
            (Value::List(values), Value::Int(index)) => {
                let index: usize = (*index).try_into().map_err(|_| "index out of range")?;
                values
                    .get(index)
                    .ok_or_else(|| "index out of range".to_owned())?
            }
            (Value::Object(fields), Value::String(key)) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value)
                .ok_or_else(|| format!("map has no key {key:?}"))?,
            (Value::String(text), Value::Int(index)) => {
                let byte = *index as usize;
                let character = text
                    .as_bytes()
                    .get(byte)
                    .ok_or_else(|| "string index out of range".to_owned())?;
                if offset + 1 != args.len() - 1 {
                    return Err("index requires a slice index or map key".to_owned());
                }
                return Ok(Value::Int(i64::from(*character)));
            }
            _ => return Err("index requires a slice index or map key".to_owned()),
        };
    }
    Ok(value.clone())
}

fn go_print(values: &[Value]) -> String {
    let mut out = String::new();
    for (index, value) in values.iter().enumerate() {
        if index > 0
            && !matches!(values[index - 1], Value::String(_) | Value::SafeHtml(_))
            && !matches!(value, Value::String(_) | Value::SafeHtml(_))
        {
            out.push(' ');
        }
        out.push_str(&display(value));
    }
    out
}

fn printf_values(args: &[Value]) -> Result<Value, String> {
    if args.is_empty() {
        return Err("printf requires a format string".to_owned());
    }
    let format = string_value(&args[0]);
    let mut values = args[1..].iter();
    let mut out = String::new();
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let Some(specifier) = chars.next() else {
            out.push('%');
            break;
        };
        if specifier == '%' {
            out.push('%');
            continue;
        }
        let value = values
            .next()
            .ok_or_else(|| "printf has too few arguments".to_owned())?;
        out.push_str(&match specifier {
            's' | 'v' => display(value),
            'q' => format!("{:?}", display(value)),
            'd' => match value {
                Value::Int(value) => value.to_string(),
                _ => display(value),
            },
            't' => match value {
                Value::Bool(value) => value.to_string(),
                _ => display(value),
            },
            'f' => match value {
                Value::Int(value) => format!("{value:.6}"),
                Value::Float(value) => format!("{value:.6}"),
                _ => display(value),
            },
            other => format!("%{other}"),
        });
    }
    if values.next().is_some() {
        return Err("printf has too many arguments".to_owned());
    }
    Ok(Value::String(out))
}

fn type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "nil",
        Value::Bool(_) => "bool",
        Value::Int(_) => "int",
        Value::Float(_) => "float64",
        Value::String(_) => "string",
        Value::SafeHtml(_) => "HTML",
        Value::List(_) => "slice",
        Value::Object(_) => "struct",
        Value::Function(_) => "function",
        Value::Method(_, _) => "method",
    }
}

fn display(value: &Value) -> String {
    match value {
        Value::Null => "<nil>".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) => value.to_string(),
        Value::String(value) => value.clone(),
        Value::SafeHtml(value) => value.as_str().to_owned(),
        Value::List(values) => format!(
            "[{}]",
            values.iter().map(display).collect::<Vec<_>>().join(" ")
        ),
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by(|left, right| left.0.cmp(&right.0));
            format!(
                "map[{}]",
                fields
                    .into_iter()
                    .map(|(name, value)| format!("{name}:{}", display(value)))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        }
        Value::Function(name) => name.to_string(),
        Value::Method(name, _) => name.to_string(),
    }
}

fn string_value(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::SafeHtml(value) => value.as_str().to_owned(),
        _ => display(value),
    }
}

fn truth(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Int(value) => *value != 0,
        Value::Float(value) => *value != 0.0,
        Value::String(value) => !value.is_empty(),
        Value::SafeHtml(value) => !value.is_empty(),
        Value::List(values) => !values.is_empty(),
        Value::Object(fields) => !fields.is_empty(),
        Value::Function(_) | Value::Method(_, _) => true,
    }
}

fn range_values(value: Value) -> Result<Vec<(Value, Arc<Value>)>, String> {
    let kind = type_name(&value);
    match value {
        Value::List(values) => Ok(values
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, value)| (Value::Int(index as i64), Arc::new(value)))
            .collect()),
        Value::Object(fields) => {
            let mut fields = fields.as_ref().clone();
            fields.sort_by(|left, right| left.0.cmp(&right.0));
            Ok(fields
                .into_iter()
                .map(|(key, value)| (Value::String(key), Arc::new(value)))
                .collect())
        }
        Value::Int(length) if length >= 0 => Ok((0..length)
            .map(|index| (Value::Int(index), Arc::new(Value::Int(index))))
            .collect()),
        Value::Null => Ok(Vec::new()),
        _ => Err(format!("range can't iterate over {kind}")),
    }
}

fn escape_html(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for ch in value.chars() {
        output.push_str(match ch {
            '&' => "&amp;",
            '+' => "&#43;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&#34;",
            '\'' => "&#39;",
            _ => {
                output.push(ch);
                continue;
            }
        });
    }
    output
}

fn escape_attr(value: &str, unquoted: bool) -> String {
    let mut output = escape_html(value);
    if unquoted {
        output = output
            .replace(' ', "&#32;")
            .replace('\t', "&#9;")
            .replace('\n', "&#10;")
            .replace('\r', "&#13;")
            .replace('`', "&#96;")
            .replace('=', "&#61;");
    }
    output
}

fn escape_js_string(value: &str) -> String {
    let mut output = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => output.push_str("\\\\"),
            '"' => output.push_str("\\u0022"),
            '\'' => output.push_str("\\u0027"),
            '`' => output.push_str("\\u0060"),
            '+' => output.push_str("\\u002b"),
            '/' => output.push_str("\\/"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{000b}' => output.push_str("\\u000b"),
            '\u{000c}' => output.push_str("\\f"),
            '<' => output.push_str("\\u003c"),
            '>' => output.push_str("\\u003e"),
            '&' => output.push_str("\\u0026"),
            '\u{2028}' => output.push_str("\\u2028"),
            '\u{2029}' => output.push_str("\\u2029"),
            c if c.is_control() => output.push_str(&format!("\\u{:04x}", c as u32)),
            c => output.push(c),
        }
    }
    output
}

fn js_expression(value: &Value) -> Result<String, String> {
    match value {
        Value::String(value) => Ok(format!("\"{}\"", escape_js_string(value))),
        Value::SafeHtml(value) => Ok(format!("\"{}\"", escape_js_string(value))),
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => Ok(display(value)),
        Value::Null => Ok("null".to_owned()),
        Value::List(_) | Value::Object(_) => js_json(value),
        Value::Function(_) | Value::Method(_, _) => Err(format!(
            "cannot serialize {} as a JavaScript value",
            type_name(value)
        )),
    }
}

fn js_json(value: &Value) -> Result<String, String> {
    match value {
        Value::Null => Ok("null".to_owned()),
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => Ok(display(value)),
        Value::String(value) => Ok(json_string(value)),
        Value::SafeHtml(value) => Ok(json_string(value)),
        Value::List(values) => Ok(format!(
            "[{}]",
            values
                .iter()
                .map(js_json)
                .collect::<Result<Vec<_>, _>>()?
                .join(",")
        )),
        Value::Object(fields) => {
            let fields = fields
                .iter()
                .map(|(name, value)| Ok(format!("{}:{}", json_string(name), js_json(value)?)))
                .collect::<Result<Vec<_>, String>>()?;
            Ok(format!("{{{}}}", fields.join(",")))
        }
        Value::Function(_) | Value::Method(_, _) => Err(format!(
            "cannot serialize {} as a JavaScript value",
            type_name(value)
        )),
    }
}

fn json_string(value: &str) -> String {
    let mut output = String::with_capacity(value.len() + 2);
    output.push('"');
    for ch in value.chars() {
        match ch {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\u{0008}' => output.push_str("\\b"),
            '\u{000c}' => output.push_str("\\f"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '<' => output.push_str("\\u003c"),
            '>' => output.push_str("\\u003e"),
            '&' => output.push_str("\\u0026"),
            '\u{2028}' => output.push_str("\\u2028"),
            '\u{2029}' => output.push_str("\\u2029"),
            ch if ch.is_control() => output.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => output.push(ch),
        }
    }
    output.push('"');
    output
}

fn escape_js_in_quote(value: &Value, quote: char) -> String {
    let text = string_value(value);
    if quote == '`' {
        text.chars()
            .map(|ch| match ch {
                '$' => "\\u0024".to_owned(),
                '{' => "\\u007b".to_owned(),
                '}' => "\\u007d".to_owned(),
                other => escape_js_string(&other.to_string()),
            })
            .collect()
    } else {
        escape_js_string(&text)
    }
}

fn escape_css(value: &Value, quote: Option<char>) -> String {
    let text = string_value(value);
    if quote.is_some() {
        let text = if is_safe_url(&text) {
            text
        } else {
            "#ZgotmplZ".to_owned()
        };
        css_string_escape(&text)
    } else {
        css_value_filter(&text)
    }
}

fn css_string_escape(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut output = String::with_capacity(value.len());
    for (index, ch) in chars.iter().copied().enumerate() {
        let replacement = match ch {
            '\0' => Some("\\0"),
            '\t' => Some("\\9"),
            '\n' => Some("\\a"),
            '\u{000c}' => Some("\\c"),
            '\r' => Some("\\d"),
            '"' => Some("\\22"),
            '&' => Some("\\26"),
            '\'' => Some("\\27"),
            '(' => Some("\\28"),
            ')' => Some("\\29"),
            '+' => Some("\\2b"),
            '/' => Some("\\2f"),
            ':' => Some("\\3a"),
            ';' => Some("\\3b"),
            '<' => Some("\\3c"),
            '>' => Some("\\3e"),
            '\\' => Some("\\\\"),
            '{' => Some("\\7b"),
            '}' => Some("\\7d"),
            c if c.is_control() => None,
            _ => {
                output.push(ch);
                continue;
            }
        };
        let replacement = replacement
            .map(str::to_owned)
            .unwrap_or_else(|| format!("\\{:x}", ch as u32));
        output.push_str(&replacement);
        let next = chars.get(index + 1).copied();
        if replacement != "\\\\"
            && (next.is_none()
                || next.is_some_and(|next| {
                    next.is_ascii_hexdigit()
                        || matches!(next, '\t' | '\n' | '\u{000c}' | '\r' | ' ')
                }))
        {
            output.push(' ');
        }
    }
    output
}

fn css_value_filter(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut identifier = Vec::new();
    for (index, byte) in bytes.iter().copied().enumerate() {
        if matches!(
            byte,
            0 | b'\"'
                | b'\''
                | b'('
                | b')'
                | b'/'
                | b';'
                | b'@'
                | b'['
                | b'\\'
                | b']'
                | b'`'
                | b'{'
                | b'}'
                | b'<'
                | b'>'
        ) {
            return "ZgotmplZ".to_owned();
        }
        if byte == b'-' && index != 0 && bytes[index - 1] == b'-' {
            return "ZgotmplZ".to_owned();
        }
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            identifier.push(byte.to_ascii_lowercase());
        }
    }
    let identifier = String::from_utf8_lossy(&identifier);
    if identifier.contains("expression") || identifier.contains("mozbinding") {
        "ZgotmplZ".to_owned()
    } else {
        value.to_owned()
    }
}

fn is_safe_url(value: &str) -> bool {
    if let Some((scheme, _)) = value.split_once(':') {
        if !scheme.contains('/') {
            return matches!(
                scheme.to_ascii_lowercase().as_str(),
                "http" | "https" | "mailto"
            );
        }
    }
    true
}

fn url_filter(value: &str) -> String {
    if !is_safe_url(value) {
        "#ZgotmplZ".to_owned()
    } else {
        value.to_owned()
    }
}

fn url_query(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn url_component(value: &str) -> String {
    let mut output = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02x}"));
        }
    }
    output
}

fn url_normalize(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = String::with_capacity(value.len());
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        let allowed = byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_'
                    | b'.'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'*'
                    | b'+'
                    | b','
                    | b'/'
                    | b':'
                    | b';'
                    | b'='
                    | b'?'
                    | b'@'
                    | b'#'
                    | b'['
                    | b']'
            );
        if allowed
            || byte == b'%'
                && at + 2 < bytes.len()
                && bytes[at + 1].is_ascii_hexdigit()
                && bytes[at + 2].is_ascii_hexdigit()
        {
            output.push(byte as char);
        } else {
            output.push_str(&format!("%{byte:02x}"));
        }
        at += 1;
    }
    output
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Text,
    Rcdata,
    TagName,
    BeforeAttr,
    AttrName,
    AfterAttrName,
    BeforeValue,
    AttrDouble,
    AttrSingle,
    AttrUnquoted,
    Comment,
    Script,
    Style,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HtmlContext {
    mode: Mode,
    tag: String,
    attr: String,
    closing_tag: bool,
    attr_quote: Option<char>,
    js_quote: Option<char>,
    js_escape: bool,
    css_quote: Option<char>,
    css_escape: bool,
    css_url: bool,
    css_word: String,
    url_part: UrlPart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UrlPart {
    Start,
    Path,
    Query,
    Fragment,
}

fn closing_tag_at(bytes: &[u8], at: usize, tag: &str) -> bool {
    let Some(name_start) = at.checked_add(2) else {
        return false;
    };
    let Some(name_end) = name_start.checked_add(tag.len()) else {
        return false;
    };
    if !bytes
        .get(at..name_start)
        .is_some_and(|prefix| prefix == b"</")
        || !bytes
            .get(name_start..name_end)
            .is_some_and(|name| name.eq_ignore_ascii_case(tag.as_bytes()))
    {
        return false;
    }
    bytes
        .get(name_end)
        .is_some_and(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
}

impl Default for HtmlContext {
    fn default() -> Self {
        Self {
            mode: Mode::Text,
            tag: String::new(),
            attr: String::new(),
            closing_tag: false,
            attr_quote: None,
            js_quote: None,
            js_escape: false,
            css_quote: None,
            css_escape: false,
            css_url: false,
            css_word: String::new(),
            url_part: UrlPart::Start,
        }
    }
}

impl HtmlContext {
    fn escape_value(&self, value: &Value) -> Result<String, String> {
        if let Value::SafeHtml(value) = value {
            if self.mode == Mode::Text {
                return Ok(value.as_ref().clone());
            }
        }
        match self.mode {
            Mode::Text | Mode::Rcdata => Ok(escape_html(&display(value))),
            Mode::AttrDouble | Mode::AttrSingle | Mode::AttrUnquoted => {
                let unquoted = self.mode == Mode::AttrUnquoted;
                let result = if is_js_attr(&self.attr) {
                    match self.js_quote {
                        Some(quote) => escape_js_in_quote(value, quote),
                        None => js_expression(value)?,
                    }
                } else if self.attr.eq_ignore_ascii_case("style") {
                    if self.css_url {
                        url_normalize(&url_filter(&display(value)))
                    } else {
                        escape_css(value, self.css_quote)
                    }
                } else if is_url_attr(&self.attr) {
                    let value = display(value);
                    match self.url_part {
                        UrlPart::Start => url_normalize(&url_filter(&value)),
                        UrlPart::Path => url_normalize(&value),
                        UrlPart::Query | UrlPart::Fragment => url_component(&value),
                    }
                } else {
                    display(value)
                };
                Ok(escape_attr(&result, unquoted))
            }
            Mode::Script => match self.js_quote {
                Some(quote) => Ok(escape_js_in_quote(value, quote)),
                None => js_expression(value),
            },
            Mode::Style => {
                if self.css_url {
                    Ok(url_normalize(&url_filter(&display(value))))
                } else {
                    Ok(escape_css(value, self.css_quote))
                }
            }
            Mode::Comment => Ok(String::new()),
            Mode::TagName
            | Mode::BeforeAttr
            | Mode::AttrName
            | Mode::AfterAttrName
            | Mode::BeforeValue => {
                Err("template action is not valid in an HTML tag name".to_owned())
            }
        }
    }

    fn consume_literal(&mut self, text: &str, mut write: impl FnMut(&str)) {
        let mut rest = text;
        loop {
            if self.mode == Mode::Comment {
                if let Some(close) = rest.find("-->") {
                    rest = &rest[close + 3..];
                    self.mode = Mode::Text;
                    continue;
                }
                break;
            }
            let Some(open) = rest.find("<!--") else {
                write(rest);
                self.consume(rest, true);
                break;
            };
            let before = &rest[..open];
            write(before);
            self.consume(before, true);
            rest = &rest[open..];
            if self.mode == Mode::Text {
                self.mode = Mode::Comment;
                rest = &rest[4..];
            } else {
                write("<!--");
                self.consume("<!--", true);
                rest = &rest[4..];
            }
        }
    }

    fn consume_dynamic(&mut self, text: &str) {
        self.consume(text, false);
    }

    fn consume(&mut self, text: &str, literal: bool) {
        let bytes = text.as_bytes();
        let mut at = 0;
        while at < bytes.len() {
            match self.mode {
                Mode::Text => {
                    let Some(relative) = bytes[at..].iter().position(|byte| *byte == b'<') else {
                        break;
                    };
                    at += relative;
                    if bytes[at..].starts_with(b"<!--") {
                        self.mode = Mode::Comment;
                        at += 4;
                    } else if bytes[at] == b'<' {
                        if bytes.get(at + 1).is_some_and(|b| b.is_ascii_alphabetic()) {
                            self.tag.clear();
                            self.attr.clear();
                            self.closing_tag = false;
                            self.mode = Mode::TagName;
                            at += 1;
                        } else if bytes.get(at + 1) == Some(&b'/')
                            && bytes.get(at + 2).is_some_and(|b| b.is_ascii_alphabetic())
                        {
                            self.tag.clear();
                            self.attr.clear();
                            self.closing_tag = true;
                            self.mode = Mode::TagName;
                            at += 2;
                        } else {
                            at += 1;
                        }
                    } else {
                        at += 1;
                    }
                }
                Mode::Comment => {
                    if bytes[at..].starts_with(b"-->") {
                        self.mode = Mode::Text;
                        at += 3;
                    } else {
                        at += 1;
                    }
                }
                Mode::TagName => {
                    let byte = bytes[at];
                    if byte.is_ascii_alphanumeric() || byte == b'-' || byte == b':' {
                        self.tag.push((byte as char).to_ascii_lowercase());
                        at += 1;
                    } else if byte.is_ascii_whitespace() {
                        self.mode = Mode::BeforeAttr;
                        at += 1;
                    } else if byte == b'>' {
                        self.finish_tag();
                        at += 1;
                    } else if byte == b'/' {
                        at += 1;
                    } else {
                        self.mode = Mode::BeforeAttr;
                        at += 1;
                    }
                }
                Mode::BeforeAttr => {
                    let byte = bytes[at];
                    if byte.is_ascii_whitespace() || byte == b'/' {
                        at += 1;
                    } else if byte == b'>' {
                        self.finish_tag();
                        at += 1;
                    } else {
                        self.attr.clear();
                        self.attr.push((byte as char).to_ascii_lowercase());
                        self.mode = Mode::AttrName;
                        at += 1;
                    }
                }
                Mode::AttrName => {
                    let byte = bytes[at];
                    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':') {
                        self.attr.push((byte as char).to_ascii_lowercase());
                        at += 1;
                    } else if byte.is_ascii_whitespace() {
                        self.mode = Mode::AfterAttrName;
                        at += 1;
                    } else if byte == b'=' {
                        self.mode = Mode::BeforeValue;
                        at += 1;
                    } else if byte == b'>' {
                        self.finish_tag();
                        at += 1;
                    } else {
                        at += 1;
                    }
                }
                Mode::AfterAttrName => {
                    let byte = bytes[at];
                    if byte.is_ascii_whitespace() {
                        at += 1;
                    } else if byte == b'=' {
                        self.mode = Mode::BeforeValue;
                        at += 1;
                    } else if byte == b'>' {
                        self.finish_tag();
                        at += 1;
                    } else {
                        self.attr.clear();
                        self.attr.push((byte as char).to_ascii_lowercase());
                        self.mode = Mode::AttrName;
                        at += 1;
                    }
                }
                Mode::BeforeValue => {
                    let byte = bytes[at];
                    if byte.is_ascii_whitespace() {
                        at += 1;
                    } else if byte == b'"' {
                        self.attr_quote = Some('"');
                        self.url_part = UrlPart::Start;
                        self.js_quote = None;
                        self.js_escape = false;
                        self.css_quote = None;
                        self.css_escape = false;
                        self.css_url = false;
                        self.css_word.clear();
                        self.mode = Mode::AttrDouble;
                        at += 1;
                    } else if byte == b'\'' {
                        self.attr_quote = Some('\'');
                        self.url_part = UrlPart::Start;
                        self.js_quote = None;
                        self.js_escape = false;
                        self.css_quote = None;
                        self.css_escape = false;
                        self.css_url = false;
                        self.css_word.clear();
                        self.mode = Mode::AttrSingle;
                        at += 1;
                    } else if byte == b'>' {
                        self.finish_tag();
                        at += 1;
                    } else {
                        self.url_part = UrlPart::Start;
                        self.mode = Mode::AttrUnquoted;
                    }
                }
                Mode::AttrDouble | Mode::AttrSingle | Mode::AttrUnquoted => {
                    let byte = bytes[at];
                    if self.mode == Mode::AttrDouble && byte == b'"'
                        || self.mode == Mode::AttrSingle && byte == b'\''
                    {
                        self.mode = Mode::BeforeAttr;
                        self.attr_quote = None;
                        self.js_quote = None;
                        self.css_quote = None;
                        at += 1;
                    } else if self.mode == Mode::AttrUnquoted && byte.is_ascii_whitespace() {
                        self.mode = Mode::BeforeAttr;
                        at += 1;
                    } else if self.mode == Mode::AttrUnquoted && byte == b'>' {
                        self.finish_tag();
                        at += 1;
                    } else {
                        if literal && is_url_attr(&self.attr) {
                            match (self.url_part, byte) {
                                (UrlPart::Start | UrlPart::Path, b'?') => {
                                    self.url_part = UrlPart::Query;
                                }
                                (UrlPart::Start | UrlPart::Path | UrlPart::Query, b'#') => {
                                    self.url_part = UrlPart::Fragment;
                                }
                                (UrlPart::Start, byte) if !byte.is_ascii_whitespace() => {
                                    self.url_part = UrlPart::Path;
                                }
                                _ => {}
                            }
                        }
                        if is_js_attr(&self.attr) {
                            update_string_state(byte, &mut self.js_quote, &mut self.js_escape);
                        } else if self.attr.eq_ignore_ascii_case("style") {
                            update_css_state(
                                byte,
                                &mut self.css_quote,
                                &mut self.css_escape,
                                &mut self.css_url,
                                &mut self.css_word,
                            );
                        }
                        at += 1;
                    }
                }
                Mode::Rcdata => {
                    if closing_tag_at(bytes, at, &self.tag) {
                        self.closing_tag = true;
                        self.tag.clear();
                        self.attr.clear();
                        self.mode = Mode::TagName;
                        at += 2;
                    } else {
                        at += 1;
                    }
                }
                Mode::Script => {
                    if closing_tag_at(bytes, at, "script") {
                        self.closing_tag = true;
                        self.tag.clear();
                        self.attr.clear();
                        self.mode = Mode::TagName;
                        at += 2;
                    } else {
                        update_string_state(bytes[at], &mut self.js_quote, &mut self.js_escape);
                        at += 1;
                    }
                }
                Mode::Style => {
                    if closing_tag_at(bytes, at, "style") {
                        self.closing_tag = true;
                        self.tag.clear();
                        self.attr.clear();
                        self.mode = Mode::TagName;
                        at += 2;
                    } else {
                        update_css_state(
                            bytes[at],
                            &mut self.css_quote,
                            &mut self.css_escape,
                            &mut self.css_url,
                            &mut self.css_word,
                        );
                        at += 1;
                    }
                }
            }
        }
    }

    fn finish_tag(&mut self) {
        if self.closing_tag {
            self.mode = Mode::Text;
        } else {
            self.mode = match self.tag.as_str() {
                "script" => Mode::Script,
                "style" => Mode::Style,
                "textarea" | "title" => Mode::Rcdata,
                _ => Mode::Text,
            };
        }
        self.js_quote = None;
        self.js_escape = false;
        self.css_quote = None;
        self.css_escape = false;
        self.css_url = false;
        self.css_word.clear();
        self.url_part = UrlPart::Start;
    }
}

fn validate_context_nodes(
    nodes: &[Node],
    definitions: &HashMap<String, Vec<Node>>,
    context: &mut HtmlContext,
    active_templates: &mut Vec<String>,
    depth: usize,
) -> Result<(), String> {
    if depth > 100 {
        return Err("template context call depth exceeded".to_owned());
    }
    for node in nodes {
        match node {
            Node::Text(text) => {
                context.consume_literal(text, |_| {});
            }
            Node::Eval(action) => {
                if action_assignment(action).is_none() {
                    context.escape_value(&Value::string(""))?;
                }
            }
            Node::If {
                branches,
                otherwise,
            } => {
                let mut outcomes = Vec::with_capacity(branches.len() + 1);
                for (_, body) in branches {
                    let mut branch = context.clone();
                    validate_context_nodes(
                        body,
                        definitions,
                        &mut branch,
                        active_templates,
                        depth + 1,
                    )?;
                    outcomes.push(branch);
                }
                let mut branch = context.clone();
                validate_context_nodes(
                    otherwise,
                    definitions,
                    &mut branch,
                    active_templates,
                    depth + 1,
                )?;
                outcomes.push(branch);
                if outcomes
                    .iter()
                    .any(|branch| !contexts_match(branch, &outcomes[0]))
                {
                    return Err("if branches end in different HTML contexts".to_owned());
                }
                *context = outcomes.remove(0);
            }
            Node::With {
                body, otherwise, ..
            } => {
                let mut then_context = context.clone();
                validate_context_nodes(
                    body,
                    definitions,
                    &mut then_context,
                    active_templates,
                    depth + 1,
                )?;
                let mut else_context = context.clone();
                validate_context_nodes(
                    otherwise,
                    definitions,
                    &mut else_context,
                    active_templates,
                    depth + 1,
                )?;
                if !contexts_match(&then_context, &else_context) {
                    return Err("with branches end in different HTML contexts".to_owned());
                }
                *context = then_context;
            }
            Node::Range {
                body, otherwise, ..
            } => {
                let mut body_context = context.clone();
                validate_context_nodes(
                    body,
                    definitions,
                    &mut body_context,
                    active_templates,
                    depth + 1,
                )?;
                let mut else_context = context.clone();
                validate_context_nodes(
                    otherwise,
                    definitions,
                    &mut else_context,
                    active_templates,
                    depth + 1,
                )?;
                if !contexts_match(&body_context, context)
                    || !contexts_match(&else_context, context)
                {
                    return Err("range branches do not preserve the HTML context".to_owned());
                }
            }
            Node::Template { name, .. } => {
                let Some(name) = parse_string_literal(name.trim()) else {
                    continue;
                };
                let Some(body) = definitions.get(&name) else {
                    continue;
                };
                if active_templates.contains(&name) {
                    continue;
                }
                active_templates.push(name);
                let result =
                    validate_context_nodes(body, definitions, context, active_templates, depth + 1);
                active_templates.pop();
                result?;
            }
            Node::Break | Node::Continue | Node::Define { .. } => {}
        }
    }
    Ok(())
}

fn contexts_match(left: &HtmlContext, right: &HtmlContext) -> bool {
    if left.mode != right.mode {
        return left.tag == right.tag
            && matches!(
                (left.mode, right.mode),
                (Mode::AttrName, Mode::BeforeAttr) | (Mode::BeforeAttr, Mode::AttrName)
            );
    }
    if matches!(left.mode, Mode::Text | Mode::Comment | Mode::BeforeAttr) {
        return true;
    }
    left.tag == right.tag
        && left.attr == right.attr
        && left.closing_tag == right.closing_tag
        && left.attr_quote == right.attr_quote
        && left.js_quote == right.js_quote
        && left.js_escape == right.js_escape
        && left.css_quote == right.css_quote
        && left.css_escape == right.css_escape
        && left.css_url == right.css_url
        && left.css_word == right.css_word
        && left.url_part == right.url_part
}

fn update_string_state(byte: u8, quote: &mut Option<char>, escaped: &mut bool) {
    if let Some(mark) = *quote {
        if *escaped {
            *escaped = false;
        } else if byte == b'\\' {
            *escaped = true;
        } else if byte as char == mark {
            *quote = None;
        }
    } else if matches!(byte, b'\'' | b'"' | b'`') {
        *quote = Some(byte as char);
    }
}

fn update_css_state(
    byte: u8,
    quote: &mut Option<char>,
    escaped: &mut bool,
    in_url: &mut bool,
    word: &mut String,
) {
    if let Some(mark) = *quote {
        if *escaped {
            *escaped = false;
        } else if byte == b'\\' {
            *escaped = true;
        } else if byte as char == mark {
            *quote = None;
        }
        return;
    }
    if *in_url {
        if matches!(byte, b'\'' | b'"') {
            *quote = Some(byte as char);
        } else if byte == b')' {
            *in_url = false;
        }
        return;
    }
    if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
        if word.len() < 8 {
            word.push((byte as char).to_ascii_lowercase());
        }
    } else if byte == b'(' && word == "url" {
        *in_url = true;
        word.clear();
    } else if byte.is_ascii_whitespace() && word == "url" {
        // CSS allows whitespace between a function name and its opening bracket.
    } else {
        word.clear();
        if matches!(byte, b'\'' | b'"') {
            *quote = Some(byte as char);
        }
    }
}

fn is_js_attr(attr: &str) -> bool {
    attr.len() > 2 && attr[..2].eq_ignore_ascii_case("on")
}

fn is_url_attr(attr: &str) -> bool {
    matches!(
        attr,
        "href"
            | "src"
            | "action"
            | "formaction"
            | "cite"
            | "background"
            | "poster"
            | "longdesc"
            | "manifest"
            | "xlink:href"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("go-blog-template-test-{}-{id}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn put(&self, name: &str, contents: &str) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn page() -> Page {
        Page {
            title: "A <title>".to_owned(),
            kind: "article".to_owned(),
            site_title: "Site".to_owned(),
            writing_url: "/writing/".to_owned(),
            description: "A & B".to_owned(),
            canonical: "https://example.test/a?x=1&y=2".to_owned(),
            article: Article {
                title: "A <title>".to_owned(),
                date: "2024-02-03".to_owned(),
                body: "<p>trusted & raw</p>".to_owned(),
                ..Article::default()
            },
            nav: vec![NavLink {
                title: "Home".to_owned(),
                url: "/".to_owned(),
            }],
            ..Page::default()
        }
    }

    #[test]
    fn renders_the_repository_layout_and_trusts_markdown_html() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates/layout.html");
        let template = Template::parse_file(path).unwrap();
        let output = template.render(&page()).unwrap();
        assert!(output.contains("<title>A &lt;title&gt; | Site</title>"));
        assert!(output.contains("content=\"A &amp; B\""));
        assert!(output.contains("<p>trusted & raw</p>"));
        assert!(output.contains("<a href=\"/\">Home</a>"));
    }

    #[test]
    fn expression_fast_paths_preserve_shared_values_and_html_context() {
        let dir = TestDir::new();
        let path = dir.put(
            "fast-path-context.html",
            "π{{.Article.Body}}|<title>{{.Article.Body}}</title>|{{.Title}}|{{$.Title}}|{{$title := .Title}}{{$title}}|{{print .Title}}",
        );
        let mut data = page();
        data.article.body = "<b>trusted & raw</b>".to_owned();

        assert_eq!(
            Template::parse_file(path).unwrap().render(&data).unwrap(),
            "π<b>trusted & raw</b>|<title>&lt;b&gt;trusted &amp; raw&lt;/b&gt;</title>|A &lt;title&gt;|A &lt;title&gt;|A &lt;title&gt;|A &lt;title&gt;"
        );
    }

    #[test]
    fn supports_custom_templates_pipelines_calls_and_whitespace_trim() {
        let dir = TestDir::new();
        let path = dir.put(
            "custom.html",
            "A {{- .Article.Date | shortDate -}} B {{template \"part\" .Article}}\n{{define \"part\"}}<b>{{.Title}}</b>{{end}}",
        );
        let output = Template::parse_file(path).unwrap().render(&page()).unwrap();
        assert_eq!(output, "A02.03B <b>A &lt;title&gt;</b>\n");
    }

    #[test]
    fn custom_disk_layout_uses_contextual_escaping_for_added_markup() {
        let dir = TestDir::new();
        let path = dir.put(
            "layout.html",
            "<title>{{.Title}}</title><main><h1>{{.Title}}</h1>{{.Article.Body}}<a href=\"{{.Canonical}}\">link</a><script>const nav = {{.Nav}}; const article = {{.Article}};</script><textarea>{{.Title}}</textarea></main>",
        );
        let mut data = page();
        data.nav[0].title = "<Home &>".to_owned();
        let output = Template::parse_file(&path).unwrap().render(&data).unwrap();
        assert_eq!(
            output,
            "<title>A &lt;title&gt;</title><main><h1>A &lt;title&gt;</h1><p>trusted & raw</p><a href=\"https://example.test/a?x=1&amp;y=2\">link</a><script>const nav = [{\"Title\":\"\\u003cHome \\u0026\\u003e\",\"URL\":\"/\"}]; const article = {\"Title\":\"A \\u003ctitle\\u003e\",\"Description\":\"\",\"Date\":\"2024-02-03\",\"URL\":\"\",\"Substack\":\"\",\"Author\":\"\",\"Permalink\":\"\",\"Render\":\"\",\"Published\":null,\"Body\":\"\\u003cp\\u003etrusted \\u0026 raw\\u003c/p\\u003e\"};</script><textarea>A &lt;title&gt;</textarea></main>"
        );

        fs::write(&path, "<p>{{.Title}}</p>").unwrap();
        assert_eq!(
            Template::parse_file(path).unwrap().render(&data).unwrap(),
            "<p>A &lt;title&gt;</p>"
        );
    }

    #[test]
    fn rcdata_and_script_closing_tags_keep_their_html_context() {
        let dir = TestDir::new();
        let path = dir.put(
            "raw-text.html",
            "<textarea><script>{{.Title}}</script></textarea><script>const value = 1;</scriptx>{{.Title}}</script>",
        );
        assert_eq!(
            Template::parse_file(path).unwrap().render(&page()).unwrap(),
            "<textarea><script>A &lt;title&gt;</script></textarea><script>const value = 1;</scriptx>\"A \\u003ctitle\\u003e\"</script>"
        );
    }

    #[test]
    fn ranging_over_strings_returns_an_error() {
        let dir = TestDir::new();
        let path = dir.put("string-range.html", "{{range .Title}}{{.}}{{end}}");
        let error = Template::parse_file(path)
            .unwrap()
            .render(&page())
            .unwrap_err();
        assert!(error.contains("range can't iterate over string"), "{error}");
    }

    #[test]
    fn escapes_html_attributes_urls_scripts_and_javascript_values_by_context() {
        let dir = TestDir::new();
        let path = dir.put(
            "contexts.html",
            "<p>{{.Title}}</p><a href=\"{{.Canonical}}\">x</a><a href=\"{{.Title}}\">bad</a><script>const x = {{.Title}};</script><button onclick=\"f('{{.Title}}')\">x</button>",
        );
        let output = Template::parse_file(path).unwrap().render(&page()).unwrap();
        assert!(output.contains("<p>A &lt;title&gt;</p>"));
        assert!(output.contains("href=\"https://example.test/a?x=1&amp;y=2\""));
        assert!(output.contains("href=\"A%20%3ctitle%3e\""));
        assert!(output.contains("const x = \"A \\u003ctitle\\u003e\";"));
        assert!(
            output.contains("onclick=\"f('A \\u003ctitle\\u003e')\""),
            "{output}"
        );
    }

    #[test]
    fn matches_go_html_template_escaping_for_plus_and_url_components() {
        let dir = TestDir::new();
        let path = dir.put(
            "url-contexts.html",
            "<p>{{.Title}}</p><div title=\"{{.Title}}\">attribute</div><a href=\"#{{.Title}}\">fragment</a><a href=\"/item/{{.Title}}\">path</a><a href=\"?q={{.Title}}\">query</a>",
        );
        let mut data = page();
        data.title = "a+b & c".to_owned();
        let output = Template::parse_file(path).unwrap().render(&data).unwrap();
        assert_eq!(
            output,
            "<p>a&#43;b &amp; c</p><div title=\"a&#43;b &amp; c\">attribute</div><a href=\"#a%2bb%20%26%20c\">fragment</a><a href=\"/item/a&#43;b%20&amp;%20c\">path</a><a href=\"?q=a%2bb%20%26%20c\">query</a>"
        );
    }

    #[test]
    fn filters_css_values_and_css_urls_like_html_template() {
        let dir = TestDir::new();
        let path = dir.put(
            "css.html",
            "<style>a{color:{{.Title}};content:\"{{.Description}}\";background:url('{{.Canonical}}')}</style><div style=\"color:{{.Title}}\">x</div>",
        );
        let mut data = page();
        data.title = "red; background:url(javascript:alert(1))".to_owned();
        data.description = "a'b".to_owned();
        data.canonical = "javascript:alert(1)".to_owned();
        let output = Template::parse_file(path).unwrap().render(&data).unwrap();
        assert_eq!(
            output,
            "<style>a{color:ZgotmplZ;content:\"a\\27 b\";background:url('#ZgotmplZ')}</style><div style=\"color:ZgotmplZ\">x</div>"
        );

        let path = dir.put(
            "css-safe-url.html",
            "<style>x{background:url('{{.WritingURL}}')}</style>",
        );
        assert_eq!(
            Template::parse_file(path).unwrap().render(&page()).unwrap(),
            "<style>x{background:url('/writing/')}</style>"
        );
    }

    #[test]
    fn escapes_javascript_template_literals_and_removes_html_comments() {
        let dir = TestDir::new();
        let path = dir.put(
            "js-comments.html",
            "before<!-- hidden {{.Title}} -->after<script>let x = `{{.Title}}`; let y = '{{.Description}}';</script>",
        );
        let mut data = page();
        data.title = "${alert(1)} </script>".to_owned();
        data.description = "x'; alert(1)//".to_owned();
        let output = Template::parse_file(path).unwrap().render(&data).unwrap();
        assert_eq!(
            output,
            "beforeafter<script>let x = `\\u0024\\u007balert(1)\\u007d \\u003c\\/script\\u003e`; let y = 'x\\u0027; alert(1)\\/\\/';</script>"
        );
    }

    #[test]
    fn normalizes_existing_url_escapes_and_reports_incomplete_contexts() {
        let dir = TestDir::new();
        let path = dir.put("url.html", "<a href=\"{{.Canonical}}\">x</a>");
        let mut data = page();
        data.canonical = "/x/%2f/%zz?x=1&y=2".to_owned();
        assert_eq!(
            Template::parse_file(path).unwrap().render(&data).unwrap(),
            "<a href=\"/x/%2f/%25zz?x=1&amp;y=2\">x</a>"
        );

        let path = dir.put("unfinished.html", "<a href=\"{{.Title}}\"");
        let error = Template::parse_file(path)
            .unwrap()
            .render(&page())
            .unwrap_err();
        assert!(error.contains("incomplete HTML context"), "{error}");

        let path = dir.put(
            "split-context.html",
            "{{if .Kind}}<script>{{end}}{{.Title}}",
        );
        let error = Template::parse_file(path)
            .unwrap()
            .render(&page())
            .unwrap_err();
        assert!(error.contains("different HTML contexts"), "{error}");
    }

    #[test]
    fn evaluates_if_range_with_template_calls_and_methods() {
        let dir = TestDir::new();
        let path = dir.put(
            "control.html",
            "{{if eq .Kind \"article\"}}yes{{else}}no{{end}}|{{range $i, $n := .Nav}}{{$i}}:{{$n.Title}};{{else}}empty{{end}}|{{with .Article}}{{.Title}}{{end}}",
        );
        let output = Template::parse_file(path).unwrap().render(&page()).unwrap();
        assert_eq!(output, "yes|0:Home;|A &lt;title&gt;");
    }

    #[test]
    fn and_or_short_circuit_and_return_the_selected_operand() {
        let dir = TestDir::new();
        let path = dir.put(
            "lazy-logic.html",
            "{{and false (index nil 0)}}|{{or true (index nil 0)}}|{{and \"left\" \"right\"}}|{{or \"\" \"chosen\"}}",
        );
        let output = Template::parse_file(path).unwrap().render(&page()).unwrap();
        assert_eq!(output, "false|true|right|chosen");
    }

    #[test]
    fn index_reads_nested_values_and_preserves_string_index_errors() {
        let dir = TestDir::new();
        let path = dir.put(
            "nested-index.html",
            "{{index .Nav 0 \"Title\"}}|{{index \"abc\" 1}}",
        );
        assert_eq!(
            Template::parse_file(path).unwrap().render(&page()).unwrap(),
            "Home|98"
        );

        let path = dir.put("bad-index.html", "{{index \"a\" 2 0}}");
        let error = Template::parse_file(path)
            .unwrap()
            .render(&page())
            .unwrap_err();
        assert!(error.contains("string index out of range"), "{error}");
    }

    #[test]
    fn struct_field_names_are_case_sensitive() {
        let dir = TestDir::new();
        let path = dir.put("exact-field.html", "{{.Title}}");
        assert_eq!(
            Template::parse_file(path).unwrap().render(&page()).unwrap(),
            "A &lt;title&gt;"
        );

        let path = dir.put("wrong-case-field.html", "{{.title}}");
        let error = Template::parse_file(path)
            .unwrap()
            .render(&page())
            .unwrap_err();
        assert!(error.contains("can't evaluate field title"), "{error}");
    }

    #[test]
    fn range_break_and_continue_obey_nested_control_flow() {
        let dir = TestDir::new();
        let path = dir.put(
            "range-control.html",
            "{{range $i, $n := .Nav}}{{if eq $i 1}}skip{{continue}}{{end}}{{if eq $i 3}}stop{{break}}{{end}}{{$n.Title}};{{end}}|{{range .Years}}{{range .Articles}}{{if eq .Title \"b\"}}{{break}}{{end}}{{.Title}}{{end}}|{{end}}",
        );
        let mut data = page();
        data.nav = ["one", "two", "three", "four", "five"]
            .into_iter()
            .map(|title| NavLink {
                title: title.to_owned(),
                ..NavLink::default()
            })
            .collect();
        data.years = vec![
            YearGroup {
                year: "2024".to_owned(),
                articles: ["a", "b", "c"]
                    .into_iter()
                    .map(|title| Article {
                        title: title.to_owned(),
                        ..Article::default()
                    })
                    .collect(),
            },
            YearGroup {
                year: "2023".to_owned(),
                articles: ["d", "e"]
                    .into_iter()
                    .map(|title| Article {
                        title: title.to_owned(),
                        ..Article::default()
                    })
                    .collect(),
            },
        ];
        let output = Template::parse_file(path).unwrap().render(&data).unwrap();
        assert_eq!(output, "one;skipthree;stop|a|de|");
    }

    #[test]
    fn break_and_continue_require_a_range_body() {
        let dir = TestDir::new();
        for action in ["break", "continue"] {
            let path = dir.put("outside-range.html", &format!("{{{{{action}}}}}"));
            let error = match Template::parse_file(path) {
                Err(error) => error,
                Ok(_) => panic!("{action} outside a range must fail to parse"),
            };
            assert!(
                error.contains(&format!("{action} outside range")),
                "{error}"
            );
        }
        let path = dir.put("range-else.html", "{{range .Nav}}{{else}}{{break}}{{end}}");
        let error = match Template::parse_file(path) {
            Err(error) => error,
            Ok(_) => panic!("break in a range else branch must fail to parse"),
        };
        assert!(error.contains("break outside range"), "{error}");

        let path = dir.put(
            "range-block.html",
            "{{range .Nav}}{{block \"part\" .}}{{break}}{{end}}{{end}}",
        );
        let error = match Template::parse_file(path) {
            Err(error) => error,
            Ok(_) => panic!("a block cannot break its caller's range"),
        };
        assert!(error.contains("break outside range"), "{error}");
    }

    #[test]
    fn renders_book_groups_and_adjacent_post_links() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates/layout.html");
        let template = Template::parse_file(path).unwrap();

        let mut post = page();
        post.previous = Some(Article {
            title: "Older".to_owned(),
            url: "/older/".to_owned(),
            ..Article::default()
        });
        post.next = Some(Article {
            title: "Newer".to_owned(),
            url: "/newer/".to_owned(),
            ..Article::default()
        });
        let output = template.render(&post).unwrap();
        assert!(output.contains(
            "<a href=\"/older/\" rel=\"prev\"><span aria-hidden=\"true\">←&nbsp;</span>Older</a>"
        ));
        assert!(output.contains(
            "<a href=\"/newer/\" rel=\"next\">Newer<span aria-hidden=\"true\">&nbsp;→</span></a>"
        ));

        let book = Book {
            article: Article {
                title: "Example Book".to_owned(),
                author: "A Writer".to_owned(),
                date: "2020-02-03".to_owned(),
                body: "<p>Book notes</p>".to_owned(),
                ..Article::default()
            },
            id: "example-book".to_owned(),
        };
        let book_page = Page {
            title: "Book shelf".to_owned(),
            kind: "books".to_owned(),
            article: Article {
                title: "Book shelf".to_owned(),
                ..Article::default()
            },
            book_years: vec![BookYear {
                year: "2020".to_owned(),
                books: vec![book],
            }],
            ..Page::default()
        };
        let output = template.render(&book_page).unwrap();
        assert!(output.contains("<article class=\"book\" id=\"example-book\">"));
        assert!(output.contains("<h3><a href=\"#example-book\">Example Book</a></h3>"));
        assert!(output.contains("by A Writer · <time datetime=\"2020-02-03\">02.03</time>"));
        assert!(output.contains("<p>Book notes</p>"));
    }

    #[test]
    fn errors_on_bad_dates_unknown_templates_and_invalid_actions() {
        let dir = TestDir::new();
        let path = dir.put("bad-date.html", "{{date .Article.Title}}");
        assert!(Template::parse_file(path).unwrap().render(&page()).is_err());
        let path = dir.put("bad-call.html", "{{template \"missing\" .}}");
        assert!(Template::parse_file(path)
            .unwrap()
            .render(&page())
            .unwrap_err()
            .contains("no such template"));
        let path = dir.put("bad-block.html", "{{if .Kind}}open");
        assert!(Template::parse_file(path).is_err());
    }
}
