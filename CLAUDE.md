# Lalia

Lalia is an email client for organizing, sorting and filtering mail, with a good address book. Rust core, Tauri 2 shell, TypeScript and React UI. Licence GPL-3.0-or-later.

## Start here

- [PLAN.md](PLAN.md) is the source of truth: architecture, data model, milestones and the status checklist in its last section.
- To resume work, read the status checklist and `git log`, then continue with the first unfinished milestone that is not marked as postponed by the owner.
- Tick the checklist in PLAN.md in the same commit that completes a milestone. If the plan has to change, change PLAN.md first, then the code.

## How to work

The owner wants the program built in one continuous run, verified by automated tests, not by asking them to test between steps.

- Keep going from milestone to milestone. Each milestone is done when the checks listed for it in PLAN.md pass.
- Stop and ask only for things the owner alone can do or decide: commands that need sudo, access to real mail accounts, registering OAuth2 client IDs, publishing releases, and anything destructive.
- Do not write OAuth2 code for Gmail or Microsoft until the owner asks for it. The design is in PLAN.md section 5, and the auth interface must keep room for it.

## Rules that must not be broken

**This repository is public.** Everything pushed is visible to anyone, at once.

- Commits use GitHub's no-reply address. Before the first commit of a session, check that `git config user.email` ends in `users.noreply.github.com`. Do not change the commit name or email.
- Copyright lines say `Copyright (C) 2026 Robert Emil Berge`. That name is the only personal information about the owner allowed in the repository: no email address or anything else in code, documentation, licence headers, package metadata, test fixtures or CI logs.
- Never send email to a real address. Sending is tested only against the test SMTP sink on localhost.
- Never connect to a real mail account. IMAP is tested only against the local Dovecot test server.
- The owner's local mail may be used for import testing, read-only. Never change, move or delete anything in it. Copies and indexes go in `.devdata/`, which is git-ignored. No real mail content, address or subject may reach the repository, CI, kept logs or the output of commands: report counts, timings and error categories only. If a real message breaks something, write a synthetic test case that reproduces the fault.
- Do not read or touch anything outside this project folder except that local mail. If its location is not known in the session, ask the owner.

## Architecture rules

- All logic lives in `crates/lalia-core`. The UI displays data and sends commands, nothing more.
- Every feature is reachable from the CLI and covered by tests before UI is built for it.
- The UI talks to the core only through the dispatch function in `crates/lalia-api`. TypeScript types are generated from the Rust types, never written by hand.
- The data-safety rules in PLAN.md section 4 apply to every code path: verify the local copy before deleting from the server, purge to trash, never modify import sources, dry run for every bulk action.
- Passwords and tokens go in the OS keyring, never in the database, logs or error messages.
- Every source file starts with `SPDX-License-Identifier: GPL-3.0-or-later` and the copyright line above. New dependencies must pass `cargo deny check`.

## Commits and CI

