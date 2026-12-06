// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The `lalia` binary, run as a user would.

use std::process::Command;

fn lalia() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lalia"));
    c.env_remove("LALIA_DATA_DIR");
    c
}

fn run_ok(c: &mut Command) -> String {
    let out = c.output().expect("run lalia");
    assert!(
        out.status.success(),
        "lalia failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf-8 output")
}

#[test]
fn ping_status_and_api() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let out = run_ok(lalia().arg("--data-dir").arg(&d).arg("ping"));
    assert!(out.starts_with("pong "));

    let out = run_ok(lalia().arg("--data-dir").arg(&d).arg("status"));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["messages"], 0);
    assert!(v["schema_version"].as_u64().unwrap() >= 1);
    assert!(d.join("lalia.db").is_file());

    let out = run_ok(
        lalia()
            .arg("--data-dir")
            .arg(&d)
            .args(["api", r#"{"cmd":"status"}"#]),
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["ok"]["type"], "status");

    // The data directory can come from the environment.
    let out = run_ok(lalia().env("LALIA_DATA_DIR", &d).arg("status"));
    assert!(out.contains("schema_version"));

    // An invalid command is an error with a JSON reply and exit code 1.
    let out = lalia()
        .arg("--data-dir")
        .arg(&d)
        .args(["api", r#"{"cmd":"nope"}"#])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["err"]["kind"], "invalid_input");
}

/// M0 check: the generator produces a 10,000-mail mbox.
#[test]
fn generates_10000_mail_mbox() {
    let dir = tempfile::tempdir().unwrap();
    let mbox = dir.path().join("fixture.mbox");
    let manifest = dir.path().join("manifest.json");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "10000", "--out"])
            .arg(&mbox)
            .arg("--manifest")
            .arg(&manifest),
    );
    let data = std::fs::read(&mbox).unwrap();
    let from_lines = data
        .split(|&b| b == b'\n')
        .filter(|l| l.starts_with(b"From "))
        .count();
    // 10,000 messages plus 50 expunged ones that importers must skip.
    assert_eq!(from_lines, 10_050);
    let m: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(m["entries"].as_array().unwrap().len(), 10_000);
    assert_eq!(m["expunged_count"], 50);

    // Same seed, same bytes.
    let mbox2 = dir.path().join("again.mbox");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "10000", "--out"])
            .arg(&mbox2),
    );
    assert!(std::fs::read(&mbox2).unwrap() == data);
}

#[test]
fn import_mbox_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let mbox = dir.path().join("f.mbox");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "400", "--out"])
            .arg(&mbox),
    );
    let out = run_ok(
        lalia()
            .arg("--data-dir")
            .arg(&d)
            .arg("import")
            .arg(&mbox)
            .arg("--dry-run"),
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["messages"], 400);
    let out = run_ok(lalia().arg("--data-dir").arg(&d).arg("import").arg(&mbox));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["kind"], "mbox");
    assert_eq!(v["skipped_expunged"], 2);
    let imported = v["imported"].as_u64().unwrap();
    assert!(imported > 380 && imported <= 400);
    let out = run_ok(lalia().arg("--data-dir").arg(&d).arg("status"));
    let s: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(s["messages"].as_u64().unwrap(), imported);
}

#[test]
fn generates_maildir_and_thunderbird_tree() {
    let dir = tempfile::tempdir().unwrap();
    let md = dir.path().join("md");
    run_ok(
        lalia()
            .args(["dev", "gen-maildir", "--count", "300", "--out"])
            .arg(&md),
    );
    assert!(md.join("cur").is_dir());
    assert!(md.join(".Sent").join("cur").is_dir());
    let tb = dir.path().join("tb");
    run_ok(
        lalia()
            .args(["dev", "gen-thunderbird", "--count", "300", "--out"])
            .arg(&tb),
    );
    assert!(tb.join("Inbox").is_file());
    assert!(tb.join("Lists.sbd").is_dir());
    assert!(tb.join("Lists").is_file());
}

