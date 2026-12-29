// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! M1 attachments: extraction checked against the manifest, the same file
//! recognized across mails, thumbnails, saving, and attachment views.

use std::collections::{BTreeMap, BTreeSet};

use lalia_core::Core;
use lalia_core::attachments::THUMB_SIZE;
use lalia_core::bulk::{BulkAction, BulkRequest};
use lalia_core::import::ImportOptions;
use lalia_core::query::{SearchOptions, Target, parse};
use lalia_core::scope::Scope;
use lalia_testkit::fixtures::mbox::{MboxOptions, write_mbox};
use lalia_testkit::fixtures::{Config, Fixture, Message, generate, sha256_hex};

fn setup(count: usize, large_every: usize) -> (tempfile::TempDir, Core, Fixture) {
    let fx = generate(&Config {
        count,
        seed: 21,
        large_every,
    });
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("a.mbox");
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
    (dir, core, fx)
}

/// (attachment id, mime type, content hash) for every attachment.
fn all_attachments(core: &Core) -> Vec<(i64, String, String)> {
    core.db()
        .conn()
        .prepare("SELECT id, mime_type, content_hash FROM attachments ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn extraction_matches_the_manifest() {
    let (_d, core, fx) = setup(600, 250);
    let want: BTreeMap<String, usize> = fx
        .manifest
        .entries
        .iter()
        .flat_map(|e| e.attachments.iter().map(|a| (a.sha256.clone(), a.size)))
        .collect();
    let atts = all_attachments(&core);
    assert!(atts.len() > 100);
    let mut large = 0;
    for (id, _, hash) in &atts {
        let c = core.attachment_content(*id).unwrap();
        assert_eq!(&sha256_hex(&c.data), hash);
        assert_eq!(
            want.get(hash),
            Some(&c.data.len()),
            "attachment {id} not in the manifest"
        );
        if c.data.len() > 5_000_000 {
            large += 1;
        }
    }
    assert!(large > 0, "no large attachment was extracted");
    assert!(core.attachment_content(i64::MAX).is_err());

    // A corrupted store file is caught, not served.
    let (id, _, _) = &atts[0];
    let msg_hash: String = core
        .db()
        .conn()
        .query_row("SELECT m.hash FROM attachments a JOIN messages m ON m.id = a.message_id WHERE a.id = ?1", [id], |r| r.get(0))
        .unwrap();
    let path = core.store().path_for(&msg_hash).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    std::fs::set_permissions(&path, perms).unwrap();
    let raw = std::fs::read(&path).unwrap();
    std::fs::write(&path, &raw[..raw.len() / 2]).unwrap();
    assert!(core.attachment_content(*id).is_err());
}

#[test]
fn the_same_file_is_recognized() {
    let (_d, core, fx) = setup(800, 0);
    // Count attachments per content in the manifest, over distinct stored
    // messages (identical duplicates are stored once).
    let mut seen_msgs = BTreeSet::new();
    let mut per_hash: BTreeMap<String, u64> = BTreeMap::new();
    let mut shared = BTreeSet::new();
    for e in &fx.manifest.entries {
        if !seen_msgs.insert(e.sha256.clone()) {
            continue;
        }
        for a in &e.attachments {
            *per_hash.entry(a.sha256.clone()).or_default() += 1;
            if a.shared {
                shared.insert(a.sha256.clone());
            }
        }
    }
    assert!(!shared.is_empty());
    for h in &shared {
        let r = core
            .search(
                &format!("attachment:hash:{h}"),
                &SearchOptions {
                    target: Target::Attachments,
                    limit: 1000,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(r.total, per_hash[h], "{h}");
        assert!(r.total >= 1);
        assert!(r.attachments.iter().all(|a| a.copies == per_hash[h]));
        // In message view, the same query finds the messages with it.
        let msgs = core
            .matching_ids(&parse(&format!("attachment:hash:{h}")).unwrap())
            .unwrap();
        assert!(msgs.len() as u64 <= r.total);
    }
    // Trashing one copy lowers the count.
    let h = shared
        .iter()
        .find(|h| per_hash[*h] >= 2)
        .expect("a file in two mails");
    let one = core
        .search(
            &format!("attachment:hash:{h}"),
            &SearchOptions {
                target: Target::Attachments,
                limit: 1,
                ..Default::default()
            },
        )
        .unwrap()
        .attachments[0]
        .message_id;
    core.bulk(&BulkRequest {
        action: BulkAction::Trash,
        query: format!("id:{one}"),
        scope: Scope::default(),
        dry_run: false,
    })
    .unwrap();
    let r = core
        .search(
            &format!("attachment:hash:{h}"),
            &SearchOptions {
                target: Target::Attachments,
                limit: 10,
                ..Default::default()
            },
        )
        .unwrap();
    assert!(r.attachments.iter().all(|a| a.copies < per_hash[h]));
}

#[test]
fn thumbnails() {
    let (d, core, _fx) = setup(500, 0);
    let images: Vec<(i64, String, String)> = all_attachments(&core)
        .into_iter()
        .filter(|a| a.1.starts_with("image/"))
        .collect();
    assert!(images.len() > 20);
    let distinct: BTreeSet<&String> = images.iter().map(|a| &a.2).collect();

    let first = core.make_thumbnails(10).unwrap();
    assert!(first.made > 0 && first.made <= 10);
    assert!(first.remaining > 0);
    let rest = core.make_thumbnails(u64::MAX).unwrap();
    assert_eq!(rest.remaining, 0);
    assert_eq!(
        first.made + rest.made,
        distinct.len() as u64,
        "one thumbnail per distinct image"
    );
    assert_eq!(first.failed + rest.failed, 0);
    // Nothing left to do.
    assert_eq!(core.make_thumbnails(u64::MAX).unwrap(), Default::default());

    let r = core
        .search(
            "attachment:type:image",
            &SearchOptions {
                target: Target::Attachments,
                limit: 10_000,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(r.total as usize, images.len());
    for a in &r.attachments {
        let name = a.thumbnail.as_deref().expect("every image has a thumbnail");
        let path = core.thumbnail_path(name).unwrap();
        let img = image::open(&path).unwrap();
        assert!(img.width() <= THUMB_SIZE && img.height() <= THUMB_SIZE);
        assert!(img.width() > 0 && img.height() > 0);
        assert!(path.starts_with(d.path()));
    }
    // Non-images get none.
    let pdf = core
        .search(
            "attachment:type:pdf",
            &SearchOptions {
                target: Target::Attachments,
                limit: 1,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(pdf.attachments[0].thumbnail, None);
    assert_eq!(core.ensure_thumbnail(pdf.attachments[0].id).unwrap(), None);
    assert!(core.thumbnail_path("../../etc/passwd").is_err());
}

#[test]
fn unreadable_images_are_marked_and_thumbnails_follow_the_trash() {
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("x.mbox");
    let png = lalia_testkit::fixtures::files::png(40, 30, [200, 10, 10], [10, 10, 200]);
    let b64 = |b: &[u8]| {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    };
    let msg = |n: u32, name: &str, data: &[u8]| {
        format!(
            "From - Sat Dec  5 10:4{n}:38 2026\nFrom: a@example.org\nSubject: m{n}\nMessage-ID: <m{n}@example.org>\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=\"b\"\n\n--b\nContent-Type: text/plain\n\nhi\n--b\nContent-Type: image/png; name=\"{name}\"\nContent-Disposition: attachment; filename=\"{name}\"\nContent-Transfer-Encoding: base64\n\n{}\n--b--\n\n",
            b64(data)
        )
    };
    let text = msg(1, "good.png", &png)
        + &msg(2, "same.png", &png)
        + &msg(3, "broken.png", b"not a png at all")
        + &msg(4, "../../evil.png", &png);
    std::fs::write(&mbox, text).unwrap();
    let core = Core::open(dir.path().join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();

    let r = core.make_thumbnails(100).unwrap();
    assert_eq!((r.made, r.failed, r.remaining), (1, 1, 0), "{r:?}");
    assert!(r.reused >= 2);
    assert_eq!(
        core.make_thumbnails(100).unwrap().failed,
        0,
        "a failed image is not tried again"
    );
    let atts = core
        .search(
            "",
            &SearchOptions {
                target: Target::Attachments,
                limit: 10,
                default_sort: Some("name".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .attachments;
    let by_name: BTreeMap<&str, &lalia_core::query::AttachmentRow> =
        atts.iter().map(|a| (a.filename.as_str(), a)).collect();
    assert_eq!(by_name["broken.png"].thumbnail, None);
    assert_eq!(
        core.ensure_thumbnail(by_name["broken.png"].id).unwrap(),
        None
    );
    let thumb = by_name["good.png"].thumbnail.clone().unwrap();
    assert_eq!(
        by_name["same.png"].thumbnail.as_deref(),
        Some(thumb.as_str())
    );
    assert_eq!(by_name["good.png"].copies, 3);

    // Saving: into a folder, numbered when taken, never outside it, never
    // over an existing file.
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let s1 = core
        .save_attachment(by_name["good.png"].id, &out, false)
        .unwrap();
    let s2 = core
        .save_attachment(by_name["good.png"].id, &out, false)
        .unwrap();
    assert!(s1.path.ends_with("good.png"));
    assert!(s2.path.ends_with("good (2).png"));
    assert_eq!(std::fs::read(&s1.path).unwrap(), png);
    let evil = core
        .save_attachment(by_name["../../evil.png"].id, &out, false)
        .unwrap();
    assert!(
        std::path::Path::new(&evil.path).starts_with(&out),
        "{}",
        evil.path
    );
    assert!(
        core.save_attachment(
            by_name["good.png"].id,
            std::path::Path::new(&s1.path),
            false
        )
        .is_err()
    );
    let named = out.join("chosen.bin");
    core.save_attachment(by_name["good.png"].id, &named, false)
        .unwrap();
    assert_eq!(std::fs::read(&named).unwrap(), png);

    // Emptying the trash removes a thumbnail only when no mail uses it.
    let thumb_path = core.thumbnail_path(&thumb).unwrap();
    core.bulk(&BulkRequest {
        action: BulkAction::Trash,
        query: "subject:m1 OR subject:m2".into(),
        scope: Scope::default(),
        dry_run: false,
    })
    .unwrap();
    core.empty_trash(Some(0), false).unwrap();
    assert!(thumb_path.is_file(), "still used by m4");
    core.bulk(&BulkRequest {
        action: BulkAction::Trash,
        query: "".into(),
        scope: Scope::default(),
        dry_run: false,
    })
    .unwrap();
    core.empty_trash(Some(0), false).unwrap();
    assert!(!thumb_path.exists());
}

#[test]
fn the_attachments_view() {
    let (_d, core, _fx) = setup(400, 0);
    let n = all_attachments(&core).len() as u64;
    let v = core
        .run_view("attachments", None, &Scope::default(), 0, 50)
        .unwrap();
    assert_eq!(v.total, n);
    assert_eq!(v.groups.iter().map(|g| g.count).sum::<u64>(), n);
    assert!(v.groups.iter().any(|g| g.key == "image/png"));
    let narrowed = core
        .run_view(
            "attachments",
            Some("attachment:type:pdf"),
            &Scope::default(),
            0,
            1000,
        )
        .unwrap();
    assert!(narrowed.total > 0 && narrowed.total < n);
    assert!(
        narrowed
            .attachments
            .iter()
            .all(|a| a.mime_type == "application/pdf")
    );
}

/// Files as mail programs send them: names in other alphabets, the same
/// name twice, no name, a name with characters only some systems take, and
/// one part that has been damaged since.
fn mail_with_files(dir: &std::path::Path) -> (Core, i64) {
    let part = |headers: &str, body: &str| format!("--b\n{headers}\n\n{body}\n");
    let mbox = dir.join("files.mbox");
    let text = String::from(
        "From - Sat Dec  5 10:41:38 2026\nFrom: a@example.org\nSubject: Files\nMessage-ID: <files@example.org>\nMIME-Version: 1.0\nContent-Type: multipart/mixed; boundary=\"b\"\n\n",
    ) + &part("Content-Type: text/plain", "Here they are.")
        + &part(
            "Content-Type: application/pdf\nContent-Disposition: attachment; filename*=UTF-8''S%C3%B8knad%20%C3%A5r%202026.pdf",
            "one",
        )
        + &part(
            "Content-Type: text/csv; name=\"=?UTF-8?B?5aCx5ZGK5pu4LmNzdg==?=\"\nContent-Disposition: attachment",
            "two",
        )
        + &part(
            "Content-Type: text/x-log\nContent-Disposition: attachment; filename=\"notes.txt\"",
            "three",
        )
        + &part(
            "Content-Type: text/x-log\nContent-Disposition: attachment; filename=\"notes.txt\"",
            "four",
        )
        + &part(
            "Content-Type: application/pdf\nContent-Disposition: attachment",
            "five",
        )
        + "--b--\n\n";
    std::fs::write(&mbox, text).unwrap();
    let core = Core::open(dir.join("data")).unwrap();
    core.import(&mbox, &ImportOptions::default()).unwrap();
    let id = core
        .db()
        .conn()
        .query_row("SELECT id FROM messages", [], |r| r.get(0))
        .unwrap();
    (core, id)
}

#[test]
fn all_files_of_a_mail_are_saved_under_their_own_names() {
    let dir = tempfile::tempdir().unwrap();
    let (core, message) = mail_with_files(dir.path());
    let ids: Vec<i64> = core
        .read_message(message, false)
        .unwrap()
        .attachments
        .iter()
        .map(|a| a.id)
        .collect();
    assert_eq!(ids.len(), 5);
    assert_eq!(
        core.attachment_file_name(ids[0]).unwrap(),
        "Søknad år 2026.pdf"
    );
    let nameless = format!("attachment-{}.pdf", ids[4]);
    assert_eq!(core.attachment_file_name(ids[4]).unwrap(), nameless);
    assert!(core.attachment_file_name(i64::MAX).is_err());

    let out = dir.path().join("out");
    assert!(
        core.save_attachments(&ids, &out).is_err(),
        "there is no such folder"
    );
    std::fs::create_dir(&out).unwrap();
    // A file of the user's own with one of the names stays as it is.
    std::fs::write(out.join("報告書.csv"), "mine").unwrap();
    let r = core.save_attachments(&ids, &out).unwrap();
    assert_eq!(r.failed, []);
    assert_eq!(std::path::Path::new(&r.folder), out);
    let mut names: Vec<(String, String)> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap())
        .map(|e| {
            (
                e.file_name().into_string().unwrap(),
                std::fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect();
    names.sort();
    let mut want: Vec<(String, String)> = [
        ("Søknad år 2026.pdf", "one"),
        ("報告書.csv", "mine"),
        ("報告書 (2).csv", "two"),
        ("notes.txt", "three"),
        ("notes (2).txt", "four"),
        (nameless.as_str(), "five"),
    ]
    .map(|(n, c)| (n.to_string(), c.to_string()))
    .to_vec();
    want.sort();
    assert_eq!(names, want);

    // One that cannot be read does not stop the others.
    let again = dir.path().join("again");
    std::fs::create_dir(&again).unwrap();
    let r = core
        .save_attachments(&[ids[0], i64::MAX, ids[2]], &again)
        .unwrap();
    assert_eq!((r.saved.len(), r.failed.len()), (2, 1));
    assert_eq!(r.failed[0].id, i64::MAX);
}

#[test]
fn a_file_is_replaced_only_when_asked_and_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let (core, message) = mail_with_files(dir.path());
    let id = core.read_message(message, false).unwrap().attachments[0].id;
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let file = out.join("chosen name.pdf");
    std::fs::write(&file, "an older and longer version").unwrap();
    assert!(core.save_attachment(id, &file, false).is_err());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "an older and longer version"
    );
    let r = core.save_attachment(id, &file, true).unwrap();
    assert_eq!(std::path::Path::new(&r.path), file);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
    // Into a folder, "replace" still does not replace: nobody was asked
    // about the file there.
    core.save_attachment(id, &out, false).unwrap();
    let second = core.save_attachment(id, &out, true).unwrap();
    assert!(
        second.path.ends_with("Søknad år 2026 (2).pdf"),
        "{second:?}"
    );
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 3);
}
