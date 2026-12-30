// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M2 support in the core: reading a message for the reader pane, and quiet
//! flag changes.

use lalia_core::Core;
use lalia_core::import::ImportOptions;
use lalia_core::reader::FlagChange;
use lalia_core::settings::Settings;

const PNG_1PX: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn message() -> String {
    format!(
        "From: Anna Berg <anna@example.org>\r\n\
To: Bo <bo@example.net>, carl@example.com\r\n\
Cc: Dina <dina@example.org>\r\n\
Subject: Pictures from the trip\r\n\
Date: Tue, 01 Dec 2026 10:00:00 +0000\r\n\
Message-ID: <trip1@example.org>\r\n\
X-Long: first\r\n second\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"out\"\r\n\
\r\n\
--out\r\n\
Content-Type: multipart/related; boundary=\"rel\"; type=\"text/html\"\r\n\
\r\n\
--rel\r\n\
Content-Type: multipart/alternative; boundary=\"alt\"\r\n\
\r\n\
--alt\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Here are the pictures.\r\n\
--alt\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<html><body><p onclick=\"steal()\">Here are the <b>pictures</b>.</p><script>bad()</script>\
<img src=\"cid:pic1@example.org\"><img src=\"https://tracker.example.com/open.gif\"></body></html>\r\n\
--alt--\r\n\
--rel\r\n\
Content-Type: image/png\r\n\
Content-ID: <pic1@example.org>\r\n\
Content-Disposition: inline\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{PNG_1PX}\r\n\
--rel--\r\n\
--out\r\n\
Content-Type: text/plain; name=\"notes.txt\"\r\n\
Content-Disposition: attachment; filename=\"notes.txt\"\r\n\
\r\n\
Bring boots.\r\n\
--out--\r\n"
    )
}

