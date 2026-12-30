// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! HTML mail in the style of the skin: the mail as sanitized, without the
//! sender's colours, backgrounds, fonts and shadows. What carries the
//! content stays: headings, bold and italic, lists, tables and their lines,
//! links, pictures, alignment and spacing, and that large text is large.
//! The UI adds a style sheet of its own.
//!
//! Text the sender has hidden is left out, since what hides it goes: the
//! line newsletters put first for the list of messages, in letters of no
//! size or in the colour of the background.
//!
//! This only takes away from what the sanitizer lets through, and it writes
//! every tag and text anew, so nothing can come back that was removed.

use std::borrow::Cow;
use std::cell::RefCell;

use cssparser::{Delimiter, ParseError, Parser, Token as Css};
use html5ever::LocalName;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};

/// What the sanitizer puts in the place of a style it takes away because it
/// loads something: the colours there are not known.
pub(crate) const LEFT_OUT: &str = "--left-out:1";

/// The size of letters when nothing is said, px.
const USUAL: f32 = 16.0;
/// Smaller letters than this are there to be hidden, px.
const HIDDEN_BELOW: f32 = 3.0;
/// Letters from this size stay larger than the rest, but at most `LARGEST`, px.
const LARGE: f32 = 18.0;
const LARGEST: f32 = 26.0;

type Rgb = (u8, u8, u8);

/// A colour as far as it is known.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Colour {
    Known(Rgb),
    /// Nothing is painted.
    Clear,
    Unknown,
}

/// How text looks at some place in the mail as it was sent.
#[derive(Clone, Copy)]
struct Look {
    letters: Colour,
    behind: Colour,
    size: f32,
    /// The size given in what is written here, when it is a large one.
    given: Option<f32>,
}

struct Open {
    name: LocalName,
    look: Look,
    hidden: bool,
}

struct Writer {
    out: String,
    open: Vec<Open>,
    start: Look,
}

struct Sink(RefCell<Writer>);

/// Restyle sanitized HTML. `original` is the mail before that, which says
/// whether the colour of the page is known.
pub(crate) fn restyle(clean: &str, original: &str) -> String {
    let start = Look {
        letters: Colour::Known((0, 0, 0)),
        behind: if plain_page(original) {
            Colour::Known((255, 255, 255))
        } else {
            Colour::Unknown
        },
        size: USUAL,
        given: None,
    };
    let sink = Sink(RefCell::new(Writer {
        out: String::with_capacity(clean.len()),
        open: Vec::new(),
        start,
    }));
    let tokenizer = Tokenizer::new(sink, TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(clean));
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut w = tokenizer.sink.0.into_inner();
    while let Some(o) = w.open.pop() {
        w.close(&o);
    }
    w.out
}

/// Whether the page is white for all that is known: no style sheet and no
/// background on the body, which the sanitizer takes away.
fn plain_page(original: &str) -> bool {
    let lower = original.to_ascii_lowercase();
    if lower.contains("<style") || lower.contains("<link") {
        return false;
    }
    lower.match_indices("<body").all(|(at, _)| {
        let tag = &lower[at..];
        let tag = &tag[..tag.find('>').unwrap_or(tag.len())];
        !tag.contains("bgcolor") && !tag.contains("background")
    })
}

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut w = self.0.borrow_mut();
        match token {
            Token::TagToken(tag) if tag.kind == TagKind::StartTag => w.start_tag(&tag),
            Token::TagToken(tag) => w.end_tag(&tag.name),
            Token::CharacterTokens(text) => w.text(&text),
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn is_void(name: &str) -> bool {
    matches!(
        name,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "wbr"
    )
}

/// Text, or the value of an attribute between quotation marks.
fn escape(out: &mut String, text: &str, quoted: bool) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quoted => out.push_str("&quot;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            c => out.push(c),
        }
    }
}

impl Writer {
    fn here(&self) -> (Look, bool) {
        self.open
            .last()
            .map_or((self.start, false), |o| (o.look, o.hidden))
    }

    fn close(&mut self, o: &Open) {
        if !o.hidden {
            self.out.push_str("</");
            self.out.push_str(&o.name);
            self.out.push('>');
        }
    }

