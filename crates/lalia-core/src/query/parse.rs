// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Parser and printer for the query language.
//!
//! ```text
//! query   := and
//! and     := or (("AND")? or)*        juxtaposition means AND
//! or      := unary ("OR" unary)*      OR binds tighter than AND, as in Gmail
//! unary   := ("-" | "NOT") unary | "(" and ")" | term
//! term    := field ":" value | value
//! value   := word | "quoted \" string"
//! ```
//!
//! `group:` and `sort:` at the top level are view directives. The printer
//! writes the canonical text; `parse(print(q)) == q` for every query.

use super::ast::{Expr, Field, Query, Term};
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    LParen,
    RParen,
    Not,
    Or,
    And,
    /// A term: field (None for free text) and value. `quoted` is true when
    /// the value was in quotes.
    Term(Option<String>, String),
}

fn err(pos: usize, msg: &str) -> Error {
    Error::invalid(format!("query error at character {}: {msg}", pos + 1))
}

fn lex(input: &str) -> Result<Vec<(usize, Tok)>> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let read_quoted = |i: &mut usize| -> Result<String> {
        let start = *i;
        *i += 1; // opening quote
        let mut s = String::new();
        while *i < chars.len() {
            match chars[*i] {
                '\\' if *i + 1 < chars.len() => {
                    s.push(chars[*i + 1]);
                    *i += 2;
                }
                '"' => {
                    *i += 1;
                    return Ok(s);
                }
                c => {
                    s.push(c);
                    *i += 1;
                }
            }
        }
        Err(err(start, "missing closing quote"))
    };
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        match c {
            '(' => {
                out.push((start, Tok::LParen));
                i += 1;
            }
            ')' => {
                out.push((start, Tok::RParen));
                i += 1;
            }
            '-' if i + 1 < chars.len() && !chars[i + 1].is_whitespace() => {
                out.push((start, Tok::Not));
                i += 1;
            }
            '-' => return Err(err(start, "'-' must stand right before what it excludes")),
            '"' => {
                let v = read_quoted(&mut i)?;
                out.push((start, Tok::Term(None, v)));
            }
            _ => {
                let mut word = String::new();
                while i < chars.len()
                    && !chars[i].is_whitespace()
                    && chars[i] != '('
                    && chars[i] != ')'
                {
                    if chars[i] == '"' {
                        break;
                    }
                    word.push(chars[i]);
                    i += 1;
                }
                // field:value or field:"quoted value"; attachment:type:pdf
                // has a two-part field name.
                let (field, mut value) = split_field(&word);
                if let Some(f) = &field
                    && value.is_empty()
                    && i < chars.len()
                    && chars[i] == '"'
                {
                    value = read_quoted(&mut i)?;
                    out.push((start, Tok::Term(Some(f.clone()), value)));
                    continue;
                }
                if field.is_none() && i < chars.len() && chars[i] == '"' {
                    return Err(err(i, "unexpected quote"));
                }
                match (field.as_deref(), word.as_str()) {
                    (None, "OR") => out.push((start, Tok::Or)),
                    (None, "AND") => out.push((start, Tok::And)),
                    (None, "NOT") => out.push((start, Tok::Not)),
                    _ => out.push((start, Tok::Term(field, value))),
                }
            }
        }
    }
    Ok(out)
}

/// Split `word` into field and value. A word whose part before the first
/// colon is not a known field name is free text if it does not look like a
/// field at all (`10:30`), and an error otherwise (caught later).
fn split_field(word: &str) -> (Option<String>, String) {
    let Some(colon) = word.find(':') else {
        return (None, word.to_string());
    };
    let head = &word[..colon];
    let rest = &word[colon + 1..];
    if head.eq_ignore_ascii_case("attachment")
        && let Some(c2) = rest.find(':')
    {
        return (
            Some(format!("attachment:{}", rest[..c2].to_ascii_lowercase())),
            rest[c2 + 1..].to_string(),
        );
    }
    let looks_like_field = !head.is_empty()
        && head.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && head.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if looks_like_field {
        (Some(head.to_ascii_lowercase()), rest.to_string())
    } else {
        (None, word.to_string())
    }
}

