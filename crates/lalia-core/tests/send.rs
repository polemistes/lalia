// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 send: messages built and delivered to the test SMTP sink; replies and
//! forwards; TLS with a pinned certificate; the sent copy.

use std::sync::Arc;
use std::time::Duration;

use lalia_core::accounts::{AccountInput, Security, ServerSettings};
use lalia_core::import::ImportOptions;
use lalia_core::mail::canonicalize;
use lalia_core::mail::parse::{AddrKind, parse, part_data, raw_header};
use lalia_core::secrets::MemorySecrets;
use lalia_core::send::{Draft, DraftAttachment, Recipient, ReplyKind};
use lalia_core::store::hash_bytes;
use lalia_core::{Core, ErrorKind};
use lalia_testkit::dovecot::{Dovecot, TestCert, User};
use lalia_testkit::smtp_sink::{SinkOptions, SmtpSink, TlsMode};

const PASSWORD: &str = "send-test-password";
const ME: &str = "me@example.org";

fn core() -> (tempfile::TempDir, Arc<Core>) {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open_with_secrets(dir.path().join("data"), Arc::new(MemorySecrets::default()))
        .unwrap();
    (dir, Arc::new(core))
}

fn account(core: &Core, smtp_port: u16, security: Security, pin: Option<String>) -> String {
    core.save_account(&AccountInput {
        name: "Me Myself".into(),
        email: ME.into(),
        smtp: Some(ServerSettings {
            host: "127.0.0.1".into(),
            port: smtp_port,
            security,
        }),
        username: "me".into(),
        password: Some(PASSWORD.into()),
        tls_pin: pin,
        ..Default::default()
    })
    .unwrap()
    .id
}

fn sink_opts() -> SinkOptions {
    SinkOptions {
        credentials: Some(("me".into(), PASSWORD.into())),
        ..Default::default()
    }
}

fn rcpt(name: &str, address: &str) -> Recipient {
    Recipient {
        name: name.into(),
        address: address.into(),
    }
}