    fn end_tag(&mut self, name: &LocalName) {
        if !self.open.iter().any(|o| o.name == *name) {
            return;
        }
        while let Some(o) = self.open.pop() {
            self.close(&o);
            if o.name == *name {
                break;
            }
        }
    }

    fn text(&mut self, text: &str) {
        let (look, hidden) = self.here();
        if hidden || (look.unseen() && !text.trim().is_empty()) {
            return;
        }
        escape(&mut self.out, text, false);
    }

    fn start_tag(&mut self, tag: &Tag) {
        let (outer, mut hidden) = self.here();
        let name: &str = &tag.name;
        let mut style = Style::default();
        let mut look = outer;
        // A link has a colour of its own when it is not given one.
        if name == "a" {
            look.letters = Colour::Unknown;
        }
        for a in &tag.attrs {
            let value = a.value.trim();
            match (name, &*a.name.local) {
                (_, "bgcolor") => look.paint(colour(&hashed(value))),
                ("font", "color") => look.write(colour(&hashed(value))),
                ("font", "size") => look.resize(font_size(value), &outer),
                _ => {}
            }
        }
        // The style counts for more than the attributes.
        if let Some(a) = tag.attrs.iter().find(|a| &*a.name.local == "style") {
            style.read(&a.value, &mut look, &outer);
        }
        hidden |= style.hides();
        if !hidden {
            self.out.push('<');
            self.out.push_str(name);
            for a in &tag.attrs {
                let key: &str = &a.name.local;
                if matches!(key, "style" | "bgcolor") || name == "font" {
                    continue;
                }
                self.out.push(' ');
                self.out.push_str(key);
                self.out.push_str("=\"");
                escape(&mut self.out, &a.value, true);
                self.out.push('"');
            }
            if look.given != outer.given {
                style.keep(
                    "font-size",
                    &look.given.map_or("1rem".into(), |px| format!("{px}px")),
                );
            }
            if !style.kept.is_empty() {
                self.out.push_str(" style=\"");
                escape(&mut self.out, &style.kept, true);
                self.out.push('"');
            }
            self.out.push('>');
        }
        if !is_void(name) {
            self.open.push(Open {
                name: tag.name.clone(),
                look,
                hidden,
            });
        }
    }
}

impl Look {
    /// Whether text here could not be seen in the mail as it was sent.
    fn unseen(&self) -> bool {
        if self.size < HIDDEN_BELOW {
            return true;
        }
        match (self.letters, self.behind) {
            (Colour::Clear, _) => true,
            (Colour::Known(a), Colour::Known(b)) => {
                a.0.abs_diff(b.0) <= 6 && a.1.abs_diff(b.1) <= 6 && a.2.abs_diff(b.2) <= 6
            }
            _ => false,
        }
    }

    /// A background; `None` when it names no colour.
    fn paint(&mut self, c: Option<Colour>) {
        if let Some(c) = c.filter(|c| *c != Colour::Clear) {
            self.behind = c;
        }
    }

    /// A colour for letters.
    fn write(&mut self, c: Option<Colour>) {
        if let Some(c) = c {
            self.letters = c;
        }
    }

    fn resize(&mut self, size: Option<Size>, outer: &Look) {
        let px = match size {
            Some(Size::Px(px)) => px,
            Some(Size::Times(n)) => outer.size * n,
            None => return,
        };
        self.size = px;
        self.given = (px >= LARGE).then(|| px.min(LARGEST).round());
    }
}

enum Size {
    Px(f32),
    /// Of the letters around it.
    Times(f32),
}

/// The size in `<font size>`: 1 to 7, or so much more or less than 3.
fn font_size(value: &str) -> Option<Size> {
    let n: i32 = value.parse().ok()?;
    let n = if value.starts_with(['+', '-']) {
        3 + n
    } else {
        n
    };
    let px = [10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0];
    Some(Size::Px(px[n.clamp(1, 7) as usize - 1]))
}