- Commit after every finished unit of work. Push after every milestone and whenever a CI result is needed.
- Build everything in the main session. Do not use subagents or workflows (the owner's instruction).
- The `check` workflow runs on every push. The `build` workflow (deb, rpm, AppImage, Windows, macOS, Android) is started by hand or by a version tag: run it at milestones, not on every push.
- The Arch package is built locally from `packaging/arch/PKGBUILD`.

## Commands

All checks that CI runs, in order:

```sh
scripts/check-headers.sh                              # licence header in every source file
node scripts/check-skins.mjs                          # every skin complete, and its text readable
cargo fmt --all --check
cargo clippy --all-targets --release -- -D warnings
cargo deny check                                      # dependency licences and advisories
LALIA_REQUIRE_DOVECOT=1 cargo test --release --workspace
git diff --exit-code app/src/generated               # generated TypeScript is committed
```

- Tests that need IMAP start their own Dovecot 2.4 as the current user on 127.0.0.1 (`crates/lalia-testkit/src/dovecot.rs`, config template `tests/dovecot/dovecot.conf.in`). Without `LALIA_REQUIRE_DOVECOT` they skip when Dovecot is missing.
- The keyring test needs a Secret Service and must not touch the real one: `scripts/with-test-keyring.sh cargo test --release -p lalia-app --test keyring` runs it against a private, empty GNOME Keyring (the `check` workflow does this too). Without the script the test skips.
- `cargo test` regenerates the TypeScript API types in `app/src/generated/`; commit them with the Rust change.
- Run the CLI: `cargo run --release -p lalia-cli -- --data-dir .devdata/dev status`. The data directory defaults to `$LALIA_DATA_DIR`, then the platform data directory.
- Fixtures: `lalia dev gen-mbox --count 10000 --out .devdata/fx.mbox --manifest .devdata/fx.json` (also `gen-maildir`, `gen-thunderbird`). Same seed, same bytes.
- Test servers by hand: `lalia dev dovecot --fill 1000` and `lalia dev smtp-sink`. Both listen on 127.0.0.1 only. New mail for the test Dovecot: `lalia dev imap-append mail.eml --port P --user U --password PW`.
- Checking mail: `lalia sync` checks every account, `lalia sync --due` only those whose automatic check is due. The report's `new_mail` is what the app announces.
- Watching the servers: `lalia watch` does what the app does while it is open (the checks that are due, IMAP IDLE on each Inbox, queued changes sent at once) and prints a line of JSON for each check, watcher report and change of a watcher's state. The code is `crates/lalia-core/src/watch.rs`; PLAN.md section 4 says what it must do.
- Another program at the test Dovecot: `lalia dev imap-flags SUBJECT --port P --user U --password PW [--add '\Seen'] [--remove ...]` sets flags as a phone would and prints the flags the mail has.
- Sorting mail: `lalia box`, `lalia rule` (the filters), `lalia tag` and `lalia people` (the address books); `--help` on each. `lalia search` and `lalia views run` take the "Show only" options `--location`, `--account`, `--person`, `--contact`, `--group` and `--tag`.
- Skins: a skin is a set of values in `app/src/skins.css` (colours, lines, corners, fonts), a name in `app/src/skins.ts` and in `Skin` in the core's settings. `styles.css` has no colours of its own; `node scripts/check-skins.mjs -v` prints the contrasts. `lalia settings set --skin NAME --html-mail skin|restyled|as-sent`. Playwright's `skins.spec.ts` takes pictures of every skin (`.devdata/e2e/shots/skin-*`): look at them after a change, and at the app itself, since WebKit draws menus and scrollbars in its own way.
- HTML mail in the skin's style is made by `crates/lalia-core/src/restyle.rs`; `lalia show ID --json --restyled` (or `--as-sent`) prints it.
- Writing to people: `lalia people suggest TEXT` (what the recipient fields offer), `recipients` (a selection as a list to paste), `parse`, `in-mail`, `group`, `query` and `account`; `lalia mailto LINK` shows the draft a mail link gives. The code is `crates/lalia-core/src/people.rs`.
- `lalia dev organize` gives a data directory of generated mail three accounts without servers, boxes, filters and tags. The bench and the Playwright tests of the left pane start from it.
- SQLite is built in, except in the Arch package and in the `check` workflow, which use the system's. To test with that one: `LIBSQLITE3_SYS_USE_PKG_CONFIG=1 CARGO_TARGET_DIR=target/system-sqlite cargo test --release --workspace`.
- Release tests are much faster than debug ones; use `--release`.
- Arch package: `(cd packaging/arch && makepkg -f)` builds the commit that is checked out, so commit first. Test it without installing: `packaging/smoke/arch-package.sh packaging/arch/lalia-*.pkg.tar.*`.
- Smoke test of a built app: `xvfb-run -a node packaging/smoke/webdriver-smoke.mjs target/release/lalia-app target/release/lalia`. It must never open a window on the desktop: the script refuses to run without `DISPLAY` and drops `WAYLAND_DISPLAY`. Side by side, give each run a display of its own (`xvfb-run -n 201`): with `-a` two can get the same one, and the first to end takes it away from the other.
- The `build` workflow: `gh workflow run build.yml --ref main`, then `gh run watch`.
