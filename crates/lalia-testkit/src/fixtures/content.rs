// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! Synthetic people, mailing lists and text. Every address uses a domain
//! reserved for examples (RFC 2606), so no fixture can reach a real person.

use crate::rng::Rng;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone)]
pub struct MailingList {
    pub name: &'static str,
    pub id: &'static str,
    pub address: &'static str,
}

/// The owner of the fixture mailbox.
pub fn me() -> Person {
    Person {
        name: "Lalia Tester".into(),
        address: "tester@example.org".into(),
    }
}

pub const LISTS: &[MailingList] = &[
    MailingList {
        name: "rust-users",
        id: "rust-users.lists.example.org",
        address: "rust-users@lists.example.org",
    },
    MailingList {
        name: "birdwatch",
        id: "birdwatch.groups.example.net",
        address: "birdwatch@groups.example.net",
    },
    MailingList {
        name: "kor-nytt",
        id: "kor-nytt.example.com",
        address: "kor-nytt@example.com",
    },
    MailingList {
        name: "announce",
        id: "announce.news.example.org",
        address: "announce@news.example.org",
    },
];

const FIRST: &[&str] = &[
    "Anna",
    "Bjørn",
    "Chen",
    "Dagny",
    "Emil",
    "Fatima",
    "Gunnar",
    "Hiroshi",
    "Ingrid",
    "Jonas",
    "Kari",
    "Lars",
    "Maja",
    "Nils",
    "Olga",
    "Pål",
    "Quentin",
    "Ragnhild",
    "Søren",
    "Tove",
    "Ulrich",
    "Vera",
    "William",
    "Ximena",
    "Yusuf",
    "Zoë",
    "Åse",
    "Øystein",
    "Ærle",
    "José",
    "François",
    "Małgorzata",
    "Ľubomír",
    "Siobhán",
    "Björk",
    "Dmitri",
    "Aiko",
    "Priya",
    "Kwame",
    "Leila",
];
const LAST: &[&str] = &[
    "Hansen",
    "Johansen",
    "Olsen",
    "Larsen",
    "Andersen",
    "Pedersen",
    "Nilsen",
    "Kristiansen",
    "Jensen",
    "Karlsen",
    "Berg",
    "Haugen",
    "Hagen",
    "Bakken",
    "Lie",
    "Dahl",
    "Müller",
    "Schmidt",
    "García",
    "Núñez",
    "O'Brien",
    "Kowalski",
    "Novák",
    "Wang",
    "Tanaka",
    "Okafor",
    "Sharma",
    "Lindqvist",
    "Østby",
    "Søndergård",
];
/// Names written in non-Latin scripts.
const OTHER_SCRIPT: &[&str] = &[
    "王小明",
    "李华",
    "山田太郎",
    "佐藤花子",
    "Иван Петров",
    "Мария Иванова",
    "Νίκος Παπαδόπουλος",
    "שרה כהן",
    "محمد علي",
    "김민수",
];
const DOMAINS: &[&str] = &[
    "example.org",
    "example.com",
    "example.net",
    "mail.example.org",
    "post.example.com",
    "uni.example.edu",
    "firma.example.no",
    "example.co.uk",
];

fn ascii_fold(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            'æ' | 'Æ' => out.push_str("ae"),
            'ø' | 'Ø' | 'ö' | 'Ö' | 'ó' | 'ò' => out.push('o'),
            'å' | 'Å' | 'á' | 'à' | 'ä' | 'Ä' => out.push('a'),
            'é' | 'è' | 'ë' => out.push('e'),
            'í' | 'ì' => out.push('i'),
            'ú' | 'ü' => out.push('u'),
            'ñ' => out.push('n'),
            'ç' => out.push('c'),
            'ł' => out.push('l'),
            'Ľ' | 'ľ' => out.push('l'),
            c if c.is_ascii_alphanumeric() => out.push(c.to_ascii_lowercase()),
            _ => {}
        }
    }
    out
}

/// A fixed population of correspondents.
pub fn people(rng: &mut Rng, n: usize) -> Vec<Person> {
    let mut out: Vec<Person> = Vec::with_capacity(n);
    let mut seen = std::collections::HashSet::new();
    while out.len() < n {
        let (name, local) = if rng.chance(0.06) {
            let name = rng.pick(OTHER_SCRIPT).to_string();
            (name, format!("user{}", rng.below(10_000)))
        } else {
            let f = rng.pick(FIRST);
            let l = rng.pick(LAST);
            let local = match rng.below(4) {
                0 => format!("{}.{}", ascii_fold(f), ascii_fold(l)),
                1 => format!("{}{}", &ascii_fold(f)[..1], ascii_fold(l)),
                2 => ascii_fold(f),
                _ => format!("{}_{}{}", ascii_fold(f), ascii_fold(l), rng.below(100)),
            };
            (format!("{f} {l}"), local)
        };
        let address = format!("{local}@{}", rng.pick(DOMAINS));
        if seen.insert(address.clone()) {
            // Some senders show no name, and some mix case in the address,
            // which must be matched case-insensitively.
            let name = if rng.chance(0.05) {
                String::new()
            } else {
                name
            };
            let address = if rng.chance(0.03) {
                address.to_uppercase()
            } else {
                address
            };
            out.push(Person { name, address });
        }
    }
    out
}