/// A size in a style.
fn length(value: &str) -> Option<Size> {
    let mut p = Parser::new(value);
    Some(match p.next().ok()? {
        Css::Number { value: 0.0, .. } => Size::Px(0.0),
        Css::Percentage { unit_value, .. } => Size::Times(*unit_value),
        Css::Dimension { value, unit, .. } => match unit.to_ascii_lowercase().as_str() {
            "px" => Size::Px(*value),
            "pt" => Size::Px(value * 4.0 / 3.0),
            "pc" => Size::Px(value * 16.0),
            "in" => Size::Px(value * 96.0),
            "cm" => Size::Px(value * 96.0 / 2.54),
            "mm" => Size::Px(value * 96.0 / 25.4),
            "em" => Size::Times(*value),
            "ex" | "ch" => Size::Times(value / 2.0),
            "rem" => Size::Px(value * USUAL),
            _ => return None,
        },
        Css::Ident(word) => match word.to_ascii_lowercase().as_str() {
            "xx-small" => Size::Px(9.0),
            "x-small" => Size::Px(10.0),
            "small" => Size::Px(13.0),
            "medium" => Size::Px(16.0),
            "large" => Size::Px(18.0),
            "x-large" => Size::Px(24.0),
            "xx-large" => Size::Px(32.0),
            "smaller" => Size::Times(0.83),
            "larger" => Size::Times(1.2),
            _ => return None,
        },
        _ => return None,
    })
}

/// Whether a value is nothing at all: `0`, `0px`, `0%`.
fn is_zero(value: &str) -> bool {
    match length(value) {
        Some(Size::Px(n) | Size::Times(n)) => n == 0.0,
        None => false,
    }
}

/// Attributes may leave out the `#`.
fn hashed(value: &str) -> Cow<'_, str> {
    if value.len() == 6 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        format!("#{value}").into()
    } else {
        value.into()
    }
}

/// The colour a value names, if it names one. It may stand among other
/// words (`background`); what loads or computes one is not known.
fn colour(value: &str) -> Option<Colour> {
    let mut p = Parser::new(value);
    let of = |rgb: Rgb, alpha: f32| match alpha {
        a if a < 0.05 => Colour::Clear,
        a if a > 0.95 => Colour::Known(rgb),
        _ => Colour::Unknown,
    };
    let mut found = None;
    while let Ok(token) = p.next().cloned() {
        match token {
            Css::Hash(h) | Css::IDHash(h) => {
                found = cssparser::color::parse_hash_color(h.as_bytes())
                    .ok()
                    .map(|(r, g, b, a)| of((r, g, b), a));
            }
            Css::Ident(word) => {
                if let Ok(rgb) = cssparser::color::parse_named_color(&word) {
                    found = Some(Colour::Known(rgb));
                } else if word.eq_ignore_ascii_case("transparent") {
                    found = Some(Colour::Clear);
                } else if ["windowtext", "inherit", "initial", "currentcolor"]
                    .iter()
                    .any(|w| word.eq_ignore_ascii_case(w))
                {
                    found = Some(Colour::Unknown);
                }
            }
            Css::Function(f) if f.eq_ignore_ascii_case("rgb") || f.eq_ignore_ascii_case("rgba") => {
                let parts = p.parse_nested_block(|p| {
                    let mut parts: Vec<f32> = Vec::new();
                    while let Ok(t) = p.next() {
                        match t {
                            Css::Number { value, .. } => parts.push(*value),
                            Css::Percentage { unit_value, .. } => {
                                let whole = if parts.len() < 3 { 255.0 } else { 1.0 };
                                parts.push(unit_value * whole);
                            }
                            _ => {}
                        }
                    }
                    Ok::<_, ParseError<()>>(parts)
                });
                found = Some(match parts.as_deref() {
                    Ok([r, g, b]) => of((*r as u8, *g as u8, *b as u8), 1.0),
                    Ok([r, g, b, a]) => of((*r as u8, *g as u8, *b as u8), *a),
                    _ => Colour::Unknown,
                });
            }
            Css::Function(_) | Css::UnquotedUrl(_) => return Some(Colour::Unknown),
            _ => {}
        }
    }
    found
}

/// What a `style` says, and what is kept of it.
#[derive(Default)]
struct Style {
    kept: String,
    /// Not shown at all: `display`, `visibility`, `opacity`, `mso-hide`.
    gone: bool,
    /// No room for it, which hides it if what is too large is cut off.
    no_room: bool,
    cut: bool,
}

