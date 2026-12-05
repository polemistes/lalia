// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Reading and writing vCards (RFC 2426 and RFC 6350; version 2.1 is read
//! too). Writing produces vCard 3.0, the version most address books import.

use serde::{Deserialize, Serialize};

/// One property of a card: `NAME;PARAM=VALUE:value`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VcardProperty {
    /// Upper-case name, with its group if it had one (`ITEM1.TEL`).
    pub name: String,
    pub params: Vec<VcardParam>,
    /// The value as written in the card (still escaped), so that it is
    /// written back unchanged.
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct VcardParam {
    /// Upper-case name; empty for a bare 2.1 parameter such as `HOME`.
    pub name: String,
    pub value: String,
}

/// A card: its properties in order.
pub type Card = Vec<VcardProperty>;

impl VcardProperty {
    /// The name without the group prefix.
    pub fn base_name(&self) -> &str {
        self.name.rsplit('.').next().unwrap_or(&self.name)
    }

    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .map(|p| p.value.as_str())
    }

    /// The TYPE parameters (and bare 2.1 types), lower-case.
    pub fn types(&self) -> Vec<String> {
        self.params
            .iter()
            .filter(|p| p.name == "TYPE" || p.name.is_empty())
            .flat_map(|p| p.value.split(','))
            .map(|t| t.trim().trim_matches('"').to_lowercase())
            .filter(|t| !t.is_empty())
            .collect()
    }
}