#[test]
fn imap_fill_refuses_remote_hosts() {
    let out = lalia()
        .args([
            "dev",
            "imap-fill",
            "--count",
            "1",
            "--host",
            "imap.example.org",
            "--port",
            "143",
            "--user",
            "x",
            "--password",
            "y",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("test server on this machine"));
}

#[test]
fn search_views_and_query_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let mbox = dir.path().join("f.mbox");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "300", "--out"])
            .arg(&mbox),
    );
    run_ok(lalia().arg("--data-dir").arg(&d).arg("import").arg(&mbox));
    let base = || {
        let mut c = lalia();
        c.arg("--data-dir").arg(&d);
        c
    };

    let out = run_ok(base().args(["search", "has:attachment", "--limit", "0", "--json"]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let with_att = v["total"].as_u64().unwrap();
    assert!(with_att > 0);
    let out = run_ok(base().args(["search", "has:attachment group:year", "--limit", "5"]));
    assert!(out.starts_with(&format!("{with_att} matching")), "{out}");
    assert!(out.contains("== "));
    let out = run_ok(base().args(["search", "", "--attachments", "--limit", "3", "--json"]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["attachments"].as_array().unwrap().len(), 3);

    // A bad query fails with the position in the message.
    let out = base().args(["search", "frm:x"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("frm"));

    let out = run_ok(base().args([
        "views",
        "save",
        "--name",
        "Unread with files",
        "--query",
        "is:unread has:attachment sort:size-desc",
    ]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let id = v["id"].as_str().unwrap().to_owned();
    assert_eq!(v["sort"], "size-desc");
    let out = run_ok(base().args(["views", "list"]));
    assert!(out.contains("Unread with files"));
    assert!(out.lines().any(|l| l.starts_with("inbox ")));
    let out = run_ok(base().args(["views", "run", &id, "--json", "--limit", "1000"]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let sizes: Vec<i64> = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["size"].as_i64().unwrap())
        .collect();
    assert!(!sizes.is_empty());
    assert!(sizes.windows(2).all(|p| p[0] >= p[1]));
    run_ok(base().args(["views", "delete", &id]));
    assert!(
        !base()
            .args(["views", "show", &id])
            .output()
            .unwrap()
            .status
            .success()
    );

    let out = run_ok(base().args(["query", "parse", "from:anna (a OR b) group:year"]));
    let ast: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(ast["group"], "year");
    let out = run_ok(base().args(["query", "print", &ast.to_string()]));
    assert_eq!(out.trim(), "from:anna (a OR b) group:year");
}

#[test]
fn categories_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let mbox = dir.path().join("f.mbox");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "300", "--out"])
            .arg(&mbox),
    );
    run_ok(lalia().arg("--data-dir").arg(&d).arg("import").arg(&mbox));
    let base = || {
        let mut c = lalia();
        c.arg("--data-dir").arg(&d);
        c
    };
    let json = |out: String| serde_json::from_str::<serde_json::Value>(&out).unwrap();

    let v = json(run_ok(base().args([
        "categories",
        "save",
        "--name",
        "Files",
        "--inbox",
        "never",
    ])));
    assert_eq!(v["inbox_policy"], "never");
    let v = json(run_ok(base().args([
        "categories",
        "preview",
        "files",
        "has:attachment",
    ])));
    let n = v["would_add"].as_u64().unwrap();
    assert!(n > 0);
    let v = json(run_ok(base().args([
        "categories",
        "add-rule",
        "files",
        "has:attachment",
    ])));
    let rule = v["id"].as_str().unwrap().to_owned();
    assert_eq!(v["notify"], true);
    // A rule can keep quiet about the mail it matches.
    let v = json(run_ok(base().args([
        "categories",
        "add-rule",
        "files",
        "larger:100M",
        "--no-notify",
    ])));
    assert_eq!(v["notify"], false);
    let v = json(run_ok(base().args(["categories", "run", "--dry-run"])));
    assert_eq!(v["categories"][0]["added"].as_u64(), Some(n));
    let v = json(run_ok(base().args(["categories", "run", "files"])));
    assert_eq!(v["categories"][0]["added"].as_u64(), Some(n));
    let out = run_ok(base().args(["categories", "list"]));
    assert!(
        out.contains("Files") && out.contains("has:attachment"),
        "{out}"
    );

    let v = json(run_ok(base().args([
        "search",
        "category:files",
        "--limit",
        "1",
        "--json",
    ])));
    let first = v["messages"][0]["id"].as_i64().unwrap().to_string();
    assert_eq!(
        run_ok(base().args(["categories", "unassign", "files", &first])).trim(),
        "1"
    );
    let v = json(run_ok(base().args(["categories", "of", &first])));
    assert_eq!(v.as_array().unwrap().len(), 0);
    assert_eq!(
        run_ok(base().args(["categories", "assign", "files", &first])).trim(),
        "1"
    );
    let v = json(run_ok(base().args(["categories", "of", &first])));
    assert_eq!(v[0]["source"], "manual");

    let v = json(run_ok(base().args(["categories", "suggest", &first])));
    assert!(v.as_array().unwrap().iter().any(|s| s["kind"] == "sender"));
    let v = json(run_ok(base().args([
        "categories",
        "delete-rule",
        &rule,
        "--remove-members",
    ])));
    assert_eq!(v["removed"].as_u64(), Some(n - 1));
    let out = base()
        .args(["categories", "add-rule", "files", "category:x"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    run_ok(base().args(["categories", "delete", "files"]));
    assert_eq!(run_ok(base().args(["categories", "list"])).trim(), "");
}

#[test]
fn bulk_duplicates_trash_and_settings_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let mbox = dir.path().join("f.mbox");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "500", "--out"])
            .arg(&mbox),
    );
    run_ok(lalia().arg("--data-dir").arg(&d).arg("import").arg(&mbox));
    let base = || {
        let mut c = lalia();
        c.arg("--data-dir").arg(&d);
        c
    };
    let json = |out: String| serde_json::from_str::<serde_json::Value>(&out).unwrap();

    let v = json(run_ok(base().args(["duplicates", "find", "--limit", "3"])));
    let separate = v["message_id"].as_u64().unwrap() + v["content"].as_u64().unwrap();
    assert!(separate > 0);
    assert!(v["identical"].as_u64().unwrap() > 0);
    assert_eq!(v["groups"].as_array().unwrap().len(), 3);
    let v = json(run_ok(base().args(["duplicates", "trash", "--dry-run"])));
    assert_eq!(v["changed"].as_u64(), Some(separate));
    let v = json(run_ok(base().args(["duplicates", "trash"])));
    let dup_action = v["action_id"].as_i64().unwrap();

    let v = json(run_ok(base().args([
        "bulk",
        "run",
        "flag",
        "has:attachment",
        "--dry-run",
    ])));
    let n = v["changed"].as_u64().unwrap();
    assert!(n > 0);
    let v = json(run_ok(base().args([
        "bulk",
        "run",
        "flag",
        "has:attachment",
    ])));
    assert_eq!(v["changed"].as_u64(), Some(n));
    let id = v["action_id"].as_i64().unwrap().to_string();
    let v = json(run_ok(base().args([
        "search",
        "is:flagged has:attachment",
        "--limit",
        "0",
        "--json",
    ])));
    assert!(v["total"].as_u64().unwrap() >= n);
    let v = json(run_ok(base().args(["bulk", "undo", &id])));
    assert_eq!(v["changed"].as_u64(), Some(n));
    let out = base().args(["bulk", "run", "assign", ""]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--category"));
    let v = json(run_ok(base().args(["bulk", "log"])));
    assert_eq!(v.as_array().unwrap().len(), 2);
    assert_eq!(v[1]["id"].as_i64(), Some(dup_action));

    let v = json(run_ok(base().args(["trash", "empty", "--dry-run"])));
    assert_eq!(v["messages"], 0);
    assert_eq!(v["not_yet_due"].as_u64(), Some(separate));
    let v = json(run_ok(base().args([
        "trash",
        "empty",
        "--older-than-days",
        "0",
    ])));
    assert_eq!(v["messages"].as_u64(), Some(separate));
    let v = json(run_ok(base().args([
        "settings",
        "set",
        "--trash-retention-days",
        "14",
    ])));
    assert_eq!(v["trash_retention_days"], 14);
    let v = json(run_ok(base().args(["settings", "show"])));
    assert_eq!(v["trash_retention_days"], 14);
}

#[test]
fn attachments_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let mbox = dir.path().join("f.mbox");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "200", "--out"])
            .arg(&mbox),
    );
    run_ok(lalia().arg("--data-dir").arg(&d).arg("import").arg(&mbox));
    let base = || {
        let mut c = lalia();
        c.arg("--data-dir").arg(&d);
        c
    };
    let json = |out: String| serde_json::from_str::<serde_json::Value>(&out).unwrap();
    let v = json(run_ok(base().args([
        "attachments",
        "thumbnails",
        "--limit",
        "5",
    ])));
    assert_eq!(v["made"], 5);
    let v = json(run_ok(base().args(["attachments", "thumbnails"])));
    assert_eq!(v["remaining"], 0);
    let v = json(run_ok(base().args([
        "search",
        "attachment:type:pdf",
        "--attachments",
        "--limit",
        "1",
        "--json",
    ])));
    let a = &v["attachments"][0];
    let id = a["id"].as_i64().unwrap().to_string();
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let v = json(run_ok(
        base().args(["attachments", "save", &id, "--out"]).arg(&out),
    ));
    assert_eq!(v["size"], a["size"]);
    let saved = std::path::PathBuf::from(v["path"].as_str().unwrap());
    assert!(saved.starts_with(&out));
    assert!(std::fs::read(&saved).unwrap().starts_with(b"%PDF"));
    // An existing file is not replaced.
    let o = base()
        .args(["attachments", "save", &id, "--out"])
        .arg(&saved)
        .output()
        .unwrap();
    assert!(!o.status.success());
}