struct Parser {
    toks: Vec<(usize, Tok)>,
    pos: usize,
    end: usize,
    group: Option<String>,
    sort: Option<String>,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|t| &t.1)
    }

    fn at(&self) -> usize {
        self.toks.get(self.pos).map(|t| t.0).unwrap_or(self.end)
    }

    fn parse_and(&mut self) -> Result<Option<Expr>> {
        let mut items = Vec::new();
        loop {
            match self.peek() {
                None | Some(Tok::RParen) => break,
                Some(Tok::And) => {
                    if items.is_empty() {
                        return Err(err(self.at(), "AND needs something before it"));
                    }
                    self.pos += 1;
                    continue;
                }
                Some(Tok::Or) => return Err(err(self.at(), "OR needs something before it")),
                _ => {}
            }
            if let Some(e) = self.parse_or()? {
                items.push(e);
            }
        }
        Ok(match items.len() {
            0 => None,
            1 => items.pop(),
            _ => Some(Expr::And(flatten_and(items))),
        })
    }

    fn parse_or(&mut self) -> Result<Option<Expr>> {
        let first = self.parse_unary()?;
        let mut items: Vec<Expr> = first.into_iter().collect();
        while self.peek() == Some(&Tok::Or) {
            let at = self.at();
            self.pos += 1;
            match self.parse_unary()? {
                Some(e) => items.push(e),
                None => return Err(err(at, "OR needs something after it")),
            }
            if items.len() == 1 {
                return Err(err(at, "OR needs something before it"));
            }
        }
        Ok(match items.len() {
            0 => None,
            1 => items.pop(),
            _ => Some(Expr::Or(flatten_or(items))),
        })
    }

    fn parse_unary(&mut self) -> Result<Option<Expr>> {
        let at = self.at();
        match self.peek().cloned() {
            Some(Tok::Not) => {
                self.pos += 1;
                match self.parse_unary()? {
                    Some(e) => Ok(Some(match e {
                        Expr::Not(inner) => *inner,
                        e => Expr::Not(Box::new(e)),
                    })),
                    None => Err(err(at, "nothing to negate")),
                }
            }
            Some(Tok::LParen) => {
                self.depth += 1;
                if self.depth > 50 {
                    return Err(err(at, "too deeply nested"));
                }
                self.pos += 1;
                let e = self.parse_and()?;
                if self.peek() != Some(&Tok::RParen) {
                    return Err(err(self.at(), "missing closing parenthesis"));
                }
                self.pos += 1;
                self.depth -= 1;
                match e {
                    Some(e) => Ok(Some(e)),
                    None => Err(err(at, "empty parentheses")),
                }
            }
            Some(Tok::Term(field, value)) => {
                self.pos += 1;
                let Some(fname) = field else {
                    return Ok(Some(Expr::term(Field::Text, value)));
                };
                if fname == "group" || fname == "sort" {
                    if self.depth > 0 {
                        return Err(err(at, "group: and sort: cannot be inside parentheses"));
                    }
                    let v = value.to_ascii_lowercase();
                    if fname == "group" {
                        self.group = Some(v);
                    } else {
                        self.sort = Some(v);
                    }
                    return Ok(None);
                }
                let Some(f) = Field::from_name(&fname) else {
                    return Err(err(at, &format!("unknown field '{fname}'")));
                };
                if value.is_empty() {
                    return Err(err(at, &format!("'{fname}:' needs a value")));
                }
                Ok(Some(Expr::term(f, value)))
            }
            Some(Tok::RParen) => Err(err(at, "unexpected closing parenthesis")),
            Some(Tok::Or) | Some(Tok::And) => Err(err(at, "operator without operand")),
            None => Ok(None),
        }
    }
}

