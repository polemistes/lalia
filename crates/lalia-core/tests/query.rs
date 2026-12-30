// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 query engine: result sets of the SQL compiler match a slow reference
//! implementation that evaluates the syntax tree in Rust, for thousands of
//! random queries over fixture mail; and parse/print round-trips.

use std::collections::{BTreeSet, HashMap};

use lalia_core::Core;
use lalia_core::import::ImportOptions;
use lalia_core::query::compile::{parse_age, parse_date_range, parse_size};
use lalia_core::query::{Expr, Field, Query, SearchOptions, Target, parse, print};
use lalia_core::scope::{Scope, ScopeLocation};
use lalia_testkit::fixtures::mbox::{MboxOptions, write_mbox};
use lalia_testkit::fixtures::{Config, Message, generate};
use lalia_testkit::rng::Rng;
use rusqlite::params;

// ---------------------------------------------------------------- data ---

#[derive(Debug, Default, Clone)]
struct RAtt {
    filename: String,
    hash: String,
    mime: String,
    size: i64,
}

#[derive(Debug, Default, Clone)]
struct RMsg {
    id: i64,
    date: i64,
    size: i64,
    from_addr: String,
    list_id: Option<String>,
    read: bool,
    flagged: bool,
    answered: bool,
    draft: bool,
    has_att: bool,
    kept: bool,
    trashed: bool,
    thread_id: i64,
    message_id: Option<String>,
    body_hash: Option<String>,
    bad_date: Option<String>,
    duplicate: bool,
    addrs: Vec<(String, String, String)>, // kind, name, address
    keywords: Vec<String>,
    mail_box: Option<(String, String, bool)>, // id, name, stays until read
    tags: Vec<(String, String)>,              // id, name
    atts: Vec<RAtt>,
    server: bool,
    folders: Vec<String>, // server folder paths
    import_folders: Vec<String>,
    server_roles: Vec<String>,
    import_roles: Vec<String>,
    accounts: Vec<(String, String, String)>, // id, name, email
    /// FTS columns: subject, addresses, body, attachments, as token lists.
    fts: [Vec<String>; 4],
}

struct World {
    msgs: Vec<RMsg>,
    /// contact id -> (display name, addresses, group ids)
    contacts: Vec<(String, String, Vec<String>, Vec<String>)>,
    groups: Vec<(String, String)>, // id, name
    own: Vec<String>,
    now: i64,
}

/// Lowercase and drop diacritics the way SQLite's unicode61 tokenizer with
/// remove_diacritics=2 does, for the letters that occur in the fixtures.
fn fold(c: char) -> char {
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
        'ç' => 'c',
        'è' | 'é' | 'ê' | 'ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ù' | 'ú' | 'û' | 'ü' => 'u',
        'ý' | 'ÿ' => 'y',
        c => c,
    }
}