#[test]
fn contacts_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let mbox = dir.path().join("f.mbox");
    run_ok(
        lalia()
            .args(["dev", "gen-mbox", "--count", "300", "--out"])
            .arg(&mbox),
    );
    let base = || {
        let mut c = lalia();
        c.arg("--data-dir").arg(&d);
        c
    };
    let json = |out: String| serde_json::from_str::<serde_json::Value>(&out).unwrap();
    run_ok(base().arg("import").arg(&mbox));
    let v = json(run_ok(base().args([
        "contacts",
        "suggestions",
        "--limit",
        "3",
    ])));
    let first = v[0]["address"].as_str().unwrap().to_owned();
    let v = json(run_ok(base().args(["contacts", "accept", &first])));
    let a = v["id"].as_str().unwrap().to_owned();
    let v = json(run_ok(base().args([
        "contacts",
        "add",
        "--name",
        "Kari",
        "--email",
        "kari@example.org",
        "--group",
        "Kor",
    ])));
    let b = v["id"].as_str().unwrap().to_owned();
    let out = run_ok(base().args(["contacts", "list"]));
    assert!(out.starts_with("2 contacts"), "{out}");
    assert!(out.contains("kari@example.org"));
    let v = json(run_ok(base().args(["contacts", "groups"])));
    assert_eq!(v[0]["name"], "Kor");
    assert_eq!(
        run_ok(base().args(["contacts", "members", "kor", &a])).trim(),
        "1"
    );
    let vcf = dir.path().join("all.vcf");
    run_ok(base().args(["contacts", "export"]).arg(&vcf));
    assert!(
        !base()
            .args(["contacts", "export"])
            .arg(&vcf)
            .output()
            .unwrap()
            .status
            .success()
    );
    run_ok(base().args(["contacts", "export", "--replace"]).arg(&vcf));
    run_ok(base().args(["contacts", "delete", &b]));
    let v = json(run_ok(
        base().args(["contacts", "import", "--dry-run"]).arg(&vcf),
    ));
    assert_eq!(
        (v["created"].as_u64(), v["updated"].as_u64()),
        (Some(1), Some(1))
    );
    let v = json(run_ok(base().args(["contacts", "import"]).arg(&vcf)));
    assert_eq!(v["cards"], 2);
    let v = json(run_ok(base().args(["contacts", "show", &b])));
    assert_eq!(v["display_name"], "Kari");
    let v = json(run_ok(base().args([
        "search",
        "contact-group:kor",
        "--limit",
        "0",
        "--json",
    ])));
    assert!(v["total"].as_u64().unwrap() > 0);
}