/// Undo vCard text escapes: `\n`, `\,`, `\;`, `\\`.
pub fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') | Some('N') => out.push('\n'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Escape text for a vCard value.
pub fn escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Split a list value on unescaped commas (CATEGORIES).
pub fn split_list(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut esc = false;
    for c in v.chars() {
        if esc {
            cur.push('\\');
            cur.push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == ',' {
            out.push(unescape(&std::mem::take(&mut cur)));
        } else {
            cur.push(c);
        }
    }
    if esc {
        cur.push('\\');
    }
    out.push(unescape(&cur));
    out.into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn decode_qp(v: &str) -> Vec<u8> {
    let b = v.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'=' && i + 2 < b.len() + 1 {
            let hex = |c: u8| (c as char).to_digit(16);
            if i + 2 < b.len()
                && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
            {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Unfold lines: a line starting with a space or tab continues the one
/// before. Quoted-printable values (vCard 2.1) also continue after a line
/// ending in `=`.
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut qp_soft = false;
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if qp_soft && let Some(last) = lines.last_mut() {
            last.pop(); // the '='
            last.push_str(line);
        } else if (line.starts_with(' ') || line.starts_with('\t')) && !lines.is_empty() {
            lines.last_mut().expect("checked").push_str(&line[1..]);
        } else {
            lines.push(line.to_string());
        }
        let last = lines.last().map(String::as_str).unwrap_or("");
        let upper = last.to_ascii_uppercase();
        qp_soft = upper.contains("QUOTED-PRINTABLE") && last.ends_with('=');
    }
    lines
}

/// Split `params` (after the name) on `;`, honouring double quotes.
fn split_params(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            ';' if !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn parse_line(line: &str) -> Option<VcardProperty> {
    // The value starts at the first colon outside quotes.
    let mut quoted = false;
    let mut colon = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ':' if !quoted => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut parts = split_params(head).into_iter();
    let name = parts.next()?.trim().to_ascii_uppercase();
    if name.is_empty() {
        return None;
    }
    let params: Vec<VcardParam> = parts
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((n, v)) => VcardParam {
                name: n.trim().to_ascii_uppercase(),
                value: v.trim().to_string(),
            },
            None => VcardParam {
                name: String::new(),
                value: p.trim().to_string(),
            },
        })
        .collect();
    let mut prop = VcardProperty {
        name,
        params,
        value: value.to_string(),
    };
    // vCard 2.1: quoted-printable values with a charset. Decode them to
    // plain text and drop the encoding parameters.
    let qp = prop.params.iter().any(|p| {
        (p.name == "ENCODING" || p.name.is_empty())
            && p.value.eq_ignore_ascii_case("QUOTED-PRINTABLE")
    });
    if qp {
        let bytes = decode_qp(&prop.value);
        let text = String::from_utf8(bytes.clone())
            .unwrap_or_else(|_| bytes.iter().map(|&b| b as char).collect());
        // Decoded text is plain; escape it so that values are always
        // stored in escaped form. Structured values keep their `;`.
        prop.value = text.replace('\r', "").replace('\n', "\\n");
        prop.params.retain(|p| {
            !((p.name == "ENCODING" || p.name.is_empty())
                && p.value.eq_ignore_ascii_case("QUOTED-PRINTABLE"))
                && p.name != "CHARSET"
        });
    }
    Some(prop)
}

/// Read every card in `text`. Lines outside BEGIN/END are ignored.
pub fn parse(text: &str) -> Vec<Card> {
    let mut cards = Vec::new();
    let mut cur: Option<Card> = None;
    for line in unfold(text) {
        if line.trim().is_empty() {
            continue;
        }
        let Some(p) = parse_line(&line) else {
            continue;
        };
        match (
            p.name.as_str(),
            p.value.trim().to_ascii_uppercase().as_str(),
        ) {
            ("BEGIN", "VCARD") => cur = Some(Vec::new()),
            ("END", "VCARD") => {
                if let Some(c) = cur.take() {
                    cards.push(c);
                }
            }
            _ => {
                if let Some(c) = cur.as_mut() {
                    c.push(p);
                }
            }
        }
    }
    cards
}

/// Fold a line at 75 bytes, never inside a UTF-8 character.
fn fold(line: &str, out: &mut String) {
    let mut start = 0;
    let mut first = true;
    while start < line.len() {
        let limit = if first { 75 } else { 74 };
        let mut end = (start + limit).min(line.len());
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        if !first {
            out.push(' ');
        }
        out.push_str(&line[start..end]);
        out.push_str("\r\n");
        start = end;
        first = false;
    }
    if line.is_empty() {
        out.push_str("\r\n");
    }
}

/// Write cards as vCard 3.0.
pub fn write(cards: &[Card]) -> String {
    let mut out = String::new();
    for card in cards {
        fold("BEGIN:VCARD", &mut out);
        fold("VERSION:3.0", &mut out);
        for p in card {
            let mut line = p.name.clone();
            for param in &p.params {
                line.push(';');
                if param.name.is_empty() {
                    line.push_str("TYPE=");
                } else {
                    line.push_str(&param.name);
                    line.push('=');
                }
                line.push_str(&param.value);
            }
            line.push(':');
            line.push_str(&p.value);
            fold(&line, &mut out);
        }
        fold("END:VCARD", &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_round_trip() {
        for s in [
            "plain",
            "a, b; c\\d",
            "line one\nline two",
            "",
            "æøå ; , \\n",
        ] {
            assert_eq!(unescape(&escape(s)), s);
        }
        assert_eq!(split_list("a,b\\,c, d ,,"), vec!["a", "b,c", "d"]);
    }

    #[test]
    fn reads_folded_quoted_and_grouped_lines() {
        let text = "junk\r\nBEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ånund\r\n  Olsen\r\nitem1.EMAIL;TYPE=INTERNET,WORK:a@example.org\r\nX-ODD;LABEL=\"a:b;c\":v\r\nEND:VCARD\r\n";
        let cards = parse(text);
        assert_eq!(cards.len(), 1);
        let c = &cards[0];
        assert_eq!(c[1].value, "Ånund Olsen");
        assert_eq!(c[2].name, "ITEM1.EMAIL");
        assert_eq!(c[2].base_name(), "EMAIL");
        assert_eq!(c[2].types(), vec!["internet", "work"]);
        assert_eq!(c[3].param("label"), Some("\"a:b;c\""));
        assert_eq!(c[3].value, "v");
    }

    #[test]
    fn reads_vcard_21_quoted_printable() {
        let text = "BEGIN:VCARD\nVERSION:2.1\nN;CHARSET=UTF-8;ENCODING=QUOTED-PRINTABLE:Ber=C3=B8;=\nP=C3=A5l\nNOTE;ENCODING=QUOTED-PRINTABLE:one=0D=0Atwo\nEMAIL;HOME;PREF:p@example.org\nEND:VCARD\n";
        let c = &parse(text)[0];
        assert_eq!(c[1].value, "Berø;Pål");
        assert!(c[1].params.is_empty());
        assert_eq!(unescape(&c[2].value), "one\ntwo");
        assert_eq!(c[3].types(), vec!["home", "pref"]);
    }

    #[test]
    fn folds_at_75_bytes_on_char_boundaries() {
        let card = vec![VcardProperty {
            name: "NOTE".into(),
            params: vec![],
            value: escape(&"ø".repeat(100)),
        }];
        let out = write(std::slice::from_ref(&card));
        assert!(out.split("\r\n").all(|l| l.len() <= 75));
        assert_eq!(parse(&out)[0][1..], card[..]);
    }
}