fn tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in s.chars() {
        if c.is_alphanumeric() {
            for l in c.to_lowercase() {
                cur.push(fold(l));
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn load_world(core: &Core) -> World {
    let own = core.own_addresses().unwrap();
    let conn = core.db().conn();
    let mut msgs: Vec<RMsg> = conn
        .prepare(
            "SELECT id, date, size, from_addr, list_id, is_read, is_flagged, is_answered, is_draft, has_attachments,
                    kept, trashed_at IS NOT NULL, thread_id, message_id, body_hash, bad_date FROM messages ORDER BY id",
        )
        .unwrap()
        .query_map([], |r| {
            Ok(RMsg {
                id: r.get(0)?,
                date: r.get(1)?,
                size: r.get(2)?,
                from_addr: r.get(3)?,
                list_id: r.get(4)?,
                read: r.get(5)?,
                flagged: r.get(6)?,
                answered: r.get(7)?,
                draft: r.get(8)?,
                has_att: r.get(9)?,
                kept: r.get(10)?,
                trashed: r.get(11)?,
                thread_id: r.get(12)?,
                message_id: r.get(13)?,
                body_hash: r.get(14)?,
                bad_date: r.get(15)?,
                ..RMsg::default()
            })
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let idx: HashMap<i64, usize> = msgs.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
    let mut st = conn
        .prepare("SELECT message_id, kind, name, address FROM message_addresses")
        .unwrap();
    for r in st
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap()
    {
        let (id, k, n, a) = r.unwrap();
        msgs[idx[&id]].addrs.push((k, n, a));
    }
    let mut st = conn
        .prepare("SELECT message_id, keyword FROM message_keywords")
        .unwrap();
    for r in st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?)))
        .unwrap()
    {
        let (id, k) = r.unwrap();
        msgs[idx[&id]].keywords.push(k);
    }
    let mut st = conn
        .prepare("SELECT bm.message_id, b.id, b.name, b.stay_until_read FROM box_messages bm JOIN boxes b ON b.id = bm.box_id")
        .unwrap();
    for r in st
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap()
    {
        let (id, bid, n, stay) = r.unwrap();
        msgs[idx[&id]].mail_box = Some((bid, n, stay));
    }
    let mut st = conn
        .prepare("SELECT mt.message_id, t.id, t.name FROM message_tags mt JOIN tags t ON t.id = mt.tag_id")
        .unwrap();
    for r in st
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
    {
        let (id, t, n) = r.unwrap();
        msgs[idx[&id]].tags.push((t, n));
    }
    let mut st = conn
        .prepare("SELECT ma.message_id, a.id, a.name, a.email FROM message_accounts ma JOIN accounts a ON a.id = ma.account_id")
        .unwrap();
    for r in st
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap()
    {
        let (id, a, n, e) = r.unwrap();
        msgs[idx[&id]].accounts.push((a, n, e));
    }
    let mut st = conn
        .prepare("SELECT message_id, filename, mime_type, size, content_hash FROM attachments")
        .unwrap();
    for r in st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
            ))
        })
        .unwrap()
    {
        let (id, f, m, s, h) = r.unwrap();
        msgs[idx[&id]].atts.push(RAtt {
            filename: f,
            hash: h,
            mime: m,
            size: s,
        });
    }
    let mut st = conn
        .prepare(
            "SELECT l.message_id, f.path, f.role FROM locations l JOIN folders f ON f.id = l.folder_id",
        )
        .unwrap();
    for r in st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .unwrap()
    {
        let (id, path, role) = r.unwrap();
        let m = &mut msgs[idx[&id]];
        m.server = true;
        m.folders.push(path);
        m.server_roles.extend(role);
    }
    let mut st = conn
        .prepare("SELECT message_id, folder, role FROM message_imports")
        .unwrap();
    for r in st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get(1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })
        .unwrap()
    {
        let (id, f, role) = r.unwrap();
        msgs[idx[&id]].import_folders.push(f);
        msgs[idx[&id]].import_roles.extend(role);
    }
    let mut st = conn
        .prepare("SELECT rowid, subject, addresses, body, attachments FROM messages_fts")
        .unwrap();
    for r in st
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .unwrap()
    {
        let (id, s, a, b, t) = r.unwrap();
        msgs[idx[&id]].fts = [tokens(&s), tokens(&a), tokens(&b), tokens(&t)];
    }
    let groups: Vec<(String, String)> = conn
        .prepare("SELECT id, name FROM contact_groups")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let mut contacts: Vec<(String, String, Vec<String>, Vec<String>)> = conn
        .prepare("SELECT id, display_name FROM contacts")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, Vec::new(), Vec::new())))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for c in contacts.iter_mut() {
        c.2 = conn
            .prepare("SELECT address FROM contact_addresses WHERE contact_id = ?1")
            .unwrap()
            .query_map([&c.0], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        c.3 = conn
            .prepare("SELECT group_id FROM contact_group_members WHERE contact_id = ?1")
            .unwrap()
            .query_map([&c.0], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
    }
    // Duplicates: same Message-ID, or same body, sender and date, among
    // messages that are not in the trash.
    let mut by_mid: HashMap<&str, usize> = HashMap::new();
    // The date key: the date, or the unreadable Date header text.
    let date_key = |m: &RMsg| match &m.bad_date {
        Some(t) => format!("bad:{t}"),
        None => m.date.to_string(),
    };
    let mut by_body: HashMap<(&str, &str, String), usize> = HashMap::new();
    for m in msgs.iter().filter(|m| !m.trashed) {
        if let Some(x) = &m.message_id {
            *by_mid.entry(x).or_default() += 1;
        }
        if let Some(b) = &m.body_hash {
            *by_body.entry((b, &m.from_addr, date_key(m))).or_default() += 1;
        }
    }
    let dup: Vec<bool> = msgs
        .iter()
        .map(|m| {
            let own = usize::from(!m.trashed);
            m.message_id
                .as_deref()
                .is_some_and(|x| by_mid.get(x).copied().unwrap_or(0) > own)
                || m.body_hash.as_deref().is_some_and(|b| {
                    by_body
                        .get(&(b, m.from_addr.as_str(), date_key(m)))
                        .copied()
                        .unwrap_or(0)
                        > own
                })
        })
        .collect();
    for (m, d) in msgs.iter_mut().zip(dup) {
        m.duplicate = d;
    }
    World {
        msgs,
        contacts,
        groups,
        own,
        now: lalia_core::time::now(),
    }
}

// ----------------------------------------------------------- reference ---

fn phrase_in(col: &[String], q: &[String], prefix: bool) -> bool {
    if q.is_empty() {
        return false;
    }
    let k = q.len();
    if col.len() < k {
        return false;
    }
    (0..=col.len() - k).any(|i| {
        (0..k).all(|j| {
            if prefix && j == k - 1 {
                col[i + j].starts_with(&q[j])
            } else {
                col[i + j] == q[j]
            }
        })
    })
}

fn text_match(m: &RMsg, cols: &[usize], v: &str) -> bool {
    if !v.chars().any(char::is_alphanumeric) {
        return false;
    }
    let prefix = v.ends_with('*');
    let q = tokens(v.trim_end_matches('*'));
    cols.iter().any(|&c| phrase_in(&m.fts[c], &q, prefix))
}

fn addr_match(m: &RMsg, kinds: &[&str], v: &str) -> bool {
    let v = v.to_lowercase();
    m.addrs
        .iter()
        .filter(|a| kinds.contains(&a.0.as_str()))
        .any(|(_, name, addr)| {
            if let Some(d) = v.strip_prefix('@') {
                addr.ends_with(&format!("@{d}"))
            } else if v.contains('@') {
                *addr == v
            } else {
                addr.contains(&v) || name.to_lowercase().contains(&v)
            }
        })
}

fn att_match(a: &RAtt, f: Field, v: &str) -> bool {
    let v = v.to_lowercase();
    match f {
        Field::AttachmentType => {
            if v.contains('/') {
                a.mime == v
            } else if ["image", "audio", "video", "text", "application", "message"]
                .contains(&v.as_str())
            {
                a.mime.starts_with(&format!("{v}/"))
            } else {
                a.mime.ends_with(&format!("/{v}"))
                    || a.filename.to_lowercase().ends_with(&format!(".{v}"))
            }
        }
        Field::AttachmentName => a.filename.to_lowercase().contains(&v),
        Field::AttachmentLarger => a.size > parse_size(&v).unwrap(),
        Field::AttachmentSmaller => a.size < parse_size(&v).unwrap(),
        Field::AttachmentHash => a.hash == v,
        _ => unreachable!(),
    }
}

fn under(path: &str, v: &str) -> bool {
    let p = path.to_lowercase();
    p == v || p.starts_with(&format!("{v}/"))
}

fn mine(w: &World, m: &RMsg) -> bool {
    w.own.contains(&m.from_addr)
}

fn is_draft(m: &RMsg) -> bool {
    m.draft
        || m.server_roles
            .iter()
            .chain(&m.import_roles)
            .any(|r| r == "drafts")
}

fn eval(w: &World, m: &RMsg, att: Option<&RAtt>, e: &Expr) -> bool {
    match e {
        Expr::And(v) => v.iter().all(|x| eval(w, m, att, x)),
        Expr::Or(v) => v.iter().any(|x| eval(w, m, att, x)),
        Expr::Not(x) => !eval(w, m, att, x),
        Expr::Term(t) => {
            let v = t.value.as_str();
            let lv = v.to_lowercase();
            match t.field {
                Field::Text => text_match(m, &[0, 1, 2, 3], v),
                Field::Subject => text_match(m, &[0], v),
                Field::Body => text_match(m, &[2], v),
                Field::From => addr_match(m, &["from"], v),
                Field::To => addr_match(m, &["to"], v),
                Field::Cc => addr_match(m, &["cc"], v),
                Field::Bcc => addr_match(m, &["bcc"], v),
                Field::Recipient => addr_match(m, &["to", "cc", "bcc"], v),
                Field::Address => {
                    addr_match(m, &["from", "to", "cc", "bcc", "reply-to", "sender"], v)
                }
                Field::Domain => {
                    let d = lv.trim_start_matches('@');
                    let host = m
                        .from_addr
                        .split_once('@')
                        .map(|x| x.1)
                        .unwrap_or(&m.from_addr);
                    host == d || host.ends_with(&format!(".{d}"))
                }
                Field::List => m
                    .list_id
                    .as_deref()
                    .is_some_and(|l| l == lv || l.starts_with(&format!("{lv}."))),
                Field::Box => match &m.mail_box {
                    None => lv == "none",
                    Some((id, n, _)) => n.to_lowercase() == lv || id == v,
                },
                Field::Role => m
                    .server_roles
                    .iter()
                    .chain(&m.import_roles)
                    .any(|r| *r == lv),
                Field::Has => match lv.as_str() {
                    "attachment" => m.has_att,
                    "tag" => !m.tags.is_empty(),
                    "keyword" => !m.keywords.is_empty(),
                    "list" => m.list_id.is_some(),
                    "box" => m.mail_box.is_some(),
                    _ => unreachable!(),
                },
                Field::Is => match lv.as_str() {
                    "read" => m.read,
                    "unread" => !m.read,
                    "flagged" => m.flagged,
                    "unflagged" => !m.flagged,
                    "answered" => m.answered,
                    "draft" => m.draft,
                    "mine" => mine(w, m),
                    _ => unreachable!(),
                },
                Field::In => match lv.as_str() {
                    "trash" => m.trashed,
                    "inbox" => {
                        let to_me = m.addrs.iter().any(|(k, _, a)| {
                            ["to", "cc", "bcc"].contains(&k.as_str()) && w.own.contains(a)
                        });
                        !is_draft(m)
                            && (!mine(w, m) || to_me)
                            && m.mail_box
                                .as_ref()
                                .is_none_or(|(_, _, stay)| *stay && !m.read)
                    }
                    "sent" => {
                        (mine(w, m) && !is_draft(m)) || m.server_roles.iter().any(|r| r == "sent")
                    }
                    "drafts" => is_draft(m),
                    _ => true,
                },
                Field::Tag if lv == "none" => m.tags.is_empty(),
                Field::Tag => m
                    .tags
                    .iter()
                    .any(|(id, n)| n.to_lowercase() == lv || id == v),
                Field::Keyword => m.keywords.iter().any(|k| k.to_lowercase() == lv),
                Field::Larger => m.size > parse_size(v).unwrap(),
                Field::Smaller => m.size < parse_size(v).unwrap(),
                Field::Before => m.date < parse_date_range(v).unwrap().0,
                Field::After => m.date >= parse_date_range(v).unwrap().1,
                Field::Date => {
                    let (a, b) = parse_date_range(v).unwrap();
                    m.date >= a && m.date < b
                }
                Field::Older => m.date < w.now - parse_age(v).unwrap(),
                Field::Newer => m.date >= w.now - parse_age(v).unwrap(),
                Field::Location => match lv.as_str() {
                    "server" => m.server,
                    "device" => m.kept,
                    "both" => m.kept && m.server,
                    "server-only" => !m.kept && m.server,
                    "device-only" => m.kept && !m.server,
                    _ => unreachable!(),
                },
                Field::Folder => {
                    m.folders.iter().any(|f| under(f, &lv))
                        || m.import_folders.iter().any(|f| under(f, &lv))
                }
                Field::Account if lv == "none" => m.accounts.is_empty(),
                Field::Account => m
                    .accounts
                    .iter()
                    .any(|(id, n, e)| n.to_lowercase() == lv || e.to_lowercase() == lv || id == v),
                f if f.is_attachment() => match att {
                    Some(a) => att_match(a, f, v),
                    None => m.atts.iter().any(|a| att_match(a, f, v)),
                },
                Field::ContactGroup => {
                    let gids: Vec<&String> = w
                        .groups
                        .iter()
                        .filter(|(id, n)| n.to_lowercase() == lv || id == v)
                        .map(|g| &g.0)
                        .collect();
                    m.addrs
                        .iter()
                        .filter(|a| ["from", "to", "cc", "bcc"].contains(&a.0.as_str()))
                        .any(|a| {
                            w.contacts.iter().any(|c| {
                                c.2.contains(&a.2) && c.3.iter().any(|g| gids.contains(&g))
                            })
                        })
                }
                Field::Contact => m
                    .addrs
                    .iter()
                    .filter(|a| ["from", "to", "cc", "bcc"].contains(&a.0.as_str()))
                    .any(|a| {
                        w.contacts
                            .iter()
                            .any(|c| (c.1.to_lowercase() == lv || c.0 == v) && c.2.contains(&a.2))
                    }),
                Field::Duplicate => m.duplicate == (lv == "yes"),
                Field::Id => m.id == v.parse::<i64>().unwrap(),
                Field::Thread => m.thread_id == v.parse::<i64>().unwrap(),
                Field::MessageId => m.message_id.as_deref() == Some(v.trim_matches(['<', '>'])),
                _ => unreachable!(),
            }
        }
    }
}

fn reference_ids(w: &World, q: &Query) -> BTreeSet<i64> {
    let wants_trash = q.filter.as_ref().is_some_and(|e| {
        e.terms()
            .iter()
            .any(|t| t.field == Field::In && t.value.eq_ignore_ascii_case("trash"))
    });
    w.msgs
        .iter()
        .filter(|m| wants_trash || !m.trashed)
        .filter(|m| q.filter.as_ref().is_none_or(|e| eval(w, m, None, e)))
        .map(|m| m.id)
        .collect()
}

fn reference_attachment_count(w: &World, q: &Query) -> usize {
    let wants_trash = q.filter.as_ref().is_some_and(|e| {
        e.terms()
            .iter()
            .any(|t| t.field == Field::In && t.value.eq_ignore_ascii_case("trash"))
    });
    w.msgs
        .iter()
        .filter(|m| wants_trash || !m.trashed)
        .map(|m| {
            m.atts
                .iter()
                .filter(|a| q.filter.as_ref().is_none_or(|e| eval(w, m, Some(a), e)))
                .count()
        })
        .sum()
}

// --------------------------------------------------------------- setup ---

/// Import fixture mail and add boxes, tags, contacts, groups, accounts,
/// server locations and trashed messages so that every field has data.
fn setup() -> (tempfile::TempDir, Core) {
    let fx = generate(&Config {
        count: 2000,
        seed: 42,
        large_every: 700,
    });
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("f.mbox");
    let msgs: Vec<&Message> = fx.messages.iter().collect();
    write_mbox(
        std::fs::File::create(&mbox).unwrap(),
        &msgs,
        &[],
        MboxOptions::default(),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    {
        let conn = core.db().conn();
        let mut rng = Rng::new(9);
        let ids: Vec<i64> = conn
            .prepare("SELECT id FROM messages")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for (bid, name, stay) in [
            ("b-fam", "Family", true),
            ("b-work", "Work", false),
            ("b-news", "Nyheter", false),
            ("b-rust", "Rust", true),
        ] {
            conn.execute(
                "INSERT INTO boxes (id, name, stay_until_read, created_at, updated_at) VALUES (?1, ?2, ?3, 0, 0)",
                params![bid, name, stay],
            )
            .unwrap();
        }
        // A tag on top of those the fixture's keywords make.
        conn.execute(
            "INSERT INTO tags (id, name, keyword, created_at, updated_at) VALUES ('t-ost', 'Østers', '&AOY-sters', 0, 0)",
            [],
        )
        .unwrap();
        for &id in &ids {
            if rng.chance(0.4) {
                let bid = *rng.pick(&["b-fam", "b-work", "b-news", "b-rust"]);
                conn.execute(
                    "INSERT INTO box_messages (message_id, box_id, source) VALUES (?1, ?2, 'hand')",
                    params![id, bid],
                )
                .unwrap();
            }
            if rng.chance(0.1) {
                conn.execute(
                    "INSERT INTO message_tags (message_id, tag_id) VALUES (?1, 't-ost')",
                    [id],
                )
                .unwrap();
            }
            if rng.chance(0.06) {
                let role = *rng.pick(&["drafts", "junk", "sent", "archive"]);
                conn.execute(
                    "UPDATE message_imports SET role = ?2 WHERE message_id = ?1",
                    params![id, role],
                )
                .unwrap();
            }
            if rng.chance(0.03) {
                conn.execute("UPDATE messages SET trashed_at = 1 WHERE id = ?1", [id])
                    .unwrap();
            }
            if rng.chance(0.3) {
                conn.execute("UPDATE messages SET kept = 0 WHERE id = ?1", [id])
                    .unwrap();
            }
        }
        conn.execute(
            "INSERT INTO accounts (id, name, email, created_at, updated_at)
             VALUES ('acc-1', 'Hjemme', 'Tester@example.org', 0, 0), ('acc-2', 'Jobb', 'job@example.org', 0, 0),
                    ('acc-3', 'Gammel', 'old@example.org', 0, 0)",
            [],
        )
        .unwrap();
        for (fid, account, path, role) in [
            (1, "acc-1", "INBOX", Some("inbox")),
            (2, "acc-1", "Archive/2019", None),
            (3, "acc-1", "Ærlig talt", None),
            (4, "acc-2", "Sendt", Some("sent")),
            (5, "acc-2", "Kladd", Some("drafts")),
            (6, "acc-2", "Søppel", Some("junk")),
        ] {
            conn.execute(
                "INSERT INTO folders (id, account_id, path, role) VALUES (?1, ?2, ?3, ?4)",
                params![fid, account, path, role],
            )
            .unwrap();
        }
        let mut uid = 1;
        for &id in &ids {
            if rng.chance(0.5) {
                let fid = if rng.chance(0.8) {
                    1 + rng.below(3) as i64
                } else {
                    4 + rng.below(3) as i64
                };
                conn.execute(
                    "INSERT INTO locations (message_id, folder_id, uid) VALUES (?1, ?2, ?3)",
                    params![id, fid, uid],
                )
                .unwrap();
                uid += 1;
            }
            // Was on an account once, and is not now.
            if rng.chance(0.1) {
                conn.execute(
                    "INSERT INTO message_accounts (message_id, account_id) VALUES (?1, 'acc-3')",
                    [id],
                )
                .unwrap();
            }
        }
        // A second own address: that of a frequent sender.
        conn.execute(
            "INSERT INTO settings (key, value)
             SELECT 'own_addresses', json_array(from_addr) FROM messages
             WHERE from_addr LIKE '%@%' AND from_addr != 'tester@example.org'
             GROUP BY from_addr ORDER BY count(*) DESC LIMIT 1",
            [],
        )
        .unwrap();
        // Contacts for some frequent senders, in two groups.
        let senders: Vec<String> = conn
            .prepare(
                "SELECT from_addr FROM messages GROUP BY from_addr ORDER BY count(*) DESC LIMIT 30",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        conn.execute("INSERT INTO contact_groups (id, name, created_at, updated_at) VALUES ('g-1', 'Kunder', 0, 0)", []).unwrap();
        conn.execute("INSERT INTO contact_groups (id, name, created_at, updated_at) VALUES ('g-2', 'Venner', 0, 0)", []).unwrap();
        for (i, s) in senders.iter().enumerate() {
            let cid = format!("p-{i}");
            conn.execute(
                "INSERT INTO contacts (id, display_name, created_at, updated_at) VALUES (?1, ?2, 0, 0)",
                params![cid, format!("Person {i}")],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO contact_addresses (contact_id, address) VALUES (?1, ?2)",
                params![cid, s],
            )
            .unwrap();
            let g = if i % 3 == 0 { "g-1" } else { "g-2" };
            conn.execute(
                "INSERT INTO contact_group_members (group_id, contact_id) VALUES (?1, ?2)",
                params![g, cid],
            )
            .unwrap();
        }
    }
    (dir, core)
}

// ----------------------------------------------------- random queries ---

const WORDS: &[&str] = &[
    "meeting",
    "project",
    "report",
    "budget",
    "garden",
    "concert",
    "ticket",
    "invoice",
    "summer",
    "cabin",
    "fjord",
    "coffee",
    "release",
    "compiler",
    "borrow",
    "trait",
    "async",
    "hytte",
    "møte",
    "sommerferie",
    "blåbær",
    "påske",
    "årsmøte",
    "café",
    "naïve",
    "crème",
    "piñata",
    "heron",
    "eagle",
    "the",
    "and",
    "agenda",
    "takk",
    "comp*",
    "rel*",
    "zzqqxx",
];

fn rand_term(rng: &mut Rng, w: &World) -> Expr {
    let m = &w.msgs[rng.below(w.msgs.len() as u64) as usize];
    let pick_addr = |rng: &mut Rng| -> Option<(String, String, String)> {
        if m.addrs.is_empty() {
            None
        } else {
            Some(m.addrs[rng.below(m.addrs.len() as u64) as usize].clone())
        }
    };
    let word = |rng: &mut Rng| rng.pick(WORDS).to_string();
    let date = |rng: &mut Rng| {
        let y = rng.range(2004, 2027);
        match rng.below(3) {
            0 => format!("{y}"),
            1 => format!("{y}-{:02}", rng.range(1, 12)),
            _ => format!("{y}-{:02}-{:02}", rng.range(1, 12), rng.range(1, 28)),
        }
    };
    let (f, v): (Field, String) = match rng.below(38) {
        0..=3 => (Field::Text, word(rng)),
        4 => (Field::Subject, word(rng)),
        5 => (Field::Body, word(rng)),
        6 => {
            // A marker word: exactly one message and its duplicates.
            (
                Field::Text,
                format!(
                    "zq{}",
                    ["a", "b", "ba", "bc", "cd", "abc"][rng.below(6) as usize]
                ),
            )
        }
        7 => (Field::Text, "\"the meeting\"".trim_matches('"').to_string()),
        8 | 9 => match pick_addr(rng) {
            Some((_, _, a)) => (Field::From, a),
            None => (Field::From, "nobody@example.org".into()),
        },
        10 => match pick_addr(rng) {
            Some((_, n, _)) if !n.is_empty() => {
                let part: String = n.chars().take(4).collect();
                (Field::Address, part)
            }
            _ => (Field::Address, "anna".into()),
        },
        11 => match pick_addr(rng) {
            Some((_, _, a)) => (Field::To, format!("@{}", a.split_once('@').unwrap().1)),
            None => (Field::To, "@example.com".into()),
        },
        12 => (Field::Recipient, "tester@example.org".into()),
        13 => (
            Field::Domain,
            rng.pick(&[
                "example.org",
                "example.com",
                "example.net",
                "example.co.uk",
                "uk",
            ])
            .to_string(),
        ),
        14 => (
            Field::List,
            rng.pick(&[
                "rust-users",
                "birdwatch",
                "kor-nytt.example.com",
                "announce",
                "nope",
            ])
            .to_string(),
        ),
        15 => (
            Field::Box,
            rng.pick(&["family", "WORK", "nyheter", "rust", "none", "b-fam"])
                .to_string(),
        ),
        16 => (
            Field::Has,
            rng.pick(&["attachment", "tag", "keyword", "list", "box"])
                .to_string(),
        ),
        17 => (
            Field::Is,
            rng.pick(&[
                "read",
                "unread",
                "flagged",
                "unflagged",
                "answered",
                "draft",
                "mine",
            ])
            .to_string(),
        ),
        18 => (
            Field::In,
            rng.pick(&["inbox", "sent", "drafts", "trash", "all"])
                .to_string(),
        ),
        19 => (
            Field::Keyword,
            rng.pick(&["$label1", "$LABEL2", "work", "family", "receipts"])
                .to_string(),
        ),
        20 => (
            Field::Larger,
            rng.pick(&["2K", "10K", "50k", "1M", "4000"]).to_string(),
        ),
        21 => (
            Field::Smaller,
            rng.pick(&["2K", "10K", "50k", "1M", "4000"]).to_string(),
        ),
        22 => (Field::Before, date(rng)),
        23 => (Field::After, date(rng)),
        24 => (Field::Date, date(rng)),
        25 => (
            Field::Older,
            rng.pick(&["30d", "2w", "6m", "1y", "10y"]).to_string(),
        ),
        26 => (
            Field::Location,
            rng.pick(&["server", "device", "both", "server-only", "device-only"])
                .to_string(),
        ),
        27 => (
            Field::Folder,
            rng.pick(&[
                "inbox",
                "Archive",
                "archive/2019",
                "Ærlig talt",
                "ÆRLIG TALT",
                "Lists",
                "lists/rust-users",
                "f.mbox",
            ])
            .to_string(),
        ),
        28 => (
            Field::Account,
            rng.pick(&[
                "hjemme",
                "tester@example.org",
                "acc-2",
                "Gammel",
                "none",
                "other",
            ])
            .to_string(),
        ),
        29 => (
            Field::AttachmentType,
            rng.pick(&[
                "pdf",
                "png",
                "image",
                "application/pdf",
                "docx",
                "text",
                "message",
            ])
            .to_string(),
        ),
        30 => (
            Field::AttachmentName,
            rng.pick(&["logo", "report", "årsplan", "Bild", ".PNG", "data_"])
                .to_string(),
        ),
        31 => {
            if rng.chance(0.5) {
                (
                    Field::AttachmentLarger,
                    rng.pick(&["1K", "20K", "1M"]).to_string(),
                )
            } else {
                // A file from a random message with attachments.
                let with: Vec<&RMsg> = w.msgs.iter().filter(|m| !m.atts.is_empty()).collect();
                let m = with[rng.below(with.len() as u64) as usize];
                let a = &m.atts[rng.below(m.atts.len() as u64) as usize];
                (Field::AttachmentHash, a.hash.clone())
            }
        }
        32 => (
            Field::ContactGroup,
            rng.pick(&["kunder", "Venner", "g-1", "none"]).to_string(),
        ),
        33 => (Field::Contact, format!("person {}", rng.below(30))),
        34 => (Field::Duplicate, rng.pick(&["yes", "no"]).to_string()),
        35 => (
            Field::Tag,
            rng.pick(&["important", "WORK", "ØSTERS", "t-ost", "none", "nope"])
                .to_string(),
        ),
        36 => (
            Field::Role,
            rng.pick(&["inbox", "sent", "drafts", "junk", "archive"])
                .to_string(),
        ),
        _ => (Field::Thread, m.thread_id.to_string()),
    };
    Expr::term(f, v)
}

fn rand_expr(rng: &mut Rng, w: &World, depth: u32) -> Expr {
    if depth == 0 || rng.chance(0.4) {
        let t = rand_term(rng, w);
        return if rng.chance(0.2) {
            Expr::Not(Box::new(t))
        } else {
            t
        };
    }
    let n = rng.range(2, 3) as usize;
    let items: Vec<Expr> = (0..n).map(|_| rand_expr(rng, w, depth - 1)).collect();
    let e = if rng.chance(0.5) {
        Expr::And(items)
    } else {
        Expr::Or(items)
    };
    if rng.chance(0.15) {
        Expr::Not(Box::new(e))
    } else {
        e
    }
}

// --------------------------------------------------------------- tests ---

#[test]
fn sql_matches_reference_for_random_queries() {
    let (_dir, core) = setup();
    let w = load_world(&core);
    let mut rng = Rng::new(2026);
    let mut nonempty = 0;
    for i in 0..2500 {
        let e = rand_expr(&mut rng, &w, 3);
        // Through text: print, parse back, and run that.
        let text = print(&Query {
            filter: Some(e),
            group: None,
            sort: None,
        });
        let q =
            parse(&text).unwrap_or_else(|err| panic!("query {i} does not parse: {text}: {err}"));
        let want = reference_ids(&w, &q);
        let got: BTreeSet<i64> = core.matching_ids(&q).unwrap().into_iter().collect();
        assert_eq!(got, want, "query {i}: {text}");
        if !want.is_empty() {
            nonempty += 1;
        }
        if i % 5 == 0 {
            let r = core
                .search_query(
                    &q,
                    &SearchOptions {
                        target: Target::Attachments,
                        limit: 0,
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(
                r.total as usize,
                reference_attachment_count(&w, &q),
                "attachments for query {i}: {text}"
            );
        }
    }
    // The generator must produce meaningful queries, not mostly empty ones.
    assert!(nonempty > 1200, "only {nonempty} queries had results");
}

#[test]
fn every_field_is_exercised_with_results() {
    let (_dir, core) = setup();
    let w = load_world(&core);
    let mut rng = Rng::new(7);
    let mut hits: HashMap<Field, usize> = HashMap::new();
    for _ in 0..3000 {
        let e = rand_term(&mut rng, &w);
        let Expr::Term(t) = &e else { unreachable!() };
        let q = Query {
            filter: Some(e.clone()),
            group: None,
            sort: None,
        };
        let want = reference_ids(&w, &q);
        let got: BTreeSet<i64> = core.matching_ids(&q).unwrap().into_iter().collect();
        assert_eq!(got, want, "{}", print(&q));
        if !want.is_empty() {
            *hits.entry(t.field).or_default() += 1;
        }
    }
    for f in Field::ALL {
        if matches!(
            f,
            Field::Cc
                | Field::Bcc
                | Field::Newer
                | Field::AttachmentSmaller
                | Field::Id
                | Field::MessageId
        ) {
            continue; // not generated here; covered elsewhere
        }
        assert!(
            hits.get(f).copied().unwrap_or(0) > 0,
            "field {} never matched anything",
            f.name()
        );
    }
}

#[test]
fn round_trip_random_queries() {
    let (_dir, core) = setup();
    let w = load_world(&core);
    let mut rng = Rng::new(31);
    for _ in 0..2000 {
        let q = Query {
            filter: Some(rand_expr(&mut rng, &w, 4)),
            group: rng.chance(0.3).then(|| "year".to_string()),
            sort: rng.chance(0.3).then(|| "size-desc".to_string()),
        };
        let text = print(&q);
        let back = parse(&text).unwrap();
        assert_eq!(print(&back), text);
        // Printing normalizes the way parsing does.
        assert_eq!(
            Some(lalia_core::query::parse::normalize(
                q.filter.as_ref().unwrap()
            )),
            back.filter
        );
    }
}

#[test]
fn grouping_sorting_and_paging() {
    let (_dir, core) = setup();
    let all = core
        .search(
            "",
            &SearchOptions {
                limit: 10_000,
                ..Default::default()
            },
        )
        .unwrap();
    // Default order: newest first.
    assert!(all.messages.windows(2).all(|p| p[0].date >= p[1].date));
    let total = all.total;
    // Paging covers everything exactly once.
    let mut seen = BTreeSet::new();
    let mut off = 0;
    loop {
        let page = core
            .search(
                "",
                &SearchOptions {
                    offset: off,
                    limit: 333,
                    ..Default::default()
                },
            )
            .unwrap();
        if page.messages.is_empty() {
            break;
        }
        for m in &page.messages {
            assert!(seen.insert(m.id));
        }
        off += 333;
    }
    assert_eq!(seen.len() as u64, total);

    // Group by thread (conversations): threads with the newest message
    // first, each thread's messages together, oldest first within it.
    let r = core
        .search(
            "group:thread sort:date",
            &SearchOptions {
                limit: 10_000,
                ..Default::default()
            },
        )
        .unwrap();
    let threads: Vec<&[lalia_core::query::MessageRow]> =
        r.messages.chunk_by(|a, b| a.group == b.group).collect();
    assert_eq!(
        threads.len(),
        r.groups.len(),
        "each thread is one run of rows"
    );
    assert!(
        threads
            .iter()
            .all(|t| t.iter().all(|m| m.thread_id == t[0].thread_id))
    );
    assert!(
        threads
            .iter()
            .all(|t| t.windows(2).all(|p| p[0].date <= p[1].date))
    );
    let latest: Vec<i64> = threads
        .iter()
        .map(|t| t.iter().map(|m| m.date).max().unwrap())
        .collect();
    assert!(
        latest.windows(2).all(|p| p[0] >= p[1]),
        "newest thread first"
    );
    assert!(
        threads.iter().any(|t| t.len() > 1),
        "the fixture has threads"
    );
    // One count per thread, in page order, and the number of threads.
    assert_eq!(
        r.groups
            .iter()
            .map(|g| (g.key.as_str(), g.count))
            .collect::<Vec<_>>(),
        threads
            .iter()
            .map(|t| (t[0].group.as_deref().unwrap(), t.len() as u64))
            .collect::<Vec<_>>()
    );
    assert_eq!(r.group_total, threads.len() as u64);
    let thread_size: HashMap<i64, u64> = threads
        .iter()
        .map(|t| (t[0].thread_id, t.len() as u64))
        .collect();

    // A page has the counts of its own threads, whole even where the page
    // ends inside a thread; later pages can skip counting.
    let conversations = |offset: u64, counts: bool| {
        core.search(
            "group:thread sort:date",
            &SearchOptions {
                offset,
                limit: 50,
                counts,
                ..Default::default()
            },
        )
        .unwrap()
    };
    let p = conversations(100, false);
    assert_eq!(p.total, 0, "no counting asked for");
    let page_threads: Vec<i64> = p
        .messages
        .chunk_by(|a, b| a.thread_id == b.thread_id)
        .map(|t| t[0].thread_id)
        .collect();
    assert_eq!(p.groups.len(), page_threads.len());
    for (g, t) in p.groups.iter().zip(&page_threads) {
        assert_eq!(g.count, thread_size[t]);
    }
    assert_eq!(
        p.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        r.messages[100..150]
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        "pages line up with the whole list"
    );
    let unc = core
        .search(
            "group:year",
            &SearchOptions {
                counts: false,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!((unc.total, unc.groups.len()), (0, 0));
    assert_eq!(unc.messages.len(), 200);

    // The thread order follows trash and undo (kept by triggers): trash the
    // newest message of the newest thread with more than one message.
    let t = threads.iter().find(|t| t.len() > 1).unwrap();
    let newest = t.iter().max_by_key(|m| (m.date, m.id)).unwrap();
    let action = |q: &str| {
        core.bulk(&lalia_core::bulk::BulkRequest {
            action: lalia_core::bulk::BulkAction::Trash,
            query: q.into(),
            scope: Scope::default(),
            dry_run: false,
        })
        .unwrap()
    };
    let done = action(&format!("id:{}", newest.id));
    let check_order = |what: &str| {
        let r = core
            .search(
                "group:thread sort:date",
                &SearchOptions {
                    limit: 10_000,
                    ..Default::default()
                },
            )
            .unwrap();
        let latest: Vec<i64> = r
            .messages
            .chunk_by(|a, b| a.group == b.group)
            .map(|t| t.iter().map(|m| m.date).max().unwrap())
            .collect();
        assert!(latest.windows(2).all(|p| p[0] >= p[1]), "{what}");
        r
    };
    let after = check_order("newest thread first after trashing");
    assert!(after.messages.iter().all(|m| m.id != newest.id));
    core.undo_bulk(done.action_id.unwrap()).unwrap();
    let back = check_order("newest thread first after undo");
    assert_eq!(
        back.messages.iter().map(|m| m.id).collect::<Vec<_>>(),
        r.messages.iter().map(|m| m.id).collect::<Vec<_>>()
    );

    // Group by year: groups newest first, counts add up, rows ordered by group.
    let r = core
        .search(
            "group:year sort:size",
            &SearchOptions {
                limit: 10_000,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(r.groups.iter().map(|g| g.count).sum::<u64>(), r.total);
    assert!(r.groups.windows(2).all(|p| p[0].key > p[1].key));
    let keys: Vec<&str> = r
        .messages
        .iter()
        .map(|m| m.group.as_deref().unwrap())
        .collect();
    assert!(keys.windows(2).all(|p| p[0] >= p[1]));
    for g in r.messages.chunk_by(|a, b| a.group == b.group) {
        assert!(g.windows(2).all(|p| p[0].size <= p[1].size));
    }

    // Attachment view grouped by type, sorted by size descending.
    let r = core
        .search(
            "attachment:larger:1K group:type sort:attachment-size-desc",
            &SearchOptions {
                target: Target::Attachments,
                limit: 10_000,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(r.total > 0);
    assert!(r.attachments.iter().all(|a| a.size > 1024));
    for g in r.attachments.chunk_by(|a, b| a.group == b.group) {
        assert!(g.windows(2).all(|p| p[0].size >= p[1].size));
    }

    // By box: every message once, those in no box under an empty key.
    let r = core
        .search(
            "group:box",
            &SearchOptions {
                limit: 0,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(r.total, total);
    assert_eq!(r.groups.iter().map(|g| g.count).sum::<u64>(), total);
    let keys: Vec<&str> = r.groups.iter().map(|g| g.key.as_str()).collect();
    assert_eq!(keys, ["", "Family", "Nyheter", "Rust", "Work"]);

    // Bad directives are errors.
    assert!(
        core.search("group:colour", &SearchOptions::default())
            .is_err()
    );
    assert!(
        core.search("sort:loudness", &SearchOptions::default())
            .is_err()
    );
    assert!(
        core.search("group:type", &SearchOptions::default())
            .is_err()
    );
    assert!(core.search("is:purple", &SearchOptions::default()).is_err());
    assert!(
        core.search("larger:big", &SearchOptions::default())
            .is_err()
    );
}

#[test]
fn views_save_run_and_builtins() {
    let (_dir, core) = setup();
    let views = core.list_views().unwrap();
    let builtins: Vec<&str> = views.iter().filter_map(|v| v.builtin.as_deref()).collect();
    assert_eq!(
        builtins,
        [
            "inbox",
            "unread",
            "sent",
            "drafts",
            "all",
            "attachments",
            "trash"
        ]
    );

    let w = load_world(&core);
    for (view, query) in [
        ("inbox", "in:inbox"),
        ("unread", "is:unread -is:mine -box:junk"),
        ("sent", "in:sent"),
        ("drafts", "in:drafts"),
        ("all", ""),
        ("trash", "in:trash"),
    ] {
        let r = core.run_view(view, None, &Scope::default(), 0, 10).unwrap();
        let want = reference_ids(&w, &parse(query).unwrap());
        assert!(!want.is_empty(), "{view} is empty in the fixture");
        assert_eq!(r.total as usize, want.len(), "{view}");
    }

    let v = core
        .save_view(&lalia_core::views::ViewInput {
            id: None,
            name: "Big PDFs by year".into(),
            target: lalia_core::views::ViewTarget::Attachments,
            query: "attachment:type:pdf group:year sort:size-desc".into(),
            grouping: None,
            sort: None,
            layout: serde_json::json!({"mode": "grid"}),
        })
        .unwrap();
    assert_eq!(v.query, "attachment:type:pdf");
    assert_eq!(v.grouping.as_deref(), Some("year"));
    assert_eq!(v.sort.as_deref(), Some("size-desc"));
    let r = core
        .run_view(&v.id, None, &Scope::default(), 0, 1000)
        .unwrap();
    assert!(r.total > 0);
    assert!(
        r.attachments
            .iter()
            .all(|a| a.mime_type == "application/pdf" || a.filename.ends_with(".pdf"))
    );
    // Narrowing a view with an extra query.
    let narrowed = core
        .run_view(&v.id, Some("is:unread"), &Scope::default(), 0, 1000)
        .unwrap();
    assert!(narrowed.total <= r.total);

    // Invalid views are refused; built-ins cannot be deleted.
    let bad = core.save_view(&lalia_core::views::ViewInput {
        id: None,
        name: "x".into(),
        target: lalia_core::views::ViewTarget::Messages,
        query: "frm:x".into(),
        grouping: None,
        sort: None,
        layout: serde_json::json!({}),
    });
    assert!(bad.is_err());
    assert!(core.delete_view("inbox").is_err());
    core.delete_view(&v.id).unwrap();
    assert!(core.get_view(&v.id).is_err());
}

/// A scope narrows every built-in view, a search and an attachment view the
/// same way: location AND accounts AND people AND tags, each list an OR.
#[test]
fn scope_narrows_every_view() {
    let (_dir, core) = setup();
    let w = load_world(&core);
    let mut rng = Rng::new(88);
    let tag_ids: Vec<String> = core
        .list_tags()
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    let in_scope = |s: &Scope, m: &RMsg| {
        let place = match s.location {
            ScopeLocation::Anywhere => true,
            ScopeLocation::ServerOnly => !m.kept && m.server,
            ScopeLocation::DeviceOnly => m.kept && !m.server,
            ScopeLocation::Both => m.kept && m.server,
        };
        let account = s.accounts.is_empty()
            || s.accounts.iter().any(|a| {
                if a == "none" {
                    m.accounts.is_empty()
                } else {
                    m.accounts.iter().any(|x| x.0 == *a)
                }
            });
        let people = s.people.is_empty()
            || m.addrs
                .iter()
                .filter(|a| ["from", "to", "cc", "bcc"].contains(&a.0.as_str()))
                .any(|a| {
                    s.people.contains(&a.2)
                        || w.contacts.iter().any(|c| {
                            (s.people.contains(&c.0) || c.3.iter().any(|g| s.people.contains(g)))
                                && c.2.contains(&a.2)
                        })
                });
        let tags = s.tags.is_empty() || m.tags.iter().any(|t| s.tags.contains(&t.0));
        place && account && people && tags
    };
    let views = [
        ("inbox", "in:inbox"),
        ("unread", "is:unread -is:mine -box:junk"),
        ("sent", "in:sent"),
        ("drafts", "in:drafts"),
        ("all", ""),
        ("trash", "in:trash"),
    ];
    let mut hits = [0; 6];
    for round in 0..300 {
        let mut s = Scope::default();
        if rng.chance(0.5) {
            s.location = *rng.pick(&[
                ScopeLocation::ServerOnly,
                ScopeLocation::DeviceOnly,
                ScopeLocation::Both,
            ]);
        }
        for a in ["acc-1", "acc-2", "acc-3", "none"] {
            if rng.chance(0.3) {
                s.accounts.push(a.into());
            }
        }
        if rng.chance(0.4) {
            for _ in 0..rng.range(1, 5) {
                if rng.chance(0.2) {
                    s.people.push(format!("g-{}", rng.range(1, 3)));
                } else if rng.chance(0.5) {
                    s.people.push(format!("p-{}", rng.below(30)));
                } else {
                    let m = &w.msgs[rng.below(w.msgs.len() as u64) as usize];
                    s.people.extend(m.addrs.first().map(|a| a.2.clone()));
                }
            }
        }
        if rng.chance(0.3) {
            s.tags.push(rng.pick(&tag_ids).clone());
            s.tags.push(rng.pick(&tag_ids).clone());
        }
        let k = round % views.len();
        let (view, query) = views[k];
        let base = reference_ids(&w, &parse(query).unwrap());
        let want: BTreeSet<i64> = w
            .msgs
            .iter()
            .filter(|m| base.contains(&m.id) && in_scope(&s, m))
            .map(|m| m.id)
            .collect();
        let r = core.run_view(view, None, &s, 0, 10_000).unwrap();
        let got: BTreeSet<i64> = r.messages.iter().map(|m| m.id).collect();
        assert_eq!(got, want, "{view} with {s:?}");
        assert_eq!(r.total as usize, want.len());
        hits[k] += usize::from(!want.is_empty());

        // The same for a search and for the bulk preview.
        let q = parse("is:read").unwrap();
        let both: BTreeSet<i64> = reference_ids(&w, &q)
            .into_iter()
            .filter(|id| in_scope(&s, w.msgs.iter().find(|m| m.id == *id).unwrap()))
            .collect();
        assert_eq!(
            core.matching_ids_in(&q, &s)
                .unwrap()
                .into_iter()
                .collect::<BTreeSet<_>>(),
            both
        );
        let dry = core
            .bulk(&lalia_core::bulk::BulkRequest {
                action: lalia_core::bulk::BulkAction::MarkUnread,
                query: "is:read".into(),
                scope: s.clone(),
                dry_run: true,
            })
            .unwrap();
        assert_eq!(dry.changed as usize, both.len());
        // And for attachments.
        let files: usize = w
            .msgs
            .iter()
            .filter(|m| !m.trashed && in_scope(&s, m))
            .map(|m| m.atts.len())
            .sum();
        let r = core.run_view("attachments", None, &s, 0, 1).unwrap();
        assert_eq!(r.total as usize, files);
    }
    assert!(
        hits.iter().all(|h| *h > 3),
        "mostly empty results: {hits:?}"
    );
}

/// The marks on the rows of a page, and a scope from names.
#[test]
fn rows_carry_tags_and_names_make_a_scope() {
    let (_dir, core) = setup();
    let w = load_world(&core);
    let r = core
        .search(
            "has:tag",
            &SearchOptions {
                limit: 10_000,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(!r.messages.is_empty());
    for row in &r.messages {
        let m = w.msgs.iter().find(|m| m.id == row.id).unwrap();
        let want: BTreeSet<&String> = m.tags.iter().map(|t| &t.0).collect();
        assert_eq!(row.tags.iter().collect::<BTreeSet<_>>(), want);
    }
    let list = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let s = core
        .resolve_scope(
            ScopeLocation::Both,
            &list(&["hjemme", "job@EXAMPLE.org", "none"]),
            &list(&["Anna@Example.org"]),
            &list(&["p-3"]),
            &list(&["VENNER"]),
            &list(&["østers"]),
        )
        .unwrap();
    assert_eq!(s.accounts, ["acc-1", "acc-2", "none"]);
    assert_eq!(s.people, ["anna@example.org", "p-3", "g-2"]);
    assert_eq!(s.tags, ["t-ost"]);
    let any = ScopeLocation::Anywhere;
    assert!(
        core.resolve_scope(any, &list(&["x"]), &[], &[], &[], &[])
            .is_err()
    );
    assert!(
        core.resolve_scope(any, &[], &list(&["x"]), &[], &[], &[])
            .is_err()
    );
    assert!(
        core.resolve_scope(any, &[], &[], &list(&["x"]), &[], &[])
            .is_err()
    );
    assert!(
        core.resolve_scope(any, &[], &[], &[], &list(&["x"]), &[])
            .is_err()
    );
    assert!(
        core.resolve_scope(any, &[], &[], &[], &[], &list(&["x"]))
            .is_err()
    );
}

#[test]
fn diacritics_and_case() {
    let (_dir, core) = setup();
    // "pa" finds "på" (diacritics removed by the index), and folder names
    // match regardless of case, also outside ASCII.
    let a = core.matching_ids(&parse("påske").unwrap()).unwrap().len();
    let b = core.matching_ids(&parse("paske").unwrap()).unwrap().len();
    assert!(a > 0);
    assert_eq!(a, b);
    let x = core
        .matching_ids(&parse("folder:\"ærlig talt\"").unwrap())
        .unwrap()
        .len();
    let y = core
        .matching_ids(&parse("folder:\"ÆRLIG TALT\"").unwrap())
        .unwrap()
        .len();
    assert!(x > 0);
    assert_eq!(x, y);
}

/// By sender as the names are shown, and by subject without its "Re:", both
/// without regard to case; what has the same, with the newest first.
#[test]
fn in_the_order_of_names_and_subjects() {
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("m.mbox");
    let mails = [
        ("Øystein <a@example.org>", "beta", 1),
        ("anna <z@example.org>", "Re: Alpha", 2),
        ("Bo <m@example.org>", "alpha", 3),
        ("Anna <z@example.org>", "Gamma", 4),
        ("carl@example.org", "ALPHA", 5),
    ];
    let text: String = mails
        .iter()
        .map(|(from, subject, day)| {
            format!("From x Sat Dec  5 10:00:00 2026\nFrom: {from}\nSubject: {subject}\nMessage-ID: <{day}@x>\nDate: 0{day} Dec 2026 10:00:00 +0000\n\ntext\n\n")
        })
        .collect();
    std::fs::write(&mbox, text).unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    // Which day's mail comes where.
    let order = |sort: &str| -> Vec<i64> {
        let first = 1_796_119_200; // 1 December 2026, 10:00
        core.search(&format!("sort:{sort}"), &SearchOptions::default())
            .unwrap()
            .messages
            .iter()
            .map(|m| (m.date - first) / 86_400 + 1)
            .collect()
    };
    assert_eq!(order("from"), [4, 2, 3, 5, 1]);
    assert_eq!(order("from-desc"), [1, 5, 3, 4, 2]);
    assert_eq!(order("sender"), order("from"));
    assert_eq!(order("subject"), [5, 3, 2, 1, 4]);
    assert_eq!(order("subject-desc"), [4, 1, 5, 3, 2]);
    assert_eq!(order("date"), [1, 2, 3, 4, 5]);
    assert_eq!(order("date-desc"), [5, 4, 3, 2, 1]);
    // The last of two counts.
    assert_eq!(order("from sort:date"), order("date"));
}