fn flatten_and(items: Vec<Expr>) -> Vec<Expr> {
    items
        .into_iter()
        .flat_map(|e| match e {
            Expr::And(v) => v,
            e => vec![e],
        })
        .collect()
}

fn flatten_or(items: Vec<Expr>) -> Vec<Expr> {
    items
        .into_iter()
        .flat_map(|e| match e {
            Expr::Or(v) => v,
            e => vec![e],
        })
        .collect()
}

/// Parse query text.
pub fn parse(input: &str) -> Result<Query> {
    // Digits and commas are not counted: `id:` with the messages the user
    // selected, which may be many, is long but simple.
    let long = input
        .bytes()
        .filter(|b| !b.is_ascii_digit() && *b != b',')
        .count();
    if long > 10_000 || input.len() > 20_000_000 {
        return Err(Error::invalid("query is too long"));
    }
    let toks = lex(input)?;
    let mut p = Parser {
        toks,
        pos: 0,
        end: input.chars().count(),
        group: None,
        sort: None,
        depth: 0,
    };
    let filter = p.parse_and()?;
    if p.pos < p.toks.len() {
        return Err(err(p.at(), "unexpected closing parenthesis"));
    }
    Ok(Query {
        filter,
        group: p.group,
        sort: p.sort,
    })
}

fn needs_quotes(v: &str) -> bool {
    v.is_empty()
        || v.chars()
            .any(|c| c.is_whitespace() || c == '(' || c == ')' || c == '"' || c == '\\')
        || v.starts_with('-')
        || matches!(v, "OR" | "AND" | "NOT")
}

fn print_value(v: &str) -> String {
    if needs_quotes(v) {
        format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        v.to_string()
    }
}

fn print_term(t: &Term) -> String {
    if t.field == Field::Text {
        // A free-text value that looks like field:value must be quoted.
        let (f, _) = split_field(&t.value);
        if f.is_some() {
            return format!("\"{}\"", t.value.replace('\\', "\\\\").replace('"', "\\\""));
        }
        print_value(&t.value)
    } else {
        format!("{}:{}", t.field.name(), print_value(&t.value))
    }
}

/// The canonical shape of an expression: nested groups of the same kind are
/// flattened, one-item groups unwrapped and double negation cancelled, as the
/// parser does.
pub fn normalize(e: &Expr) -> Expr {
    match e {
        Expr::Term(_) => e.clone(),
        Expr::Not(x) => match normalize(x) {
            Expr::Not(inner) => *inner,
            n => Expr::Not(Box::new(n)),
        },
        Expr::And(v) | Expr::Or(v) => {
            let is_and = matches!(e, Expr::And(_));
            let mut items = Vec::new();
            for x in v {
                match (normalize(x), is_and) {
                    (Expr::And(inner), true) | (Expr::Or(inner), false) => items.extend(inner),
                    (n, _) => items.push(n),
                }
            }
            if items.len() == 1 {
                items.pop().unwrap()
            } else if is_and {
                Expr::And(items)
            } else {
                Expr::Or(items)
            }
        }
    }
}

fn print_expr(e: &Expr, out: &mut String) {
    match e {
        Expr::Term(t) => out.push_str(&print_term(t)),
        Expr::Not(x) => {
            out.push('-');
            match **x {
                Expr::Term(_) => print_expr(x, out),
                _ => {
                    out.push('(');
                    print_expr(x, out);
                    out.push(')');
                }
            }
        }
        Expr::And(v) => {
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                // OR binds tighter, but parentheses make it easier to read.
                if matches!(x, Expr::Or(_) | Expr::And(_)) {
                    out.push('(');
                    print_expr(x, out);
                    out.push(')');
                } else {
                    print_expr(x, out);
                }
            }
        }
        Expr::Or(v) => {
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push_str(" OR ");
                }
                if matches!(x, Expr::And(_) | Expr::Or(_)) {
                    out.push('(');
                    print_expr(x, out);
                    out.push(')');
                } else {
                    print_expr(x, out);
                }
            }
        }
    }
}