#[test]
fn accounts_sync_and_moves_from_cli() {
    use lalia_testkit::dovecot::{Dovecot, User};
    use lalia_testkit::fixtures::{Config, generate};
    use std::io::Write;

    let user = User::new("clitester", "cli-test-password");
    let Some(dv) = Dovecot::start_or_skip(std::slice::from_ref(&user)) else {
        return;
    };
    let fx = generate(&Config {
        count: 40,
        seed: 31,
        large_every: 0,
    });
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let mut s = lalia_testkit::imap_fill::login(&dv.host, dv.port, &user.name, &user.password)
            .await
            .unwrap();
        lalia_testkit::imap_fill::fill(&mut s, &fx).await.unwrap();
        s.logout().await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let secrets = dir.path().join("secrets.json");
    let cmd = || {
        let mut c = lalia();
        c.env("LALIA_TEST_SECRETS_FILE", &secrets)
            .arg("--data-dir")
            .arg(&d);
        c
    };

    // The password comes from stdin, never from the arguments.
    let mut child = cmd()
        .args(["accounts", "add", "--email", "clitester@example.org"])
        .args(["--username", "clitester", "--imap-host", "127.0.0.1"])
        .args([
            "--imap-port",
            &dv.port.to_string(),
            "--imap-security",
            "none",
        ])
        .arg("--password-stdin")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"cli-test-password\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["has_password"], true);
    assert!(!String::from_utf8_lossy(&out.stdout).contains("cli-test-password"));
    let id = v["id"].as_str().unwrap().to_string();

    assert!(
        run_ok(cmd().args(["accounts", "test", &id]))
            .trim()
            .parse::<u64>()
            .unwrap()
            > 0
    );
    // Never checked: its automatic check is due. After that it is not,
    // and a first sync announces nothing.
    assert_eq!(v["check_automatically"], true);
    assert_eq!(v["check_interval_minutes"], 10);
    assert_eq!(v["notify_new_mail"], true);
    let out = run_ok(cmd().args(["sync", "--due"]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v[0]["report"]["new_messages"].as_u64().unwrap() > 0, "{v}");
    assert_eq!(v[0]["report"]["new_mail"]["count"], 0, "{v}");
    let out = run_ok(cmd().args(["sync", "--due"]));
    assert_eq!(out.trim(), "[]");
    let out = run_ok(cmd().arg("sync"));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["report"]["new_messages"], 0, "{v}");
    let out = run_ok(cmd().args(["accounts", "show", &id]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v["last_check"].as_i64().is_some(), "{v}");
    let out = run_ok(cmd().args(["folders", &id]));
    assert!(out.contains("\"INBOX\""));

    let out = run_ok(cmd().args(["move", "device", "folder:INBOX", "--dry-run"]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let n = v["messages"].as_u64().unwrap();
    assert!(n > 0);
    run_ok(cmd().args(["move", "device", "folder:INBOX"]));
    let out = run_ok(cmd().args(["ops", "list"]));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    run_ok(cmd().args(["sync", "--account", &id]));
    let out = run_ok(cmd().args(["search", "location:device-only", "--limit", "0"]));
    assert!(out.contains(&format!("{n} matching")), "{out}");
    run_ok(cmd().args([
        "move",
        "server",
        "location:device-only",
        "--account",
        &id,
        "--folder",
        "Archive",
    ]));
    run_ok(cmd().args(["sync"]));
    let out = run_ok(cmd().args(["search", "location:device-only", "--limit", "0"]));
    assert!(out.contains("0 matching"), "{out}");
    let out = run_ok(cmd().args(["search", "folder:Archive", "--limit", "0"]));
    let archived: u64 = out.split_whitespace().next().unwrap().parse().unwrap();
    assert!(archived >= n, "{out}");

    // Sync between devices: off, on, run, and as part of mail sync.
    let out = run_ok(cmd().args(["device-sync", "status"]));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&out).unwrap()["account"],
        serde_json::Value::Null
    );
    assert!(
        !cmd()
            .args(["device-sync", "run"])
            .output()
            .unwrap()
            .status
            .success()
    );
    run_ok(cmd().args(["categories", "save", "--name", "Synced"]));
    let out = run_ok(cmd().args(["device-sync", "on", &id]));
    assert!(out.contains(&id), "{out}");
    let v: serde_json::Value =
        serde_json::from_str(&run_ok(cmd().args(["device-sync", "run"]))).unwrap();
    assert_eq!(v["uploaded"], true, "{v}");
    let v: serde_json::Value = serde_json::from_str(&run_ok(cmd().arg("sync"))).unwrap();
    assert_eq!(v[0]["report"]["device_sync"]["uploaded"], false, "{v}");
    assert!(!run_ok(cmd().args(["folders", &id])).contains("Lalia-Settings"));
    let v: serde_json::Value =
        serde_json::from_str(&run_ok(cmd().args(["device-sync", "status"]))).unwrap();
    assert!(v["last_sync"].as_i64().is_some(), "{v}");
    run_ok(cmd().args(["device-sync", "off"]));

    // How often it is checked, and whether new mail is announced. The
    // password is kept.
    let port = dv.port.to_string();
    let out = run_ok(cmd().args([
        "accounts",
        "set",
        &id,
        "--email",
        "clitester@example.org",
        "--username",
        "clitester",
        "--imap-host",
        "127.0.0.1",
        "--imap-port",
        &port,
        "--imap-security",
        "none",
        "--no-auto-check",
        "--check-interval",
        "45",
        "--no-notify",
    ]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["check_automatically"], false, "{v}");
    assert_eq!(v["check_interval_minutes"], 45);
    assert_eq!(v["notify_new_mail"], false);
    assert_eq!(v["has_password"], true);
    assert_eq!(run_ok(cmd().args(["sync", "--due"])).trim(), "[]");
    run_ok(cmd().arg("sync"));

    let out = run_ok(cmd().args(["accounts", "delete", &id, "--dry-run"]));
    assert!(out.contains("to_trash"));
}

#[test]
fn send_and_reply_from_cli() {
    use lalia_testkit::smtp_sink::{SinkOptions, SmtpSink};
    use std::io::Write;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let sink = rt
        .block_on(SmtpSink::start_with(SinkOptions {
            credentials: Some(("me".into(), "cli-send-pw".into())),
            ..Default::default()
        }))
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let secrets = dir.path().join("secrets.json");
    let cmd = || {
        let mut c = lalia();
        c.env("LALIA_TEST_SECRETS_FILE", &secrets)
            .arg("--data-dir")
            .arg(&d);
        c
    };
    let mut child = cmd()
        .args([
            "accounts",
            "add",
            "--email",
            "me@example.org",
            "--username",
            "me",
        ])
        .args([
            "--smtp-host",
            "127.0.0.1",
            "--smtp-port",
            &sink.port.to_string(),
        ])
        .args(["--smtp-security", "none", "--password-stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"cli-send-pw\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let id = v["id"].as_str().unwrap().to_string();

    let send = |extra: &[&str]| {
        run_ok(
            cmd()
                .args(["send", "--account", &id, "--to", "Anna <anna@example.org>"])
                .args(["--subject", "Hei fra CLI", "--text", "Tekst"])
                .args(extra),
        )
    };
    let out = send(&["--dry-run"]);
    assert!(out.contains("\"dry_run\": true"), "{out}");
    assert!(sink.deliveries().is_empty());
    let out = send(&[]);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let sent = v["message"].as_i64().unwrap();
    let got = rt.block_on(sink.wait_for(1, std::time::Duration::from_secs(5)));
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].rcpt_to, vec!["anna@example.org"]);

    // A reply draft to one's own message goes to its recipients; edit and
    // send it as JSON.
    let draft = run_ok(cmd().args(["reply", &sent.to_string()]));
    let mut v: serde_json::Value = serde_json::from_str(&draft).unwrap();
    assert_eq!(v["to"][0]["address"], "anna@example.org");
    assert_eq!(v["subject"], "Re: Hei fra CLI");
    v["text"] = "Svar".into();
    let file = dir.path().join("draft.json");
    std::fs::write(&file, v.to_string()).unwrap();
    run_ok(cmd().args(["send", "--draft"]).arg(&file));
    let got = rt.block_on(sink.wait_for(2, std::time::Duration::from_secs(5)));
    assert_eq!(got.len(), 2);
    let text = String::from_utf8_lossy(&got[1].data);
    assert!(text.contains("In-Reply-To:"), "{text}");
}

#[test]
fn show_and_mark_from_cli() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let mbox = dir.path().join("a.mbox");
    std::fs::write(
        &mbox,
        "From - Sat Dec  5 10:40:38 2026\nFrom: Ann <ann@example.org>\nTo: bo@example.net\nSubject: Boots\nContent-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/plain\n\nBring boots.\n--b\nContent-Type: text/plain; name=list.txt\nContent-Disposition: attachment; filename=list.txt\n\nboots\n--b--\n",
    )
    .unwrap();
    run_ok(lalia().arg("--data-dir").arg(&d).arg("import").arg(&mbox));
    let out = run_ok(lalia().arg("--data-dir").arg(&d).args(["show", "1"]));
    assert!(out.contains("From: Ann <ann@example.org>"), "{out}");
    assert!(out.contains("Subject: Boots"));
    assert!(out.contains("Location: this device"));
    assert!(out.contains("Bring boots."));
    assert!(out.contains("list.txt (text/plain, 5 bytes)"), "{out}");
    let out = run_ok(
        lalia()
            .arg("--data-dir")
            .arg(&d)
            .args(["show", "1", "--json"]),
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["subject"], "Boots");

    let out = run_ok(
        lalia()
            .arg("--data-dir")
            .arg(&d)
            .args(["mark", "1", "--flag", "--read"]),
    );
    assert!(out.trim().parse::<u64>().unwrap() >= 1);
    let out = run_ok(
        lalia()
            .arg("--data-dir")
            .arg(&d)
            .args(["search", "is:flagged"]),
    );
    assert!(out.starts_with("1 matching"), "{out}");
    let bad = lalia()
        .arg("--data-dir")
        .arg(&d)
        .args(["mark", "1"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
}

/// One HTTP/1.1 request to the bridge; returns (status code, body).
fn http(port: u16, raw: &str) -> (u16, String) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(raw.as_bytes()).unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf).into_owned();
    let code = text[9..12].parse().unwrap();
    let body = text
        .split_once("\r\n\r\n")
        .map(|x| x.1)
        .unwrap_or("")
        .to_owned();
    (code, body)
}

#[cfg(feature = "dev-bridge")]
#[test]
fn dev_bridge_guards_the_core() {
    use std::io::BufRead;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().join("data");
    let ui = dir.path().join("ui");
    std::fs::create_dir_all(&ui).unwrap();
    std::fs::write(
        ui.join("index.html"),
        "<html><head></head><body>ui</body></html>",
    )
    .unwrap();
    std::fs::write(ui.join("app.js"), "console.log(1)").unwrap();
    std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
    let mut child = lalia()
        .arg("--data-dir")
        .arg(&d)
        .args(["dev", "bridge", "--static"])
        .arg(&ui)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    // "bridge http://127.0.0.1:PORT/ token TOKEN"
    let port: u16 = line
        .split(':')
        .nth(2)
        .unwrap()
        .trim_end_matches(|c: char| !c.is_ascii_digit())
        .split('/')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    let token = line.split_whitespace().last().unwrap().to_owned();
    let host = format!("127.0.0.1:{port}");
    let api = |host: &str, token: Option<&str>, ctype: &str, body: &str| {
        let t = token
            .map(|t| format!("x-lalia-token: {t}\r\n"))
            .unwrap_or_default();
        http(
            port,
            &format!(
                "POST /api HTTP/1.1\r\nHost: {host}\r\n{t}Content-Type: {ctype}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let ping = r#"{"cmd":"ping"}"#;
    let (code, body) = api(&host, Some(&token), "application/json", ping);
    assert_eq!(code, 200);
    assert!(body.contains(r#""type":"pong""#), "{body}");
    assert_eq!(api(&host, None, "application/json", ping).0, 403);
    assert_eq!(api(&host, Some("wrong"), "application/json", ping).0, 403);
    assert_eq!(api(&host, Some(&token), "text/plain", ping).0, 415);
    assert_eq!(
        api("evil.example:80", Some(&token), "application/json", ping).0,
        421
    );

    // The page gets the token; other files are served as they are.
    let (code, body) = http(port, &format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n"));
    assert_eq!(code, 200);
    assert!(body.contains(&format!("content=\"{token}\"")));
    let (code, body) = http(
        port,
        &format!("GET /app.js HTTP/1.1\r\nHost: {host}\r\n\r\n"),
    );
    assert_eq!((code, body.as_str()), (200, "console.log(1)"));
    let (_, body) = http(
        port,
        &format!("GET /../secret.txt HTTP/1.1\r\nHost: {host}\r\n\r\n"),
    );
    assert!(!body.contains("secret"));
    let (_, body) = http(
        port,
        &format!("GET /%2e%2e/secret.txt HTTP/1.1\r\nHost: {host}\r\n\r\n"),
    );
    assert!(!body.contains("secret"));
    // Assets need the token.
    assert_eq!(
        http(
            port,
            &format!("GET /asset/attachment/1 HTTP/1.1\r\nHost: {host}\r\n\r\n")
        )
        .0,
        403
    );
    assert_eq!(
        http(
            port,
            &format!("GET /asset/attachment/1?t={token} HTTP/1.1\r\nHost: {host}\r\n\r\n")
        )
        .0,
        404
    );
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn malformed_mail_is_written_and_imported() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("broken");
    let msg = run_ok(
        lalia()
            .args([
                "dev",
                "gen-malformed",
                "--damaged",
                "40",
                "--seed",
                "5",
                "--out",
            ])
            .arg(&out),
    );
    assert!(msg.starts_with("wrote "), "{msg}");
    let report = run_ok(
        lalia()
            .arg("--data-dir")
            .arg(dir.path().join("data"))
            .arg("import")
            .arg(out.join("maildir")),
    );
    let v: serde_json::Value = serde_json::from_str(&report).unwrap();
    let errors: u64 = v["errors"]
        .as_object()
        .unwrap()
        .values()
        .map(|n| n.as_u64().unwrap())
        .sum();
    assert_eq!(
        v["imported"].as_u64().unwrap() + v["already_present"].as_u64().unwrap() + errors,
        v["messages"].as_u64().unwrap()
    );
    assert!(v["messages"].as_u64().unwrap() > 40);
}