/// A parent message, imported from an mbox, with an attachment.
fn import_parent(core: &Core, dir: &std::path::Path) -> i64 {
    let msg = "From anna@example.org Mon Nov 30 10:00:00 2026\n\
From: Anna Berg <anna@example.org>\n\
To: Me Myself <me@example.org>, Ola <ola@example.net>\n\
Cc: Kari <kari@example.com>\n\
Subject: Re: Planer for helga\n\
Message-ID: <parent-1@example.org>\n\
References: <root-0@example.org>\n\
Date: Mon, 30 Nov 2026 10:00:00 +0000\n\
MIME-Version: 1.0\n\
Content-Type: multipart/mixed; boundary=\"b1\"\n\
\n\
--b1\n\
Content-Type: text/plain; charset=utf-8\n\
\n\
Hei!\n\
Skal vi gå på tur?\n\
--b1\n\
Content-Type: application/pdf; name=\"kart.pdf\"\n\
Content-Disposition: attachment; filename=\"kart.pdf\"\n\
Content-Transfer-Encoding: base64\n\
\n\
JVBERi0xLjQKJcOkw7zDtsOfCg==\n\
--b1--\n\n";
    let path = dir.join("parent.mbox");
    std::fs::write(&path, msg).unwrap();
    let r = core.import(&path, &ImportOptions::default()).unwrap();
    assert_eq!(r.imported, 1);
    core.db()
        .conn()
        .query_row(
            "SELECT id FROM messages WHERE message_id = 'parent-1@example.org'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sends_to_the_sink_and_keeps_a_copy() {
    let (dir, core) = core();
    let sink = SmtpSink::start_with(sink_opts()).await.unwrap();
    let acc = account(&core, sink.port, Security::None, None);
    let file = dir.path().join("notat.txt");
    std::fs::write(&file, "vedlegg æøå\n").unwrap();
    let draft = Draft {
        account: acc,
        to: vec![rcpt("Anna Berg", "anna@example.org")],
        cc: vec![rcpt("", "kari@example.com")],
        bcc: vec![rcpt("", "hidden@example.net")],
        subject: "Blåbær og søppel".into(),
        text: "Første linje\n.begynner med punktum\nSiste linje".into(),
        html: Some("<p>Første linje</p>".into()),
        in_reply_to: None,
        attachments: vec![DraftAttachment::File {
            path: file.display().to_string(),
        }],
    };

    // Dry run: nothing goes out.
    let dry = core.send(&draft, true).await.unwrap();
    assert!(dry.dry_run && dry.message.is_none());
    assert_eq!(dry.recipients, 3);
    assert!(sink.deliveries().is_empty());

    let report = core.send(&draft, false).await.unwrap();
    let d = sink.wait_for(1, Duration::from_secs(5)).await;
    assert_eq!(d.len(), 1);
    let d = &d[0];
    assert_eq!(d.mail_from, ME);
    assert_eq!(
        d.rcpt_to,
        vec!["anna@example.org", "kari@example.com", "hidden@example.net"]
    );
    assert_eq!(d.auth_user.as_deref(), Some("me"));

    let p = parse(&d.data);
    assert_eq!(p.subject, "Blåbær og søppel");
    assert_eq!(p.from_addr, ME);
    assert_eq!(p.message_id.as_deref(), Some(report.message_id.as_str()));
    assert!(p.message_id.unwrap().ends_with("@example.org"));
    assert!(
        raw_header(&d.data, "Bcc").is_none(),
        "Bcc must not be in the header"
    );
    assert!(
        !String::from_utf8_lossy(&d.data).contains("hidden@example.net"),
        "Bcc address must not be in the message"
    );
    assert!(p.body_text.contains(".begynner med punktum"));
    assert!(
        p.addresses
            .iter()
            .any(|a| a.kind == AddrKind::Cc && a.address == "kari@example.com")
    );
    assert_eq!(p.attachments.len(), 1);
    assert_eq!(p.attachments[0].filename, "notat.txt");
    assert_eq!(
        part_data(&d.data, &p.attachments[0].part).unwrap(),
        "vedlegg æøå\n".as_bytes()
    );

    // The sent copy is the delivered message, with the Bcc, kept and read.
    let id = report.message.unwrap();
    let (hash, kept, read): (String, bool, bool) = core
        .db()
        .conn()
        .query_row(
            "SELECT hash, kept, is_read FROM messages WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    let with_bcc = [&b"Bcc: <hidden@example.net>\r\n"[..], &d.data].concat();
    assert_eq!(hash, hash_bytes(&canonicalize(&with_bcc)));
    let copy = core.read_message(id, false).unwrap();
    assert_eq!(copy.bcc[0].address, "hidden@example.net");
    assert!(kept && read);
    // No account Sent folder: nothing queued.
    assert!(report.sent_folder.is_none());
    assert!(core.list_pending_ops(None).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn reply_reply_all_and_forward() {
    let (dir, core) = core();
    let sink = SmtpSink::start_with(sink_opts()).await.unwrap();
    let acc = account(&core, sink.port, Security::None, None);
    let parent = import_parent(&core, dir.path());

    let r = core.reply_draft(parent, ReplyKind::Reply, None).unwrap();
    assert_eq!(r.account, acc);
    assert_eq!(r.to, vec![rcpt("Anna Berg", "anna@example.org")]);
    assert!(r.cc.is_empty());
    assert_eq!(r.subject, "Re: Planer for helga");
    assert!(r.text.contains("Anna Berg <anna@example.org> wrote:"));
    assert!(r.text.contains("> Skal vi gå på tur?"));

    let all = core.reply_draft(parent, ReplyKind::ReplyAll, None).unwrap();
    let cc: Vec<&str> = all.cc.iter().map(|c| c.address.as_str()).collect();
    assert_eq!(
        cc,
        vec!["ola@example.net", "kari@example.com"],
        "own address left out"
    );

    let report = core.send(&all, false).await.unwrap();
    let d = sink.wait_for(1, Duration::from_secs(5)).await;
    let p = parse(&d[0].data);
    assert_eq!(p.in_reply_to.as_deref(), Some("parent-1@example.org"));
    assert_eq!(
        p.references,
        vec!["root-0@example.org", "parent-1@example.org"]
    );
    assert!(report.message.is_some());
    let answered: bool = core
        .db()
        .conn()
        .query_row(
            "SELECT is_answered FROM messages WHERE id = ?1",
            [parent],
            |r| r.get(0),
        )
        .unwrap();
    assert!(answered);
    // The reply threads with the parent.
    let (t1, t2): (i64, i64) = core
        .db()
        .conn()
        .query_row(
            "SELECT (SELECT thread_id FROM messages WHERE id = ?1), (SELECT thread_id FROM messages WHERE id = ?2)",
            [parent, report.message.unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(t1, t2);

    let mut fwd = core.reply_draft(parent, ReplyKind::Forward, None).unwrap();
    assert_eq!(fwd.subject, "Fwd: Planer for helga");
    assert!(fwd.to.is_empty());
    assert_eq!(fwd.attachments.len(), 1);
    assert!(fwd.text.contains("---------- Forwarded message ----------"));
    fwd.to = vec![rcpt("", "per@example.net")];
    core.send(&fwd, false).await.unwrap();
    let d = sink.wait_for(2, Duration::from_secs(5)).await;
    let p = parse(&d[1].data);
    assert_eq!(p.attachments.len(), 1);
    assert_eq!(p.attachments[0].filename, "kart.pdf");
    assert_eq!(p.attachments[0].mime_type, "application/pdf");
    assert!(
        part_data(&d[1].data, &p.attachments[0].part)
            .unwrap()
            .starts_with(b"%PDF-1.4")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_sent_when_a_recipient_is_refused() {
    let (_dir, core) = core();
    let mut opts = sink_opts();
    opts.refuse = vec!["nobody@example.net".into()];
    let sink = SmtpSink::start_with(opts).await.unwrap();
    let acc = account(&core, sink.port, Security::None, None);
    let before = core.status().unwrap().messages;
    let draft = Draft {
        account: acc.clone(),
        to: vec![rcpt("", "anna@example.org"), rcpt("", "nobody@example.net")],
        subject: "x".into(),
        text: "y".into(),
        ..Default::default()
    };
    let e = core.send(&draft, false).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Server);
    assert!(e.message.contains("nobody@example.net"));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(sink.deliveries().is_empty());
    assert_eq!(core.status().unwrap().messages, before, "no sent copy");

    // Bad input is refused before connecting.
    let mut bad = draft.clone();
    bad.to = vec![rcpt("", "not an address")];
    assert_eq!(
        core.send(&bad, false).await.unwrap_err().kind,
        ErrorKind::InvalidInput
    );
    let mut none = draft;
    none.to.clear();
    assert!(core.send(&none, false).await.is_err());

    // A wrong password is an auth error.
    core.secrets()
        .set(&lalia_core::secrets::password_key(&acc), "wrong")
        .unwrap();
    let ok = Draft {
        account: acc,
        to: vec![rcpt("", "anna@example.org")],
        ..Default::default()
    };
    assert_eq!(
        core.send(&ok, false).await.unwrap_err().kind,
        ErrorKind::Auth
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn tls_and_starttls_with_a_pinned_certificate() {
    let cert = TestCert::generate().unwrap();
    let fp = lalia_core::imap::tls::fingerprint(&cert.der);
    for mode in [TlsMode::Implicit, TlsMode::Starttls] {
        let (_dir, core) = core();
        let mut opts = sink_opts();
        opts.tls = Some((cert.clone(), mode));
        let sink = SmtpSink::start_with(opts).await.unwrap();
        let security = match mode {
            TlsMode::Implicit => Security::Tls,
            TlsMode::Starttls => Security::Starttls,
        };
        let draft = |acc: String| Draft {
            account: acc,
            to: vec![rcpt("", "anna@example.org")],
            subject: "tls".into(),
            text: "over TLS".into(),
            ..Default::default()
        };
        // Not pinned: the self-signed certificate is refused.
        let acc = account(&core, sink.port, security, None);
        let e = core.send(&draft(acc.clone()), false).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Tls, "{mode:?}: {e}");
        assert!(e.message.contains(&fp));
        // Pinned: delivered.
        let mut i = core.get_account(&acc).unwrap();
        let input = AccountInput {
            id: Some(acc.clone()),
            name: i.name.clone(),
            email: i.email.clone(),
            smtp: i.smtp.take(),
            username: i.username.clone(),
            tls_pin: Some(fp.clone()),
            ..Default::default()
        };
        core.save_account(&input).unwrap();
        core.send(&draft(acc), false).await.unwrap();
        let d = sink.wait_for(1, Duration::from_secs(5)).await;
        assert_eq!(d.len(), 1, "{mode:?}");
        assert_eq!(d[0].auth_user.as_deref(), Some("me"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sent_copy_is_uploaded_to_the_sent_folder() {
    let user = User::new("me", PASSWORD);
    let Some(dv) = Dovecot::start_or_skip(std::slice::from_ref(&user)) else {
        return;
    };
    let sink = SmtpSink::start_with(sink_opts()).await.unwrap();
    let (_dir, core) = core();
    let acc = core
        .save_account(&AccountInput {
            name: "Me Myself".into(),
            email: ME.into(),
            imap: Some(ServerSettings {
                host: "127.0.0.1".into(),
                port: dv.port,
                security: Security::None,
            }),
            smtp: Some(ServerSettings {
                host: "127.0.0.1".into(),
                port: sink.port,
                security: Security::None,
            }),
            username: "me".into(),
            password: Some(PASSWORD.into()),
            ..Default::default()
        })
        .unwrap()
        .id;
    core.sync_account(&acc).await.unwrap();
    let report = core
        .send(
            &Draft {
                account: acc.clone(),
                to: vec![rcpt("", "anna@example.org")],
                subject: "Til arkivet".into(),
                text: "hei".into(),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(report.sent_folder.as_deref(), Some("Sent"));
    assert_eq!(core.list_pending_ops(None).unwrap().len(), 1);
    let r = core.sync_account(&acc).await.unwrap();
    assert_eq!(r.ops_done, 1);
    let id = report.message.unwrap();
    let in_sent = core
        .matching_ids(&lalia_core::query::parse(&format!("id:{id} folder:Sent")).unwrap())
        .unwrap();
    assert_eq!(in_sent, vec![id]);
    let kept: bool = core
        .db()
        .conn()
        .query_row("SELECT kept FROM messages WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(!kept, "the server copy is now the real one");
    // On the server, seen.
    let mut s = lalia_testkit::imap_fill::login(&dv.host, dv.port, "me", PASSWORD)
        .await
        .unwrap();
    s.select("Sent").await.unwrap();
    let fetched: Vec<async_imap::types::Fetch> =
        futures_util::TryStreamExt::try_collect(s.uid_fetch("1:*", "(FLAGS)").await.unwrap())
            .await
            .unwrap();
    assert_eq!(fetched.len(), 1);
    assert!(
        fetched[0]
            .flags()
            .any(|f| matches!(f, async_imap::types::Flag::Seen))
    );
}

/// The files of a message built from a draft: name, type, content.
fn files_of(raw: &[u8]) -> Vec<(String, String, Vec<u8>)> {
    parse(raw)
        .attachments
        .iter()
        .map(|a| {
            (
                a.filename.clone(),
                a.mime_type.clone(),
                part_data(raw, &a.part).unwrap(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn many_files_of_every_kind_arrive_whole_with_their_names() {
    let (dir, core) = core();
    let acc = account(&core, 1, Security::None, None);
    let parent = import_parent(&core, dir.path());
    let stored = core.read_message(parent, false).unwrap().attachments[0].id;
    let bytes: Vec<u8> = (0..70_000u32).map(|i| (i * 31 % 256) as u8).collect();
    let mut attachments = Vec::new();
    for name in ["Årsmelding, endelig (2).pdf", "bilde.JPG", "lyd uten type"] {
        let p = dir.path().join(name);
        std::fs::write(&p, &bytes).unwrap();
        attachments.push(DraftAttachment::File {
            path: p.display().to_string(),
        });
    }
    attachments.push(DraftAttachment::Stored { id: stored });
    attachments.push(DraftAttachment::Data {
        name: "limt inn.png".into(),
        data: "iVBORw0KGgo=".into(),
    });

    let info = core.draft_attachments(&attachments);
    let listed: Vec<(&str, u64)> = info.iter().map(|i| (i.name.as_str(), i.size)).collect();
    assert_eq!(
        listed,
        [
            ("Årsmelding, endelig (2).pdf", 70_000),
            ("bilde.JPG", 70_000),
            ("lyd uten type", 70_000),
            ("kart.pdf", 19),
            ("limt inn.png", 8),
        ]
    );
    assert!(info.iter().all(|i| i.problem.is_none()), "{info:?}");

    let draft = Draft {
        account: acc,
        to: vec![rcpt("", "anna@example.org")],
        text: "Se vedlegg".into(),
        attachments,
        ..Default::default()
    };
    let got = files_of(&core.build_message(&draft).unwrap());
    let want: Vec<(String, String, Vec<u8>)> = [
        ("Årsmelding, endelig (2).pdf", "application/pdf", &bytes[..]),
        ("bilde.JPG", "image/jpeg", &bytes[..]),
        ("lyd uten type", "application/octet-stream", &bytes[..]),
        (
            "kart.pdf",
            "application/pdf",
            b"%PDF-1.4\n%\xc3\xa4\xc3\xbc\xc3\xb6\xc3\x9f\n",
        ),
        ("limt inn.png", "image/png", b"\x89PNG\r\n\x1a\n"),
    ]
    .map(|(n, m, d)| (n.to_string(), m.to_string(), d.to_vec()))
    .to_vec();
    assert_eq!(got, want);
}

#[test]
fn what_cannot_be_attached_is_said_by_name() {
    let (dir, core) = core();
    let acc = account(&core, 1, Security::None, None);
    let folder = dir.path().join("Bilder");
    std::fs::create_dir(&folder).unwrap();
    let file = |p: std::path::PathBuf| DraftAttachment::File {
        path: p.display().to_string(),
    };
    let list = [
        file(folder),
        file(dir.path().join("borte.txt")),
        DraftAttachment::Stored { id: 12345 },
        DraftAttachment::Data {
            name: "x.bin".into(),
            data: "not base64!".into(),
        },
    ];
    let info = core.draft_attachments(&list);
    let problem = |i: usize| info[i].problem.as_deref().unwrap_or("none");
    assert!(problem(0).contains("Bilder is a folder"), "{}", problem(0));
    assert!(
        problem(1).contains("cannot read borte.txt"),
        "{}",
        problem(1)
    );
    assert!(problem(2).contains("12345"), "{}", problem(2));
    assert!(problem(3).contains("x.bin"), "{}", problem(3));
    // The same when the file went away after it was added.
    for a in list {
        let draft = Draft {
            account: acc.clone(),
            to: vec![rcpt("", "anna@example.org")],
            attachments: vec![a],
            ..Default::default()
        };
        assert!(core.build_message(&draft).is_err());
    }
}

/// Photos from a phone come "inline", in mail with or without HTML. They
/// are forwarded; the pictures the HTML itself shows are not.
#[test]
fn forwarding_takes_every_file_along() {
    let (dir, core) = core();
    account(&core, 1, Security::None, None);
    let png = "iVBORw0KGgo=";
    let part = |name: &str, extra: &str| {
        format!(
            "--m\nContent-Type: image/png; name=\"{name}\"\n{extra}Content-Disposition: inline; filename=\"{name}\"\nContent-Transfer-Encoding: base64\n\n{png}\n"
        )
    };
    let mail = |n: u32, body: &str, parts: String| {
        format!(
            "From a@example.org Mon Nov 30 10:00:00 2026\nFrom: a@example.org\nTo: me@example.org\nSubject: m{n}\nMessage-ID: <f{n}@example.org>\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=\"m\"\n\n--m\n{body}\n{parts}--m--\n\n"
        )
    };
    let path = dir.path().join("f.mbox");
    std::fs::write(
        &path,
        mail(
            1,
            "Content-Type: text/plain\n\nTwo photos.",
            part("IMG_1.png", "") + &part("IMG_2.png", ""),
        ) + &mail(
            2,
            "Content-Type: text/html\n\n<p>One photo.</p><img src=\"cid:logo@x\">",
            part("logo.png", "Content-ID: <logo@x>\n") + &part("IMG_3.png", ""),
        ),
    )
    .unwrap();
    core.import(&path, &ImportOptions::default()).unwrap();
    for (message, want) in [
        ("f1@example.org", vec!["IMG_1.png", "IMG_2.png"]),
        ("f2@example.org", vec!["IMG_3.png"]),
    ] {
        let id: i64 = core
            .db()
            .conn()
            .query_row(
                "SELECT id FROM messages WHERE message_id = ?1",
                [message],
                |r| r.get(0),
            )
            .unwrap();
        let draft = core.reply_draft(id, ReplyKind::Forward, None).unwrap();
        let names: Vec<String> = core
            .draft_attachments(&draft.attachments)
            .into_iter()
            .map(|i| i.name)
            .collect();
        assert_eq!(names, want, "{message}");
    }
}