/// Canonical text of a query.
pub fn print(q: &Query) -> String {
    let mut out = String::new();
    if let Some(e) = &q.filter {
        print_expr(&normalize(e), &mut out);
    }
    for (name, v) in [("group", &q.group), ("sort", &q.sort)] {
        if let Some(v) = v {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&format!("{name}:{}", print_value(v)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(f: Field, v: &str) -> Expr {
        Expr::term(f, v)
    }

    #[test]
    fn plan_examples_parse() {
        let q = parse("from:anna@example.org box:family has:attachment").unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::And(vec![
                t(Field::From, "anna@example.org"),
                t(Field::Box, "family"),
                t(Field::Has, "attachment"),
            ]))
        );
        let q = parse("(list:rust-users OR domain:rust-lang.org) -is:read").unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::And(vec![
                Expr::Or(vec![
                    t(Field::List, "rust-users"),
                    t(Field::Domain, "rust-lang.org")
                ]),
                Expr::Not(Box::new(t(Field::Is, "read"))),
            ]))
        );
        let q =
            parse("attachment:type:pdf attachment:larger:1M group:year sort:attachment-size-desc")
                .unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::And(vec![
                t(Field::AttachmentType, "pdf"),
                t(Field::AttachmentLarger, "1M")
            ]))
        );
        assert_eq!(q.group.as_deref(), Some("year"));
        assert_eq!(q.sort.as_deref(), Some("attachment-size-desc"));
        parse("larger:5M before:2020-01-01 location:server").unwrap();
        parse("contact-group:customers duplicate:yes").unwrap();
    }

    #[test]
    fn or_binds_tighter_than_and() {
        let q = parse("a b OR c").unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::And(vec![
                t(Field::Text, "a"),
                Expr::Or(vec![t(Field::Text, "b"), t(Field::Text, "c")])
            ]))
        );
        let q = parse("a AND b OR c AND d").unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::And(vec![
                t(Field::Text, "a"),
                Expr::Or(vec![t(Field::Text, "b"), t(Field::Text, "c")]),
                t(Field::Text, "d"),
            ]))
        );
    }

    #[test]
    fn quoting_and_negation() {
        let q = parse(r#"from:"Anna Berg" -"exact phrase" NOT subject:x --y"#).unwrap();
        assert_eq!(
            q.filter,
            Some(Expr::And(vec![
                t(Field::From, "Anna Berg"),
                Expr::Not(Box::new(t(Field::Text, "exact phrase"))),
                Expr::Not(Box::new(t(Field::Subject, "x"))),
                t(Field::Text, "y"),
            ]))
        );
        assert_eq!(
            parse("10:30").unwrap().filter,
            Some(t(Field::Text, "10:30"))
        );
    }

    #[test]
    fn errors() {
        for bad in [
            "frm:x",
            "(a",
            "a)",
            "OR a",
            "a OR",
            "from:",
            "\"open",
            "()",
            "-",
            "(group:year)",
            "AND",
        ] {
            assert!(parse(bad).is_err(), "{bad} should fail");
        }
        let e = parse("from:x frm:y").unwrap_err();
        assert!(e.message.contains("character 8"), "{}", e.message);
        assert!(e.message.contains("frm"));
    }

    #[test]
    fn empty_query() {
        assert_eq!(parse("").unwrap(), Query::default());
        assert_eq!(parse("  sort:date ").unwrap().sort.as_deref(), Some("date"));
    }

    #[test]
    fn round_trip() {
        for s in [
            "from:anna@example.org box:family has:attachment",
            "(list:rust-users OR domain:rust-lang.org) -is:read",
            r#"subject:"two words" -(a OR b) "say \"hi\"" "from:literal" x"#,
            "a OR (b c) OR -d",
            "attachment:type:pdf group:year sort:size-desc",
            "\"-dash\" \"OR\"",
        ] {
            let q = parse(s).unwrap();
            let printed = print(&q);
            assert_eq!(parse(&printed).unwrap(), q, "{s} -> {printed}");
        }
    }
}
