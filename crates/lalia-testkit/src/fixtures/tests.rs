// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

use std::collections::{HashMap, HashSet};

use mail_parser::MessageParser;

use super::mbox::{LineEnding, MboxOptions, write_mbox};
use super::*;

fn small() -> Fixture {
    generate(&Config {
        count: 3000,
        seed: 7,
        large_every: 1500,
    })
}

#[test]
fn deterministic_for_seed() {
    let cfg = Config {
        count: 300,
        seed: 99,
        large_every: 0,
    };
    let a = generate(&cfg);
    let b = generate(&cfg);
    assert_eq!(a.manifest, b.manifest);
    let c = generate(&Config { seed: 100, ..cfg });
    assert_ne!(a.manifest.entries[0].sha256, c.manifest.entries[0].sha256);
}

#[test]
fn counts_and_hashes() {
    let fx = small();
    assert_eq!(fx.messages.len(), 3000);
    assert_eq!(fx.manifest.entries.len(), 3000);
    assert_eq!(fx.expunged.len(), 15);
    for (m, e) in fx.messages.iter().zip(&fx.manifest.entries) {
        assert_eq!(sha256_hex(&m.raw), e.sha256);
        assert_eq!(m.raw.len(), e.size);
        assert_eq!(m.folder, e.folder);
        assert!(m.raw.ends_with(b"\r\n"));
        // Canonical form: every LF is part of a CRLF.
        for (k, &b) in m.raw.iter().enumerate() {
            if b == b'\n' {
                assert_eq!(m.raw[k - 1], b'\r', "bare LF in message {}", e.index);
            }
        }
    }
}

#[test]
fn duplicates_are_planted_at_three_levels() {
    let fx = small();
    let mut by_level: HashMap<DupLevel, usize> = HashMap::new();
    for e in &fx.manifest.entries {
        if let Some(d) = &e.duplicate {
            *by_level.entry(d.level).or_default() += 1;
            let orig = &fx.manifest.entries[d.of];
            assert!(orig.duplicate.is_none());
            match d.level {
                DupLevel::Identical => assert_eq!(e.sha256, orig.sha256),
                DupLevel::MessageId => {
                    assert_ne!(e.sha256, orig.sha256);
                    assert_eq!(e.message_id, orig.message_id);
                }
                DupLevel::Content => {
                    assert_ne!(e.sha256, orig.sha256);
                    assert_ne!(e.message_id, orig.message_id);
                    assert_eq!((e.from.as_str(), e.date), (orig.from.as_str(), orig.date));
                }
            }
        }
    }
    assert_eq!(by_level[&DupLevel::Identical], 60);
    assert_eq!(by_level[&DupLevel::MessageId], 30);
    assert_eq!(by_level[&DupLevel::Content], 30);
}

#[test]
fn every_feature_occurs() {
    let fx = small();
    let seen: HashSet<&str> = fx
        .manifest
        .entries
        .iter()
        .flat_map(|e| e.features.iter().map(String::as_str))
        .collect();
    for f in [
        "missing_message_id",
        "missing_date",
        "bad_date",
        "utf8_headers",
        "from_lines",
        "no_subject",
        "empty_subject",
        "long_subject",
        "html_only",
        "inline_image",
        "forwarded_rfc822",
        "base64_text",
        "no_mime",
        "legacy_charset",
        "legacy_8bit",
        "remote_image",
        "html_script",
        "large_attachment",
        "filename_rfc2231",
        "filename_encoded_word",
        "filename_raw_utf8",
        "duplicate_identical",
        "duplicate_message_id",
        "duplicate_content",
    ] {
        assert!(seen.contains(f), "feature {f} never generated");
    }
    let e = &fx.manifest.entries;
    assert!(e.iter().any(|e| e.parent.is_some()));
    assert!(e.iter().any(|e| e.list_id.is_some()));
    assert!(e.iter().any(|e| !e.keywords.is_empty()));
    assert!(e.iter().any(|e| e.flags.flagged));
    assert!(e.iter().any(|e| e.flags.answered));
    assert!(e.iter().any(|e| e.flags.draft));
    assert!(e.iter().any(|e| e.attachments.iter().any(|a| a.shared)));
    assert!(fx.manifest.folders.contains(&"Ærlig talt".to_string()));
}

