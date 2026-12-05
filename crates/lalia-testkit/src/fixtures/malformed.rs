// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Mail broken in known ways, for the robustness check of milestone M3
//! (PLAN.md section 8): a fixed corpus of hand-made cases, and seeded
//! random damage to ordinary fixture mail. Everything is synthetic.

use std::io;
use std::path::Path;

use super::mbox::{MboxOptions, write_mbox};
use super::{Config, Flags, Message, files, generate};
use crate::rng::Rng;

/// One broken message and what is wrong with it.
pub struct Broken {
    pub kind: &'static str,
    pub raw: Vec<u8>,
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for (i, c) in data.chunks(3).enumerate() {
        if i > 0 && i % 19 == 0 {
            out.push_str("\r\n");
        }
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                out.push(T[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

const HEAD: &str = "From: Sender <sender@example.org>\r\nTo: you@example.net\r\nDate: Mon, 02 Mar 2026 10:00:00 +0000\r\n";

fn simple(subject: &str, extra: &str, body: &str) -> Vec<u8> {
    format!(
        "{HEAD}Subject: {subject}\r\nMessage-ID: <{}@malformed.example>\r\n{extra}\r\n{body}",
        subject.replace(' ', "-")
    )
    .into_bytes()
}

fn with_attachment(subject: &str, mime: &str, name: &str, data: &[u8]) -> Vec<u8> {
    simple(
        subject,
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b1\"\r\n",
        &format!(
            "--b1\r\nContent-Type: text/plain\r\n\r\nSee attached.\r\n--b1\r\nContent-Type: {mime}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--b1--\r\n",
            b64(data)
        ),
    )
}

/// A PNG whose header claims `w` × `h` pixels, with too little data.
fn png_claiming(w: u32, h: u32) -> Vec<u8> {
    let mut p = files::png(4, 4, [10, 20, 30], [200, 100, 50]);
    // The IHDR chunk starts at byte 8: length (4), "IHDR" (4), width, height.
    p[16..20].copy_from_slice(&w.to_be_bytes());
    p[20..24].copy_from_slice(&h.to_be_bytes());
    p
}

/// The fixed corpus. Each case is a whole message (no mbox "From " line).
pub fn corpus() -> Vec<Broken> {
    let mut v: Vec<Broken> = Vec::new();
    let mut add = |kind: &'static str, raw: Vec<u8>| v.push(Broken { kind, raw });

    // Shape of the message.
    add("empty", Vec::new());
    add("one byte", b"x".to_vec());
    add(
        "headers only, no blank line",
        format!("{HEAD}Subject: headers only").into_bytes(),
    );
    add(
        "cut off inside a header",
        b"From: Sender <sender@exam".to_vec(),
    );
    add(
        "no headers at all",
        b"\r\n\r\nJust a body, nothing else.\r\n".to_vec(),
    );
    add(
        "not mail",
        (0..4000u32).map(|i| (i * 7 % 251) as u8).collect(),
    );
    add("only NUL bytes", vec![0; 3000]);
    add(
        "NUL bytes in headers and body",
        simple("nul\0subject", "X-Nul: a\0b\r\n", "body\0with\0nuls\r\n"),
    );
    add(
        "bare CR line ends",
        format!("{HEAD}Subject: cr only\r\n\r\nline one\rline two\r")
            .replace("\r\n", "\r")
            .into_bytes(),
    );
    add("mixed line ends", b"From: a@example.org\nSubject: mixed\r\nDate: Mon, 02 Mar 2026 10:00:00 +0000\r\r\n\nbody\n\r\n".to_vec());
    add(
        "a 2 MB line without a line end",
        simple("long line", "", &"x".repeat(2 << 20)),
    );
    add(
        "a 1 MB subject",
        simple(&"S".repeat(1 << 20), "", "body\r\n"),
    );
    add(
        "40,000 header fields",
        simple(
            "many fields",
            &"X-Field: value\r\n".repeat(40_000),
            "body\r\n",
        ),
    );
    add(
        "header folded 20,000 times",
        simple(
            "folded",
            &format!("X-Folded: a{}\r\n", "\r\n b".repeat(20_000)),
            "body\r\n",
        ),
    );
    add(
        "header without a colon",
        simple("no colon", "This is not a header\r\n", "body\r\n"),
    );
    add(
        "header names with spaces and 8-bit bytes",
        simple(
            "odd names",
            "X Bad Name: v\r\nX-\u{f8}\u{e6}: v\r\n",
            "body\r\n",
        ),
    );

    // Dates.
    for (kind, date) in [
        ("date: words", "yesterday"),
        ("date: impossible", "Fri, 31 Feb 2026 25:61:61 +9999"),
        ("date: year 99999", "Mon, 02 Mar 99999 10:00:00 +0000"),
        ("date: before 1900", "Mon, 01 Jan 1800 00:00:00 +0000"),
        ("date: empty", ""),
        ("date: huge number", "99999999999999999999999999999999"),
    ] {
        add(
            kind,
            format!("From: a@example.org\r\nSubject: {kind}\r\nDate: {date}\r\n\r\nbody\r\n")
                .into_bytes(),
        );
    }
    add(
        "two Date headers",
        format!(
            "{HEAD}Date: Tue, 03 Mar 2026 10:00:00 +0000\r\nSubject: two dates\r\n\r\nbody\r\n"
        )
        .into_bytes(),
    );

    // Addresses and identifiers.
    add("broken addresses", b"From: \"unclosed <a@\r\nTo: ,,,;;;<<>>@@\r\nCc: =?utf-8?B?!!!?= <x@y>\r\nSubject: addresses\r\n\r\nbody\r\n".to_vec());
    add(
        "5,000 recipients",
        simple(
            "many recipients",
            &format!(
                "Cc: {}\r\n",
                (0..5000)
                    .map(|i| format!("r{i}@example.net"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "body\r\n",
        ),
    );
    add(
        "a Message-ID of 100 kB",
        simple(
            "long id",
            &format!("References: <{}@x>\r\n", "i".repeat(100_000)),
            "body\r\n",
        ),
    );
    add(
        "50,000 references",
        simple(
            "many references",
            &format!(
                "References: {}\r\n",
                (0..50_000)
                    .map(|i| format!("<r{i}@malformed.example>"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            "body\r\n",
        ),
    );
    add("references itself", b"From: a@example.org\r\nSubject: self\r\nMessage-ID: <self@malformed.example>\r\nIn-Reply-To: <self@malformed.example>\r\nReferences: <self@malformed.example>\r\n\r\nbody\r\n".to_vec());

    // Character sets and encoded words.
    add("8-bit headers without a charset", b"From: J\xf8rgen <j@example.org>\r\nSubject: S\xf8knad \xff\xfe\r\n\r\nbody \xe6\xf8\xe5\r\n".to_vec());
    add(
        "invalid UTF-8 declared as UTF-8",
        simple(
            "bad utf8",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "\u{0}\r\n",
        )
        .into_iter()
        .chain(b"\xc3\x28\xa0\xa1\xf0\x28\x8c\xbc\r\n".iter().copied())
        .collect(),
    );
    add(
        "unknown charset",
        simple(
            "unknown charset",
            "Content-Type: text/plain; charset=x-klingon\r\n",
            "Qapla'\r\n",
        ),
    );
    add("broken encoded words", b"From: =?utf-8?Q?=ZZ=?= <a@example.org>\r\nSubject: =?utf-8?B?####?= =?unknown?Q?abc?= =?utf-8?X?abc?= =?=?=\r\n\r\nbody\r\n".to_vec());
    add(
        "UTF-7 with bad sequences",
        simple(
            "utf7",
            "Content-Type: text/plain; charset=utf-7\r\n",
            "+AGEAYgBj- +!!!- +\r\n",
        ),
    );

    // Transfer encodings.
    add(
        "bad base64",
        simple(
            "bad base64",
            "Content-Transfer-Encoding: base64\r\n",
            "!!!not*base64***\r\nQUJD=\r\n=\r\n",
        ),
    );
    add(
        "bad quoted-printable",
        simple(
            "bad qp",
            "Content-Transfer-Encoding: quoted-printable\r\n",
            "a=ZZb=\r\nc=4\r\n=",
        ),
    );
    add(
        "unknown transfer encoding",
        simple(
            "x-uuencode",
            "Content-Transfer-Encoding: x-uuencode\r\n",
            "begin 644 f\r\n#86)C\r\nend\r\n",
        ),
    );
    add(
        "binary data marked 7bit",
        simple(
            "binary 7bit",
            "Content-Transfer-Encoding: 7bit\r\n",
            &String::from_utf8_lossy(&(0..=255u8).collect::<Vec<_>>()),
        ),
    );

    // MIME structure.
    add(
        "multipart without a boundary",
        simple(
            "no boundary",
            "MIME-Version: 1.0\r\nContent-Type: multipart/mixed\r\n",
            "--x\r\n\r\npart\r\n--x--\r\n",
        ),
    );
    add(
        "multipart with an empty boundary",
        simple(
            "empty boundary",
            "Content-Type: multipart/mixed; boundary=\"\"\r\n",
            "--\r\n\r\npart\r\n----\r\n",
        ),
    );
    add(
        "multipart never closed",
        simple(
            "never closed",
            "Content-Type: multipart/mixed; boundary=b\r\n",
            "--b\r\nContent-Type: text/plain\r\n\r\nfirst\r\n--b\r\nContent-Type: text/plain\r\n\r\nsecond, then the end of the file",
        ),
    );
    add(
        "multipart with no parts",
        simple(
            "no parts",
            "Content-Type: multipart/mixed; boundary=b\r\n",
            "nothing here\r\n",
        ),
    );
    add(
        "boundary inside a part",
        simple(
            "boundary in part",
            "Content-Type: multipart/mixed; boundary=b\r\n",
            "--b\r\n\r\nline --b inside\r\n--b\r\n--b\r\n--b--\r\n--b--\r\n",
        ),
    );
    add(
        "garbage Content-Type",
        simple(
            "garbage type",
            "Content-Type: ;;;==\"\"\"; ; charset=\r\n",
            "body\r\n",
        ),
    );
    add(
        "10,000 parts",
        simple(
            "many parts",
            "Content-Type: multipart/mixed; boundary=p\r\n",
            &format!(
                "{}--p--\r\n",
                "--p\r\nContent-Type: text/plain\r\n\r\nx\r\n".repeat(10_000)
            ),
        ),
    );
    {
        // Multiparts nested 3,000 deep.
        let depth = 3000;
        let mut body = String::new();
        for i in 0..depth {
            body.push_str(&format!(
                "--n{i}\r\nContent-Type: multipart/mixed; boundary=n{}\r\n\r\n",
                i + 1
            ));
        }
        body.push_str(&format!(
            "--n{depth}\r\nContent-Type: text/plain\r\n\r\ndeep\r\n"
        ));
        for i in (0..=depth).rev() {
            body.push_str(&format!("--n{i}--\r\n"));
        }
        add(
            "multipart nested 3,000 deep",
            simple(
                "deep multipart",
                "Content-Type: multipart/mixed; boundary=n0\r\n",
                &body,
            ),
        );
    }
    {
        // Attached messages nested 1,000 deep.
        let mut inner = "Subject: innermost\r\n\r\nbottom\r\n".to_string();
        for _ in 0..1000 {
            inner = format!("Subject: wrapper\r\nContent-Type: message/rfc822\r\n\r\n{inner}");
        }
        add(
            "attached messages nested 1,000 deep",
            simple("deep rfc822", "Content-Type: message/rfc822\r\n", &inner),
        );
    }
    add(
        "attached message that is broken",
        simple(
            "broken rfc822",
            "Content-Type: multipart/mixed; boundary=m\r\n",
            "--m\r\nContent-Type: message/rfc822\r\n\r\nFrom: <<<\r\nContent-Type: multipart/mixed; boundary=\r\n\r\n--\r\n--m--\r\n",
        ),
    );

    // HTML.
    add(
        "HTML nested 100,000 deep",
        simple(
            "deep html",
            "Content-Type: text/html\r\n",
            &format!("{}x{}", "<div>".repeat(100_000), "</div>".repeat(100_000)),
        ),
    );
    add(
        "HTML with scripts and tricks",
        simple(
            "html tricks",
            "Content-Type: text/html\r\n",
            "<scr<script>ipt>alert(1)</script><img src=x onerror=alert(1)><a href=\"javascript:alert(1)\">x</a><svg><script>alert(1)</script></svg><style>@import url(http://t.example/x.css);body{background:url(http://t.example/p.png);width:expression(alert(1))}</style><iframe src=\"http://t.example\"></iframe><meta http-equiv=\"refresh\" content=\"0;url=http://t.example\"><base href=\"http://t.example/\"><form action=\"http://t.example\"><input name=p type=password></form><!--",
        ),
    );
    add(
        "HTML with a 1 MB attribute",
        simple(
            "big attribute",
            "Content-Type: text/html\r\n",
            &format!("<p title=\"{}\">x</p>", "a".repeat(1 << 20)),
        ),
    );

    // Attachments.
    add("attachment cut off in the middle", {
        let mut m = with_attachment(
            "cut attachment",
            "application/pdf",
            "cut.pdf",
            &files::pdf("cut", &vec!["one".to_string(); 40]),
        );
        let n = m.len() * 2 / 3;
        m.truncate(n);
        m
    });
    add(
        "picture: truncated PNG",
        with_attachment(
            "truncated png",
            "image/png",
            "t.png",
            &files::png(64, 64, [0, 0, 0], [255, 255, 255])[..60],
        ),
    );
    add(
        "picture: PNG claiming 100,000 × 100,000 pixels",
        with_attachment(
            "huge png",
            "image/png",
            "huge.png",
            &png_claiming(100_000, 100_000),
        ),
    );
    add(
        "picture: PNG claiming 19,000 × 19,000 pixels",
        with_attachment(
            "big png",
            "image/png",
            "big.png",
            &png_claiming(19_000, 19_000),
        ),
    );
    add(
        "picture: garbage labelled JPEG",
        with_attachment(
            "bad jpeg",
            "image/jpeg",
            "bad.jpg",
            b"\xff\xd8\xff\xe0garbage garbage garbage",
        ),
    );
    add(
        "picture: garbage labelled GIF",
        with_attachment(
            "bad gif",
            "image/gif",
            "bad.gif",
            b"GIF89a\xff\xff\xff\xff\x00\x00",
        ),
    );
    add(
        "picture: garbage labelled TIFF",
        with_attachment(
            "bad tiff",
            "image/tiff",
            "bad.tif",
            b"II*\x00\xff\xff\xff\x7f",
        ),
    );
    add(
        "picture: garbage labelled WebP",
        with_attachment(
            "bad webp",
            "image/webp",
            "bad.webp",
            b"RIFF\xff\xff\xff\xffWEBPVP8 ",
        ),
    );
    add(
        "picture: empty",
        with_attachment("empty png", "image/png", "empty.png", b""),
    );
    add(
        "PDF that is not a PDF",
        with_attachment(
            "bad pdf",
            "application/pdf",
            "bad.pdf",
            b"%PDF-1.7\n%garbage\n1 0 obj << /Type /Catalog /Pages 9 0 R >>\n%%EOF",
        ),
    );
    add(
        "file names that try to escape",
        simple(
            "names",
            "Content-Type: multipart/mixed; boundary=f\r\n",
            &format!(
                "--f\r\nContent-Disposition: attachment; filename=\"../../../etc/passwd\"\r\n\r\nx\r\n--f\r\nContent-Disposition: attachment; filename=\"C:\\\\Windows\\\\a.exe\"\r\n\r\nx\r\n--f\r\nContent-Disposition: attachment; filename=\"a\0b\r\n.txt\"\r\n\r\nx\r\n--f\r\nContent-Disposition: attachment; filename*=utf-8''%ZZ%%%\r\n\r\nx\r\n--f\r\nContent-Disposition: attachment; filename=\"{}\"\r\n\r\nx\r\n--f\r\nContent-Disposition: attachment; filename=\"\"\r\n\r\nx\r\n--f--\r\n",
                "n".repeat(10_000)
            ),
        ),
    );
    v
}

/// Damage `raw` at random in one of several ways.
pub fn damage(raw: &[u8], rng: &mut Rng) -> Vec<u8> {
    let mut m = raw.to_vec();
    if m.is_empty() {
        return rng.bytes(64);
    }
    let rounds = 1 + rng.below(4);
    for _ in 0..rounds {
        let at = rng.below(m.len() as u64 + 1) as usize;
        match rng.below(10) {
            // Cut off.
            0 => m.truncate(at),
            // Flip bytes.
            1 => {
                for _ in 0..1 + rng.below(20) {
                    if m.is_empty() {
                        break;
                    }
                    let i = rng.below(m.len() as u64) as usize;
                    m[i] ^= 1 << rng.below(8);
                }
            }
            // Random bytes in the middle.
            2 => {
                let n = 1 + rng.below(200) as usize;
                let junk = rng.bytes(n);
                m.splice(at..at, junk);
            }
            // Drop a stretch.
            3 => {
                let end = (at + 1 + rng.below(500) as usize).min(m.len());
                m.drain(at.min(end)..end);
            }
            // Repeat a stretch many times.
            4 => {
                let end = (at + 1 + rng.below(80) as usize).min(m.len());
                let piece = m[at.min(end)..end].to_vec();
                let times = 1 + rng.below(300) as usize;
                let rep: Vec<u8> = piece
                    .iter()
                    .copied()
                    .cycle()
                    .take(piece.len() * times)
                    .collect();
                m.splice(at..at, rep);
            }
            // A boundary-looking or header-looking line.
            5 => {
                let line: &[u8] = rng.pick(&[
                    &b"\r\n--\r\n"[..],
                    b"\r\n--b1--\r\n",
                    b"\r\nContent-Type: multipart/mixed; boundary=\"zz\"\r\n\r\n--zz\r\n",
                    b"\r\nContent-Transfer-Encoding: base64\r\n\r\n",
                    b"\r\n\r\n",
                    b"\r\nFrom nobody Mon Mar  2 10:00:00 2026\r\n",
                    b"=?utf-8?B?",
                    b"\0",
                ]);
                m.splice(at..at, line.iter().copied());
            }
            // Line ends changed.
            6 => {
                let lf = rng.chance(0.5);
                m = if lf {
                    m.into_iter().filter(|&b| b != b'\r').collect()
                } else {
                    m.into_iter()
                        .map(|b| if b == b'\n' { b'\r' } else { b })
                        .collect()
                };
            }
            // Bit 8 set everywhere in a stretch (mojibake).
            7 => {
                let end = (at + 1 + rng.below(300) as usize).min(m.len());
                for b in &mut m[at.min(end)..end] {
                    *b |= 0x80;
                }
            }
            // Swap two halves.
            8 => {
                let mid = at.min(m.len());
                m.rotate_left(mid);
            }
            // Duplicate the whole message into itself.
            _ => {
                let copy = m.clone();
                m.splice(at..at, copy);
            }
        }
        if m.len() > 8 << 20 {
            m.truncate(8 << 20);
        }
    }
    m
}

/// Ordinary fixture mail, each message damaged at random: `count` messages
/// from the seed.
pub fn damaged(count: usize, seed: u64) -> Vec<Vec<u8>> {
    let fx = generate(&Config {
        count: count.clamp(1, 2000),
        seed,
        large_every: 0,
    });
    let mut rng = Rng::new(seed ^ 0x5eed_da4a_6e00);
    (0..count)
        .map(|i| damage(&fx.messages[i % fx.messages.len()].raw, &mut rng))
        .collect()
}

fn message(raw: Vec<u8>, i: usize) -> Message {
    Message {
        raw,
        folder: "Inbox".into(),
        flags: Flags::default(),
        keywords: Vec::new(),
        received: 1_772_445_600 + i as i64 * 60,
    }
}

/// Write `messages` as `mail.mbox` and as a Maildir in `maildir/`, both
/// under `dir`. An empty message cannot be told apart in an mbox, so it
/// goes in the Maildir only.
pub fn write(dir: &Path, messages: &[Vec<u8>]) -> io::Result<()> {
    std::fs::create_dir_all(dir.join("maildir/cur"))?;
    std::fs::create_dir_all(dir.join("maildir/new"))?;
    std::fs::create_dir_all(dir.join("maildir/tmp"))?;
    let all: Vec<Message> = messages
        .iter()
        .enumerate()
        .map(|(i, m)| message(m.clone(), i))
        .collect();
    let in_mbox: Vec<&Message> = all.iter().filter(|m| !m.raw.is_empty()).collect();
    write_mbox(
        std::fs::File::create(dir.join("mail.mbox"))?,
        &in_mbox,
        &[],
        MboxOptions {
            thunderbird_headers: false,
            ..MboxOptions::default()
        },
    )?;
    for (i, m) in all.iter().enumerate() {
        std::fs::write(
            dir.join(format!(
                "maildir/cur/{}.{i}.malformed{}2,S",
                m.received,
                super::maildir::INFO_SEPARATOR
            )),
            &m.raw,
        )?;
    }
    Ok(())
}