impl Style {
    fn hides(&self) -> bool {
        self.gone || (self.no_room && self.cut)
    }

    fn keep(&mut self, name: &str, value: &str) {
        // Words and numbers only: nothing that loads, computes or ends the
        // declaration.
        let plain = |c: char| c.is_ascii_alphanumeric() || " .%,-".contains(c);
        if value.is_empty() || !value.chars().all(plain) {
            return;
        }
        if !self.kept.is_empty() {
            self.kept.push(';');
        }
        self.kept.push_str(name);
        self.kept.push(':');
        self.kept.push_str(value);
    }

    fn read(&mut self, text: &str, look: &mut Look, outer: &Look) {
        let mut p = Parser::new(text);
        while !p.is_exhausted() {
            let declaration = p.parse_until_after(Delimiter::Semicolon, |p| {
                let name = p.expect_ident()?.as_ref().to_ascii_lowercase();
                p.expect_colon()?;
                let from = p.position();
                while p.next().is_ok() {}
                Ok::<_, ParseError<()>>((name, p.slice_from(from)))
            });
            if let Ok((name, value)) = declaration {
                let lower = value.to_ascii_lowercase();
                let value = lower
                    .rsplit_once('!')
                    .filter(|(_, w)| w.trim() == "important")
                    .map_or(lower.as_str(), |(v, _)| v)
                    .trim();
                self.declaration(&name, value, look, outer);
            }
        }
    }

    fn declaration(&mut self, name: &str, value: &str, look: &mut Look, outer: &Look) {
        match name {
            "--left-out" => {
                look.behind = Colour::Unknown;
                look.letters = Colour::Unknown;
            }
            "color" if value == "inherit" => look.letters = outer.letters,
            "color" => look.write(colour(value)),
            "background" | "background-color" => look.paint(colour(value)),
            "background-image" if value != "none" => look.behind = Colour::Unknown,
            "font-size" => look.resize(length(value), outer),
            "font" => {
                // `font: bold 13px/1.5 Arial`
                for word in value.split_ascii_whitespace() {
                    match word {
                        "bold" | "bolder" | "600" | "700" | "800" | "900" => {
                            self.keep("font-weight", "bold")
                        }
                        "italic" | "oblique" => self.keep("font-style", "italic"),
                        _ => {
                            let size = word.split('/').next().unwrap_or(word);
                            if let Some(s) = length(size) {
                                look.resize(Some(s), outer);
                                // The names of fonts follow.
                                break;
                            }
                        }
                    }
                }
            }
            "display" if value == "none" => self.gone = true,
            "visibility" if matches!(value, "hidden" | "collapse") => self.gone = true,
            "opacity" => self.gone |= value.parse::<f32>().is_ok_and(|n| n < 0.05),
            "mso-hide" if value == "all" => self.gone = true,
            "height" | "max-height" if is_zero(value) => self.no_room = true,
            "overflow" if matches!(value, "hidden" | "clip") => self.cut = true,
            "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
                if is_line(value) {
                    self.keep(name, "1px solid");
                } else {
                    self.keep(name, "none");
                }
            }
            "width"
            | "max-width"
            | "display"
            | "float"
            | "clear"
            | "text-align"
            | "vertical-align"
            | "text-decoration"
            | "text-decoration-line"
            | "text-transform"
            | "font-weight"
            | "font-style"
            | "list-style"
            | "list-style-type"
            | "white-space"
            | "word-break"
            | "overflow-wrap"
            | "direction"
            | "table-layout"
            | "border-collapse"
            | "border-spacing" => self.keep(name, value),
            // Not those that pull text over other text.
            _ if (name.starts_with("padding") || name.starts_with("margin"))
                && !value.contains('-') =>
            {
                self.keep(name, value);
            }
            _ => {}
        }
    }
}