fn setup() -> (tempfile::TempDir, Core, i64) {
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("a.mbox");
    std::fs::write(
        &mbox,
        format!(
            "From MAILER-DAEMON Tue Dec  1 10:00:00 2026\n{}\n",
            message().replace("\r\n", "\n")
        ),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let id: i64 = core
        .db()
        .conn()
        .query_row("SELECT id FROM messages", [], |r| r.get(0))
        .unwrap();
    (dir, core, id)
}

#[test]
fn reads_headers_bodies_and_attachments() {
    let (_d, core, id) = setup();
    let m = core.read_message(id, false).unwrap();
    assert!(m.available);
    assert_eq!(m.subject, "Pictures from the trip");
    assert_eq!(m.from[0].name, "Anna Berg");
    assert_eq!(m.from[0].address, "anna@example.org");
    assert_eq!(m.to.len(), 2);
    assert_eq!(m.cc[0].address, "dina@example.org");
    assert_eq!(m.message_id.as_deref(), Some("trip1@example.org"));
    assert_eq!(m.text.trim(), "Here are the pictures.");
    assert!(
        m.headers
            .iter()
            .any(|(k, v)| k == "X-Long" && v == "first second")
    );
    assert!(m.kept, "imported mail is kept on this device");
    assert!(m.places.is_empty());

    let html = m.html.as_deref().unwrap();
    assert!(html.contains("<b>pictures</b>"));
    assert!(
        !html.contains("script") && !html.contains("onclick"),
        "{html}"
    );
    assert!(!html.contains("tracker.example.com"));
    assert_eq!(m.remote_blocked, 1);
    assert!(!m.remote_allowed);

    assert_eq!(m.attachments.len(), 2, "{:?}", m.attachments);
    let pic = m
        .attachments
        .iter()
        .find(|a| a.mime_type == "image/png")
        .unwrap();
    assert!(pic.is_inline && pic.in_body);
    assert!(html.contains(&format!("lalia-att:{}", pic.id)), "{html}");
    let notes = m
        .attachments
        .iter()
        .find(|a| a.filename == "notes.txt")
        .unwrap();
    assert!(!notes.is_inline && !notes.in_body);
    assert_eq!(
        core.attachment_content(notes.id).unwrap().data,
        b"Bring boots."
    );

    // Allowed once, or always for the sender.
    let m = core.read_message(id, true).unwrap();
    assert!(m.html.unwrap().contains("tracker.example.com"));
    assert_eq!(m.remote_blocked, 0);
    core.save_settings(&Settings {
        remote_content_senders: vec!["Anna@Example.org".into()],
        ..core.settings().unwrap()
    })
    .unwrap();
    let m = core.read_message(id, false).unwrap();
    assert!(m.remote_allowed);
    assert_eq!(m.remote_blocked, 0);

    assert_eq!(
        core.read_message(id + 1000, false).unwrap_err().kind,
        lalia_core::error::ErrorKind::NotFound
    );
}

#[test]
fn quiet_flag_changes_leave_no_undo_record() {
    let (_d, core, id) = setup();
    let set = |read, flagged| {
        core.set_flags(&FlagChange {
            ids: vec![id],
            read,
            flagged,
        })
        .unwrap()
    };
    let start = core.read_message(id, false).unwrap().is_read;
    assert_eq!(set(Some(!start), None), 1);
    assert_eq!(set(Some(!start), None), 0, "no change the second time");
    assert_eq!(set(None, Some(true)), 1);
    let m = core.read_message(id, false).unwrap();
    assert_eq!(m.is_read, !start);
    assert!(m.is_flagged);
    assert!(core.list_bulk_actions(10).unwrap().is_empty());
}

/// Apple Mail marks PDFs "inline", and phones do it to photos, in HTML mail
/// that does not show them itself. They are files the user must be able to
/// see, and mail with a PDF has an attachment.
#[test]
fn files_marked_inline_are_not_hidden() {
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("a.mbox");
    std::fs::write(
        &mbox,
        format!(
            "From MAILER-DAEMON Tue Dec  1 10:00:00 2026\n\
From: Anna <anna@example.org>\nSubject: Scan\nMessage-ID: <scan@example.org>\nMIME-Version: 1.0\n\
Content-Type: multipart/mixed; boundary=\"m\"\n\n\
--m\nContent-Type: text/html; charset=utf-8\n\n<p>See the scan.</p><img src=\"cid:logo@x\">\n\
--m\nContent-Type: application/pdf; name=\"scan.pdf\"\nContent-Disposition: inline; filename=\"scan.pdf\"\n\nPDF\n\
--m\nContent-Type: image/png; name=\"photo.png\"\nContent-Disposition: inline; filename=\"photo.png\"\nContent-Transfer-Encoding: base64\n\n{PNG_1PX}\n\
--m\nContent-Type: image/png; name=\"logo.png\"\nContent-ID: <logo@x>\nContent-Disposition: inline; filename=\"logo.png\"\nContent-Transfer-Encoding: base64\n\n{PNG_1PX}\n\
--m--\n\n"
        ),
    )
    .unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let id: i64 = core
        .db()
        .conn()
        .query_row(
            "SELECT id FROM messages WHERE has_attachments = 1",
            [],
            |r| r.get(0),
        )
        .expect("the mail has an attachment");
    let m = core.read_message(id, false).unwrap();
    let seen: Vec<(&str, bool, bool)> = m
        .attachments
        .iter()
        .map(|a| (a.filename.as_str(), a.is_inline, a.in_body))
        .collect();
    assert_eq!(
        seen,
        [
            ("scan.pdf", false, false),
            ("photo.png", true, false),
            ("logo.png", true, true)
        ]
    );
}

/// M12: HTML in the skin's style, as the settings say or as asked for.
#[test]
fn html_opens_as_the_settings_say() {
    use lalia_core::settings::{HtmlMail, Skin};
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    let mbox = dir.path().join("m.mbox");
    std::fs::write(
        &mbox,
        "From x Sat Dec  5 10:00:00 2026\nFrom: a@example.org\nSubject: s\nMessage-ID: <h@x>\nMIME-Version: 1.0\nContent-Type: text/html\n\n<p style=\"color:red\">Hi<span style=\"display:none\">HIDDEN</span></p>\n\nFrom x Sat Dec  5 10:00:01 2026\nFrom: a@example.org\nSubject: t\nMessage-ID: <t@x>\n\nplain\n",
    )
    .unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let id = |subject: &str| -> i64 {
        core.db()
            .conn()
            .query_row(
                "SELECT id FROM messages WHERE subject = ?1",
                [subject],
                |r| r.get(0),
            )
            .unwrap()
    };
    let (html, plain) = (id("s"), id("t"));
    let read = |as_asked| core.read_message_as(html, false, as_asked).unwrap();
    let is_restyled = |m: &lalia_core::reader::MessageDetail| {
        let h = m.html.as_deref().unwrap();
        assert_eq!(h.contains("red"), !m.restyled, "{h}");
        assert_eq!(h.contains("HIDDEN"), !m.restyled, "{h}");
        assert!(h.contains("Hi"));
        m.restyled
    };
    for (skin, html_mail, restyled) in [
        (Skin::Standard, HtmlMail::Skin, false),
        (Skin::Standard, HtmlMail::Restyled, true),
        (Skin::Amber, HtmlMail::Skin, true),
        (Skin::Amber, HtmlMail::AsSent, false),
    ] {
        let mut s = core.settings().unwrap();
        (s.skin, s.html_mail) = (skin, html_mail);
        core.save_settings(&s).unwrap();
        assert_eq!(core.settings().unwrap(), s);
        assert_eq!(is_restyled(&read(None)), restyled, "{skin:?} {html_mail:?}");
        assert!(is_restyled(&read(Some(true))));
        assert!(!is_restyled(&read(Some(false))));
        // Replies and forwards read it as it was sent.
        assert!(!is_restyled(&core.read_message(html, false).unwrap()));
        assert!(
            !core
                .read_message_as(plain, false, Some(true))
                .unwrap()
                .restyled
        );
    }
}

/// What this version does not know, such as the skin of a later one, is as
/// if nothing were chosen.
#[test]
fn an_unknown_skin_is_the_standard_one() {
    use lalia_core::settings::{HtmlMail, Skin};
    let dir = tempfile::tempdir().unwrap();
    let core = Core::open(dir.path()).unwrap();
    core.db()
        .conn()
        .execute_batch(
            "INSERT INTO settings (key, value) VALUES ('skin', '\"velvet\"'), ('html_mail', '7'),
             ('screen_effects', '\"yes\"'), ('trash_retention_days', '12')",
        )
        .unwrap();
    let s = core.settings().unwrap();
    assert_eq!((s.skin, s.html_mail), (Skin::Standard, HtmlMail::Skin));
    assert!(!s.screen_effects && !s.restyles());
    assert_eq!(s.trash_retention_days, 12);
}