/// Every generated message parses, and the parser agrees with the manifest.
#[test]
fn parser_agrees_with_manifest() {
    let fx = small();
    let parser = MessageParser::default();
    for (m, e) in fx.messages.iter().zip(&fx.manifest.entries) {
        let msg = parser
            .parse(&m.raw)
            .unwrap_or_else(|| panic!("message {} does not parse", e.index));
        let odd = |f: &str| e.features.iter().any(|x| x == f);

        assert_eq!(
            msg.message_id(),
            e.message_id.as_deref(),
            "message-id of {}",
            e.index
        );

        let from = msg
            .from()
            .and_then(|a| a.first())
            .and_then(|a| a.address())
            .unwrap_or_default();
        assert_eq!(from.to_lowercase(), e.from, "from of {}", e.index);

        if !odd("no_subject") {
            let s = msg.subject().unwrap_or_default();
            assert_eq!(s, e.subject, "subject of {}", e.index);
        }

        if let Some(t) = e.date {
            let d = msg.date().unwrap_or_else(|| panic!("date of {}", e.index));
            assert_eq!(d.to_timestamp(), t, "date of {}", e.index);
        }

        let to: Vec<String> = msg
            .to()
            .map(|a| {
                a.mailboxes()
                    .filter_map(|x| x.address())
                    .map(|x| x.to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        assert_eq!(to, e.to, "to of {}", e.index);

        // Attachments: count and decoded content.
        // Images shown in the body (no Content-Disposition) count as
        // attachments too, once each.
        let mut ids = HashSet::new();
        let mut got: Vec<(String, String)> = msg
            .attachments()
            .chain(
                msg.text_body()
                    .chain(msg.html_body())
                    .filter(|p| p.role() == mail_parser::PartRole::MediaBody),
            )
            .filter(|p| ids.insert(p.id()))
            .map(|a| {
                let body = a.decoded().to_vec();
                (
                    a.attachment_name().unwrap_or_default().to_string(),
                    sha256_hex(&body),
                )
            })
            .collect();
        let mut want: Vec<(String, String)> = e
            .attachments
            .iter()
            .map(|a| (a.filename.clone(), a.sha256.clone()))
            .collect();
        got.sort();
        want.sort();
        assert_eq!(got, want, "attachments of {}", e.index);

        // The marker word is in the body text.
        if !odd("legacy_8bit") || e.marker.is_ascii() {
            let text: String = msg.text_bodies().collect::<Vec<_>>().join("\n");
            let html: String = msg.html_bodies().collect::<Vec<_>>().join("\n");
            assert!(
                text.contains(&e.marker) || html.contains(&e.marker),
                "marker of {}",
                e.index
            );
        }
    }
}

/// Reading the mbox back (mboxrd, dropping the Thunderbird headers, LF to
/// CRLF) gives the original bytes.
#[test]
fn mbox_round_trip() {
    let fx = generate(&Config {
        count: 800,
        seed: 5,
        large_every: 0,
    });
    for le in [LineEnding::Lf, LineEnding::Crlf] {
        let mut out = Vec::new();
        let msgs: Vec<&Message> = fx.messages.iter().collect();
        let exp: Vec<&Message> = fx.expunged.iter().collect();
        write_mbox(
            &mut out,
            &msgs,
            &exp,
            MboxOptions {
                line_ending: le,
                thunderbird_headers: true,
            },
        )
        .unwrap();
        let back = naive_mbox_read(&out);
        assert_eq!(back.len(), msgs.len() + exp.len());
        let live: Vec<Vec<u8>> = back
            .into_iter()
            .filter(|(x, _)| !x)
            .map(|(_, r)| r)
            .collect();
        assert_eq!(live.len(), msgs.len());
        for (got, m) in live.iter().zip(&msgs) {
            assert!(got == &m.raw, "round trip differs");
        }
    }
}

/// A deliberately simple reader used only to check the writer.
fn naive_mbox_read(data: &[u8]) -> Vec<(bool, Vec<u8>)> {
    let mut out = Vec::new();
    let mut cur: Option<Vec<Vec<u8>>> = None;
    let lines: Vec<&[u8]> = data.split(|&b| b == b'\n').collect();
    let finish = |cur: Vec<Vec<u8>>, out: &mut Vec<(bool, Vec<u8>)>| {
        let mut lines = cur;
        if lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        let mut expunged = false;
        let mut raw = Vec::new();
        for l in lines {
            if let Some(v) = l.strip_prefix(b"X-Mozilla-Status: ") {
                let s = u16::from_str_radix(std::str::from_utf8(v).unwrap(), 16).unwrap();
                expunged = s & 0x0008 != 0;
                continue;
            }
            if l.starts_with(b"X-Mozilla-Status2: ") || l.starts_with(b"X-Mozilla-Keys: ") {
                continue;
            }
            let gt = l.iter().take_while(|&&b| b == b'>').count();
            let l = if gt > 0 && l[gt..].starts_with(b"From ") {
                &l[1..]
            } else {
                &l[..]
            };
            raw.extend_from_slice(l);
            raw.extend_from_slice(b"\r\n");
        }
        out.push((expunged, raw));
    };
    for (k, line) in lines.iter().enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if k + 1 == lines.len() && line.is_empty() {
            break;
        }
        if line.starts_with(b"From ") {
            if let Some(c) = cur.take() {
                finish(c, &mut out);
            }
            cur = Some(Vec::new());
        } else if let Some(c) = cur.as_mut() {
            c.push(line.to_vec());
        }
    }
    if let Some(c) = cur.take() {
        finish(c, &mut out);
    }
    out
}