/// Whether a border is a line that can be seen.
fn is_line(value: &str) -> bool {
    let mut drawn = false;
    for word in value.split_ascii_whitespace() {
        match word {
            "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
                drawn = true;
            }
            "none" | "hidden" | "transparent" => return false,
            w if is_zero(w) => return false,
            _ => {}
        }
    }
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::{sanitize, sanitize_html};
    use std::collections::HashMap;

    /// As the reader does it.
    fn run(html: &str) -> String {
        let (clean, _) = sanitize(html, &HashMap::new(), false, true);
        restyle(&clean, html)
    }

    #[test]
    fn colours_and_fonts_go_and_the_content_stays() {
        let out = run(
            r##"<table width="600" bgcolor="#ffffff" cellpadding="14" style="background:#fff none no-repeat;box-shadow:0 0 3px red;width:600px!important"><tr><td align="center" style="color:#444;font-family:'A;B',Arial;padding:4px;text-align:center">
            <h1 style="font-family:Georgia;color:#1b4f72">T</h1><font color="red" face="Arial" size="2">f <b>b</b> <i>i</i></font>
            <a href="https://x.example/?a=1&amp;b=2" style="background:#1b4f72;color:#fff;font-weight:700">go</a><ul><li>one</li></ul><img src="data:image/png;base64,AAAA" width="10" alt="a &quot;b&quot;"></td></tr></table>"##,
        );
        for gone in [
            "color",
            "bgcolor",
            "background",
            "shadow",
            "Georgia",
            "Arial",
            "face",
            "#",
        ] {
            assert!(!out.contains(gone), "{gone} in {out}");
        }
        for kept in [
            r#"<table width="600" cellpadding="14" style="width:600px">"#,
            r#"<td align="center" style="padding:4px;text-align:center">"#,
            "<h1>T</h1>",
            "<font>f <b>b</b> <i>i</i></font>",
            r#"href="https://x.example/?a=1&amp;b=2""#,
            "font-weight:700",
            "<ul><li>one</li></ul>",
            r#"alt="a &quot;b&quot;""#,
        ] {
            assert!(out.contains(kept), "no {kept} in {out}");
        }
    }

    #[test]
    fn what_the_sender_has_hidden_stays_hidden() {
        for style in [
            "display:none",
            "DISPLAY : None !important",
            "visibility:hidden",
            "opacity:0",
            "opacity:0.0",
            "mso-hide:all",
            "max-height:0;overflow:hidden",
            "overflow:hidden;height:0px",
            "font-size:0",
            "font-size:1px",
            "font-size:1pt!important",
            "font:1px/1 Arial",
            "font-size:.1em",
            "color:transparent",
            "color:rgba(0,0,0,0)",
            "color:#fff",
            "color:#fefefe",
            "color:white",
            "color:rgb(255, 255, 255)",
            "color:#000;background:#000",
            "background-color:navy;color:#000080",
        ] {
            let out = run(&format!(
                r#"<div style="{style}">HID<span>DEN</span></div><p>seen</p>"#
            ));
            assert!(
                !out.contains("HID") && !out.contains("DEN"),
                "{style}: {out}"
            );
            assert!(out.contains("<p>seen</p>"), "{style}: {out}");
        }
        for html in [
            r##"<table bgcolor="#1b4f72"><tr><td><font color="#1b4f72">HIDDEN</font></td></tr></table>"##,
            r##"<table bgcolor="1b4f72"><tr><td><font color="1b4f72">HIDDEN</font></td></tr></table>"##,
            r#"<div style="background:#eee"><p><span style="color:#eee">HIDDEN</span></p></div>"#,
        ] {
            assert!(!run(html).contains("HIDDEN"), "{html}");
        }
    }

    #[test]
    fn what_could_be_seen_is_still_there() {
        for html in [
            // Light text on a dark background, near and far.
            r#"<p style="color:#fff;background:#000">SEEN</p>"#,
            r##"<table bgcolor="#1b4f72"><tr><td><p style="color:white">SEEN</p></td></tr></table>"##,
            r#"<p style="background:linear-gradient(red,blue);color:#fff">SEEN</p>"#,
            // The background is one that is not loaded, or said elsewhere.
            r#"<div style="background:url(http://x.example/dark.png)"><p style="color:#fff">SEEN</p></div>"#,
            r#"<style>.d{background:#000}</style><div class="d"><p style="color:#fff">SEEN</p></div>"#,
            r#"<html><body bgcolor="black"><p style="color:#fff">SEEN</p></body></html>"#,
            r#"<html><body style="background-color:#000"><p style="color:#fff">SEEN</p></body></html>"#,
            // No size around it, but its own; no height, but nothing cut off.
            r#"<div style="font-size:0"><span style="font-size:14px">SEEN</span></div>"#,
            r#"<div style="height:0"><p>SEEN</p></div>"#,
            r#"<div style="max-width:0;overflow:hidden">SEEN</div>"#,
            r#"<p style="opacity:0.8">SEEN</p>"#,
            // Values that say nothing.
            r#"<p style="color:nonsense;font-size:huge">SEEN</p>"#,
            r#"<p style="color:var(--x);background:none;font-size:calc(1px)">SEEN</p>"#,
            r#"<p style=";;:;color">SEEN</p>"#,
            r#"<p style="color:transparent;color:#333">SEEN</p>"#,
            // A link has its own colour.
            r##"<p style="color:#fff"><a href="https://x.example">SEEN</a></p>"##,
        ] {
            let out = run(html);
            assert!(out.contains("SEEN"), "{html} gave {out}");
        }
    }

    #[test]
    fn lines_and_large_letters_are_kept() {
        let out = run(
            r#"<td>x</td><table><tr><td style="border:solid windowtext 1.0pt;border-top:none">a</td><td style="border:0px solid red">b</td><td style="border-bottom:3px dashed #ccc">c</td></tr></table>"#,
        );
        assert!(
            out.contains(r#"<td style="border:1px solid;border-top:none">a"#),
            "{out}"
        );
        assert!(out.contains(r#"<td style="border:none">b"#), "{out}");
        assert!(
            out.contains(r#"<td style="border-bottom:1px solid">c"#),
            "{out}"
        );

        let out = run(
            r#"<p style="font-size:40px">A<span style="font-size:11px">B</span><span style="font-size:12px">C</span></p><p style="font-size:15pt">D</p><p style="font-size:13px">E</p><font size="5">F</font>"#,
        );
        assert_eq!(
            out,
            r#"<p style="font-size:26px">A<span style="font-size:1rem">B</span><span style="font-size:1rem">C</span></p><p style="font-size:20px">D</p><p>E</p><font style="font-size:24px">F</font>"#
        );
    }

    #[test]
    fn nothing_that_was_removed_comes_back() {
        let bad = r#"<p onclick="x()" style="color:red;background:url(http://t.example/a.png)">Hi "you" &lt;script&gt;x()&lt;/script&gt; &amp;lt;b&amp;gt;</p><script>alert(1)</script><a href="javascript:x()" title="&quot;&gt;&lt;img src=x onerror=x()&gt;">j</a><img src="https://t.example/p.gif"><p style="width:expression(x())">e</p><p style="width:10px;padding:url(http://t.example/b)">f</p>"#;
        let (clean, blocked) = sanitize(bad, &HashMap::new(), false, true);
        let out = restyle(&clean, bad);
        assert!(blocked > 0);
        for gone in [
            "<script",
            "onclick",
            "javascript",
            "t.example",
            "url(",
            "expression",
            "<img src=\"x",
        ] {
            assert!(!out.contains(gone), "{gone} in {out}");
        }
        // Text stays text, once and twice encoded.
        assert!(
            out.contains("Hi \"you\" &lt;script&gt;x()&lt;/script&gt; &amp;lt;b&amp;gt;"),
            "{out}"
        );
        // Sanitizing it again finds nothing more to take away.
        let (again, more) = sanitize_html(&out, &HashMap::new(), false);
        assert_eq!((again.as_str(), more), (out.as_str(), 0));
    }

    #[test]
    fn odd_mail_is_taken_as_it_is() {
        assert_eq!(run(""), "");
        assert_eq!(run("a & b < c"), "a &amp; b &lt; c");
        assert_eq!(run("<b><i>x</b>y</i><br>z"), "<b><i>x</i></b><i>y</i><br>z");
        let deep = format!("{}x{}", "<div>".repeat(2000), "</div>".repeat(2000));
        assert!(run(&deep).contains('x'));
    }
}