const WORDS: &[&str] = &[
    "the",
    "meeting",
    "project",
    "report",
    "budget",
    "weekend",
    "garden",
    "concert",
    "rehearsal",
    "train",
    "ticket",
    "invoice",
    "draft",
    "review",
    "update",
    "question",
    "answer",
    "photo",
    "summer",
    "winter",
    "cabin",
    "mountain",
    "fjord",
    "harbour",
    "coffee",
    "lunch",
    "dinner",
    "release",
    "compiler",
    "borrow",
    "checker",
    "lifetime",
    "trait",
    "async",
    "server",
    "client",
    "migrate",
    "schedule",
    "deadline",
    "contract",
    "proposal",
    "agenda",
    "minutes",
    "please",
    "thanks",
    "tomorrow",
    "today",
    "Monday",
    "Friday",
    "and",
    "with",
    "for",
    "about",
    "from",
    "hytte",
    "møte",
    "sommerferie",
    "blåbær",
    "smørbrød",
    "kanelbolle",
    "fotball",
    "nyttår",
    "påske",
    "årsmøte",
    "øving",
    "vær",
    "takk",
    "hilsen",
    "gjerne",
    "kanskje",
    "ærlig",
    "café",
    "naïve",
    "façade",
    "Grüße",
    "Straße",
    "€",
    "piñata",
    "jalapeño",
    "crème",
    "eagle",
    "heron",
    "sparrow",
    "binoculars",
    "migration",
    "wetland",
    "sighting",
];
const TOPICS: &[&str] = &[
    "Budget",
    "Meeting",
    "Weekend plans",
    "Invoice",
    "Holiday photos",
    "Release notes",
    "Rehearsal",
    "Contract",
    "Proposal",
    "Quarterly report",
    "Dinner",
    "Train tickets",
    "Sommerferie",
    "Årsmøte",
    "Hyttetur",
    "Øvelse torsdag",
    "Kanelboller",
    "Bird count",
    "Heron sighting",
    "Compiler error",
    "Borrow checker question",
    "New crate",
    "Café",
];
const QUALIFIERS: &[&str] = &[
    "",
    "",
    "",
    "for next week",
    "draft",
    "update",
    "final",
    "question",
    "2nd round",
    "neste uke",
    "– viktig",
    "(urgent)",
    "follow-up",
    "notes",
    "på fredag",
    "€ estimate",
];

pub fn subject(rng: &mut Rng) -> String {
    let t = rng.pick(TOPICS);
    let q = rng.pick(QUALIFIERS);
    if q.is_empty() {
        t.to_string()
    } else {
        format!("{t} {q}")
    }
}

pub fn sentence(rng: &mut Rng) -> String {
    let n = rng.range(5, 14) as usize;
    let mut words: Vec<&str> = (0..n).map(|_| *rng.pick(WORDS)).collect();
    let mut s = String::new();
    let first = words.remove(0);
    let mut cs = first.chars();
    if let Some(c) = cs.next() {
        s.extend(c.to_uppercase());
        s.push_str(cs.as_str());
    }
    for w in words {
        s.push(' ');
        s.push_str(w);
    }
    s.push(*rng.pick(&['.', '.', '.', '?', '!']));
    s
}

/// Paragraphs separated by blank lines, lines joined with `\n`.
pub fn body_text(rng: &mut Rng, paragraphs: usize) -> String {
    let mut out = String::new();
    for p in 0..paragraphs {
        if p > 0 {
            out.push_str("\n\n");
        }
        let n = rng.range(1, 4);
        let mut line = String::new();
        for _ in 0..n {
            let s = sentence(rng);
            if line.len() + s.len() > 70 && !line.is_empty() {
                out.push_str(&line);
                out.push('\n');
                line.clear();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(&s);
        }
        out.push_str(&line);
    }
    out
}

/// A word that occurs in exactly one generated message (and its duplicates),
/// for search tests: `zq` followed by the index in letters.
pub fn marker(index: usize) -> String {
    let mut n = index;
    let mut s = String::new();
    loop {
        s.insert(0, (b'a' + (n % 26) as u8) as char);
        n /= 26;
        if n == 0 {
            break;
        }
    }
    format!("zq{s}")
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_unique_and_example_domains() {
        let mut rng = Rng::new(3);
        let p = people(&mut rng, 300);
        let set: std::collections::HashSet<_> =
            p.iter().map(|x| x.address.to_lowercase()).collect();
        assert_eq!(set.len(), 300);
        for x in &p {
            let domain = x.address.rsplit('@').next().unwrap().to_lowercase();
            assert!(domain.contains("example"), "{domain}");
        }
    }

    #[test]
    fn markers_are_distinct() {
        let m: std::collections::HashSet<_> = (0..100_000).map(marker).collect();
        assert_eq!(m.len(), 100_000);
        assert_eq!(marker(0), "zqa");
        assert_eq!(marker(26), "zqba");
    }
}
