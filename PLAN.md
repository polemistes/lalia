# Lalia: build plan

Lalia is a desktop and mobile email client whose strength is organizing, sorting and filtering mail, with a good address book. This plan is written so that the whole program can be built in one continuous run, with automated checks instead of manual test points.

- Licence: GPL-3.0-or-later
- Repository: `github.com/polemistes/lalia` (public)
- Instructions for coding sessions: [CLAUDE.md](CLAUDE.md)
- Platforms: Linux (Arch, deb, rpm, AppImage), Windows, macOS, Android. Linux, Windows and macOS for both x86_64 and 64-bit ARM, Android for phones (arm64 and 32-bit arm). iOS may come later.

## 1. Principles that make the build efficient

1. **All logic lives in a Rust core library.** The UI only displays data and sends commands. Everything in the core can be tested automatically without a window on screen.
2. **A command-line tool exposes the whole core.** Every feature is exercised from the CLI and from tests before any UI exists for it.
3. **One command API, two transports.** The UI calls the core through a single dispatch function. In the app it goes over Tauri IPC; in development it goes over a localhost-only HTTP bridge (`lalia dev bridge`), so the UI can be driven and screenshotted in a headless browser. The bridge sits behind the CLI's `dev-bridge` feature: on for development and tests, off in packaged builds. It answers only on 127.0.0.1, checks the Host header and requires a per-run token that it puts into the page it serves, so other web pages cannot call it.
4. **Test data is generated.** A fixture generator produces mbox files, Maildir trees and a local IMAP mailbox with thousands of mails, attachments, duplicates, threads and odd encodings.
5. **IMAP is tested against a local Dovecot** running as a normal user on localhost. No real account is touched during the build.
6. **Contracts first, then module by module.** The database schema, the query language and the command API are fixed first. After that the core modules are independent and can be built one after another in any order. Everything is built in the main session, without subagents.
7. **Every milestone ends with passing tests, a git commit and a push.** Interrupted work is resumed from this file and the git log.
8. **Other platforms are built and tested on GitHub Actions.** Only the Arch package is built on the development machine.

## 2. Stack

| Part | Choice |
|---|---|
| Core | Rust, one library crate `lalia-core` |
| Storage | One `.eml` file per message, named by SHA-256, plus a SQLite index with FTS5 full-text search |
| Mail parsing and building | `mail-parser`, `mail-builder` |
| IMAP, SMTP | `async-imap` (chosen at the start of the build: mature, pluggable authenticators for XOAUTH2 and OAUTHBEARER); a small SMTP submission client of our own on the same TLS code (`lettre` was planned, but it cannot use our TLS setup, so a pinned certificate would not work for sending) |
| Import | Own streaming parsers for mbox (with Thunderbird status and tag headers) and Maildir (with Evolution's layout) |
| Thumbnails | `image` crate for pictures; PDF pages rendered in the UI with pdf.js |
| Showing HTML mail | `ammonia` sanitizes in the core; remote images are removed until allowed; the UI shows the result in a sandboxed frame with a content security policy |
| Passwords and tokens | OS keyring, never in the database or logs: `keyring-core` with the native stores on macOS and Windows, `secret-service` 6 (Secret Service over D-Bus) on Linux. The `keyring` 4 bundle is not used because its Linux store pulls in zbus 5 parts that RustSec marks as unmaintained |
| TLS | `rustls` with `ring` through `tokio-rustls`; trust roots from the OS plus `webpki-roots`; an account can pin a server certificate by SHA-256 for self-signed servers |
| App shell | Tauri 2 |
| Desktop notifications | `notify-rust`, called from the shell. Not Tauri's notification plugin: on Linux it pulls in the zbus 5 parts that RustSec marks as unmaintained, while `notify-rust` alone uses the zbus 6 the keyring code already has. Both use zbus with its own runtime (`notify-rust` with feature `z`, not `z-with-tokio`): the keyring library cannot work with zbus's `tokio` feature, and one crate turning it on turns it on for the whole app |
| UI | TypeScript, React, virtualized lists |
| Types across the boundary | TypeScript types generated from the Rust API types |
| UI tests | Playwright against the dev bridge |
| Licence check | `cargo-deny`, so every dependency is compatible with GPL-3.0-or-later |

Crate versions and maintenance status are checked at the start of the build, and a choice is replaced if it has gone stale. At the start (December 2026), async-imap pulls in `chrono` and `pin-utils`, which RustSec marks as unmaintained (not vulnerable); `deny.toml` allows these two notices with reasons, and they are checked again at every milestone.

## 3. Repository layout

```
crates/lalia-core/   store, index, query, categories, views, import, dedup,
                     attachments, sync, send, contacts, auth
crates/lalia-api/    command and result types, the dispatch function
crates/lalia-cli/    CLI over the API, dev HTTP bridge
crates/lalia-testkit/ fixture generator, Dovecot harness, test SMTP sink
                     (used by tests and by the CLI's dev commands)
app/src-tauri/       Tauri shell (thin)
app/src/             UI
tests/               end-to-end tests, Dovecot test config
packaging/           Arch PKGBUILD, package metadata
.github/workflows/   CI
```

## 4. Core model

**Message.** Identified by the SHA-256 of its raw bytes in canonical form: CRLF line endings, mbox escaping undone, and mbox-only status headers (`X-Mozilla-Status`, `X-Mozilla-Status2`, `X-Mozilla-Keys`, `Status`, `X-Status`) left out, so the same mail from mbox, Maildir or IMAP gets the same hash. A message known only from server headers has no hash until it is downloaded. Indexed fields: Message-ID, thread, date, addresses, subject, size, flags, body text, attachment summary.

**Location.** A message has zero or more server locations (account, folder, UID) and optionally a kept copy on this device. The UI shows one of three states: Server, This device, Both. A downloaded body that is only cache does not count as a kept copy. All queries work across locations, and `location:` can restrict them.

**Category.** A label; a message can have several. A category owns a list of rules. Each rule is a query. Membership comes from rules or from manual assignment, and a manual removal overrides a rule. Rules run on new mail and can be run on all existing mail. Each category has an inbox policy: show until read, always, or never.

**Inbox.** A view, not a folder: unread mail in categories with "until read", all mail in categories with "always", and mail in no category.

**Attachment.** Its own record: message, filename, type, size, content hash, thumbnail. The same file sent in many mails is recognized by hash.

**View.** Query + grouping + sort order within groups + layout (list, table, conversation, attachment grid; which header fields and columns are shown). The inbox, saved searches and the attachment browser are all views. Views target either messages or attachments.

**Contact.** Name, several addresses, notes, groups, vCard fields. Collected automatically from mail headers as suggestions, confirmed or edited by the user. Contacts and groups can be used in queries.

**Pending operations.** Changes to the server (flag, move, delete, upload) are queued, survive restarts and are replayed when online.

**Checking mail and notifications.** Each account says whether its mail is checked automatically, how often (in minutes), and whether new mail is announced. The core decides which accounts are due (`lalia sync --due`) and which new mail is worth announcing: mail not known before, unread, not sent by the user, in a folder that has been synced before (so the first sync of an account is quiet), and not in sent, drafts, trash or junk. A rule can turn the announcement off for the mail it matches. Checks of one data directory never run at the same time. The app asks for the due checks while it is open, and once at start for every account that is checked automatically; it shows the result as a desktop notification, or as a notice in the window where there is none (Android, the development bridge).

**Identifiers.** Categories, rules, views and contacts have UUIDs from the start, so they can be synced between devices in M6.

### Query language

One language for search, rules, views and bulk actions:

```
from:anna@example.org category:family has:attachment
(list:rust-users OR domain:rust-lang.org) -is:read
larger:5M before:2020-01-01 location:server
attachment:type:pdf attachment:larger:1M group:year sort:attachment-size-desc
contact-group:customers duplicate:yes
```

The parser produces a syntax tree that compiles to SQL. The UI has a visual builder that reads and writes the same text.

### Data-safety rules

- A message is removed from the server only after the local copy is written, synced to disk and its hash verified.
- Purge moves mail to a trash with a retention period. Server deletions are previewed (count and size) before they are queued.
- Import never modifies its source files.
- Every bulk action and rule can be run as a dry run.
- HTML mail is sanitized and shown in a sandboxed frame with scripts off and remote content blocked until allowed.

## 5. Login and authentication

Login is pluggable from the start. Each account has an auth method behind one interface that yields credentials for IMAP and SMTP.

**Built now:** password and app-password login (PLAIN and LOGIN over TLS), with the secret in the OS keyring.

**Designed now, coded later (M7):** OAuth2 for Gmail and Microsoft.

- The auth interface already has a "token" variant, and the IMAP and SMTP layers accept it (XOAUTH2 and OAUTHBEARER), so adding OAuth2 touches no sync code.
- Flow: system browser, loopback redirect, PKCE. Refresh tokens go in the keyring; access tokens are refreshed before expiry.
- Provider presets (endpoints, scopes, server names) are data, not code. The account wizard lists presets; Gmail and Microsoft show as "coming later" until M7.
- Client IDs are supplied at build time and are never committed. The project owner registers them with Google and Microsoft. Google's verification for publicly distributed mail apps is a separate, possibly paid, process to plan for before public release.

## 6. Repository, commits and CI

- Commits use the GitHub no-reply address as author email. No personal email address appears in commits, code, documentation or package metadata.
- Commit after every completed unit of work; push after every milestone and whenever a CI result is needed, so nothing is lost if a session is interrupted.
- CI has two workflows:
  - **check**: formatting, lints, licence check, core tests, the UI scenarios (Playwright) and the 200,000-message scale check, on Linux. Runs on push.
  - **build**: packages for deb, rpm, AppImage, Windows, macOS and Android, with tests on each platform and an Android emulator smoke test. The desktop packages are built for x86_64 and for 64-bit ARM, each on a GitHub machine of that kind, so nothing is cross-compiled. Runs on manual trigger and on version tags.
- The repository is public, so CI minutes are not limited. The **build** workflow is still run at milestones and not on every push, because a full run on all platforms is slow.
- Because the repository is public, everything pushed is visible at once. Copyright lines say `Copyright (C) 2026 Robert Emil Berge`.
- The Arch package is built locally with `makepkg` from `packaging/arch/PKGBUILD`, for the machine it is built on: x86_64 on Arch Linux, aarch64 on Arch Linux ARM.

## 7. Testing on real mail

The owner has given permission to test on the local mail on the development machine, read-only. Where it is and how large it is are recorded outside the repository.

Rules:

- The mail stores are opened read-only. Nothing in them is changed, moved or deleted.
- Imported copies, indexes and thumbnails go in `.devdata/` in the project, which is git-ignored.
- No real mail content, address or subject goes into the repository, CI, test fixtures, screenshots that are committed, logs that are kept, or the output of test commands. Real-mail runs report counts, timings and error categories only.
- A store that fits comfortably on disk is imported in full. A large store is first parsed in a check-only pass that stores nothing, then a bounded sample is imported.
- Any message that breaks the parser is reduced to a synthetic test case that reproduces the fault without the original content.

## 8. Milestones

Each one is done when its automated checks pass. Progress is recorded in the checklist in section 10.

The owner's fifteen workflows, which the milestone checks refer to by number:

1. Filter new mail: make a filter from any mail in a couple of clicks and put matching mail in one or more categories.
2. Add a feature of a mail (sender, domain, list, subject, ...) to an existing category.
3. Choose which mail shows in the inbox until it is read, and after that only in its categories.
4. Move mail between the server and this device in an intuitive way.
5. See clearly which mail is only on this device and which is still on the server; organizing and sorting work on both, separately or together.
6. Import mail from other programs (mbox from Thunderbird first, Maildir from Evolution).
7. Organize large amounts of old and new mail.
8. Detect duplicates.
9. Sort, archive or purge by different criteria.
10. Different views, setups and searches, and searches saved as views.
11. Views such as all mail grouped by year, sorted by attachment size within each year.
12. Sort by attachments: a thumbnail browser and a document and image viewer, sorted in different ways, not only by the mail they came in.
13. Use the sorting and filtering of attachments to organize mail.
14. Flexible display: layout and which header information is shown.
15. Easy switching between display modes.

**M0. Foundation.** Workspace, licence headers, schema with migrations, API types, dispatch, CLI skeleton, fixture generator, Dovecot test harness (Dovecot 2.4 configuration syntax), test SMTP sink inside the test harness, **check** workflow.
Check: `cargo test` green locally and in CI; generator produces a 10,000-mail mbox and fills the test IMAP server.

**M1. Core modules** (independent of each other after M0):

| Module | Covers workflow | Check |
|---|---|---|
| Store and import (mbox, Maildir) | 6, 7 | Import of the 10,000-mail fixture is complete, repeatable and adds nothing on a second run; Thunderbird read status and tags are kept |
| Duplicate detection | 8 | Finds all planted duplicates at three levels: identical bytes, same Message-ID, same sender/date/body |
| Query engine and views | 9, 10, 11 | Parser round-trip tests; result sets match a slow reference implementation |
| Categories and rules | 1, 2, 3 | Rule from a message's features, retroactive run, manual override, inbox policy |
| Attachments | 11, 12, 13 | Extraction, hashes, thumbnails, attachment-targeted views |
| Contacts | address book | Harvesting, merge, groups, vCard import and export round-trip |
| IMAP sync and locations | 4, 5 | Two-way sync against Dovecot, move to device and back, offline queue replay, interrupted-transfer recovery |
| Send | compose, reply, forward | Message built and delivered to the test SMTP sink |
| Bulk actions | 9 | Dry run, execute, undo from trash |

Then the real-mail pass from section 7.

**M2. Desktop UI.** Account setup, import wizard, category sidebar, message list, reader, "filter from this mail" dialog, view builder and switcher, layout editor, attachment browser and viewer, address book, compose, bulk action preview, location indicators and move actions, keyboard shortcuts.
Check: Playwright scenarios for each of the 15 workflows, with screenshots reviewed.

**M3. Scale and robustness.** 200,000-mail fixture: import time, query time, list scrolling, memory. Malformed-mail corpus must not crash the parser or importer.
Check, on the 200,000-mail fixture with a release build (`cargo test --release -p lalia-cli --test scale -- --ignored`, also run by the **check** workflow):
- Import takes under 4 minutes and under 300 MB of memory; a second import adds nothing.
- Every case of `lalia dev bench` (lists, views, searches, conversations, attachment views, opening a message) takes under 300 ms, and duplicate detection under 3 s. CI allows three times as long, because its machines vary.
- In the UI (Playwright), the first rows show within 2 s, the list scrolls to the last message, conversations open, and the page uses under 300 MB of JavaScript memory.
- Malformed mail: `lalia dev gen-malformed` writes mail broken in known ways (truncated messages and headers, broken MIME boundaries and encodings, deep nesting, huge header lines, NUL bytes, unknown charsets, bad dates, broken pictures and PDFs), and a seeded test damages fixture mail at random. Import, the reader, attachment extraction and thumbnails get through all of it without a crash, and every message is either imported or counted as an error.

**M4. Linux packages.** Arch package built locally; deb, rpm and AppImage built by the **build** workflow. Check: the built app starts and passes a smoke test through WebDriver, locally and in CI.
- Every package installs the desktop app as `lalia-app` and the command line as `lalia`, the latter built without the development bridge. They share one desktop file, `packaging/linux/lalia.desktop`.
- The smoke test is `packaging/smoke/webdriver-smoke.mjs`: it imports 50 generated messages with the packaged command line, starts the packaged app under WebKitWebDriver on a virtual display, and checks the window title, the sidebar, the message count and that a message opens.
- Arch: `makepkg` in `packaging/arch` builds the checked-out commit (from `git archive`, so nothing uncommitted or ignored gets in) and keeps the build machine's paths out of the binaries. The same PKGBUILD gives an x86_64 package on Arch Linux and an aarch64 package on Arch Linux ARM. `packaging/smoke/arch-package.sh` runs the smoke test on the package file without installing it.
- deb, rpm and AppImage are built on Ubuntu 22.04, the oldest system GitHub offers, so that they also run on older systems. The deb is then installed and tested on Ubuntu 22.04, 24.04 and 26.04, the rpm on the current Fedora, and the AppImage on Ubuntu 22.04 and 26.04.
- All of that is done for x86_64 and for 64-bit ARM (arm64 in deb names, aarch64 in rpm and AppImage names), on GitHub's machines of each kind (`ubuntu-22.04` and `ubuntu-22.04-arm`, and so on). The core tests run on both when the packages are built.
- Tauri's bundler puts its own small GStreamer plugin (`libgsttauriasset.so`, Apache-2.0, downloaded as a binary from the Tauri project) into the deb and rpm. Lalia does not use it and Tauri has no switch for it. The Arch package does not contain it.

**M5. Windows and macOS.** Built and tested by the **build** workflow, Windows for x86_64 and for ARM (`windows-11-arm`), macOS for Apple silicon and for Intel. Check: core tests and an app start-up smoke test pass on all four.

**M6. Android.** Phone layouts on the same UI code; APK built by the **build** workflow with an emulator smoke test. Sync of categories, rules, views and contacts between devices through a dedicated folder on the user's own IMAP account, tested between two local instances against Dovecot.

How the Android app is made and tested:
- The same UI, with a phone layout below 720 px: one pane at a time, the sidebar as a drawer, the reader over the list, dialogs over the whole screen (Playwright, `app/tests/phone.spec.ts`).
- The Tauri shell is also a library (`lalia_app_lib`) with a mobile entry point. On Android the data lives in the app's own storage and passwords in the Android Keystore (`android-native-keyring-store`, through keyring-core as on macOS and Windows). The Android activity is our own (`packaging/android/MainActivity.kt`, copied over the generated one): it keeps the page clear of the system bars, a display cutout and the on-screen keyboard.
- The **build** workflow generates the Android project with `tauri android init`, starts a debug APK on an emulator and runs `packaging/smoke/android-smoke.sh`: a first start on empty data, then the app's self-check on 50 imported messages (asked for by a request file in its storage, since an Android app gets no environment), including storing a password in the keystore and removing it. A release APK for phones (arm64 and 32-bit arm) is built unsigned and signed on the owner's machine with `packaging/android/sign-apk.sh`, using the release key in `signing/` (git-ignored, never committed or uploaded; every update must be signed with the same key).

How the sync between devices works (`device_sync` in the core, `lalia device-sync` on the command line):
- The user turns it on for one account. That account gets a folder named `Lalia-Settings` (under `INBOX` where the server wants folders there). Mail sync never reads this folder as mail, and it is not shown as a mail folder.
- The folder holds one message per part: `organizing` (categories, rules, views) and `contacts` (contacts and groups). A message carries the whole state of its part as JSON: every item with its id, its content and the time it was last changed, and a marker for every deleted item.
- A device keeps a copy of what it last agreed with the folder. At sync it compares its tables with that copy to find what changed or was deleted here, reads the messages in the folder, and joins all of it item by item: the newest change wins, and a change at the same second is settled by comparing content, so every device reaches the same result whatever order they sync in. Deletions are changes like any other.
- After the join: two categories, or two contact groups, with the same name become one (the one with the smaller id stays, and rules and members move to it); rules of a deleted category go with it. If the result differs from what the folder holds, or the folder holds more than one message for a part (two devices wrote at once), the device writes one new message and then removes the old ones.
- Built-in views are matched by what they are (inbox, attachments, ...) and not by id. Accounts, passwords and mail are not part of this; neither is which mail was put in a category by hand.
- When rules or categories arrive from another device, the rules are run on the mail that is already here.
- It runs at the end of the mail sync of that account. A failure is reported and does not stop mail sync. A message written by a newer format than this program knows is left alone.

**M7. OAuth2 for Gmail and Microsoft.** Not part of this build. Design in section 5.

## 9. What the build cannot verify

- Windows, macOS and Android are tested in CI only; nobody has used them by hand.
- Real providers are not touched. The owner tests against real accounts when the program is ready.
- Gmail and Microsoft accounts cannot be used until M7.

## 10. Status

Ready at the start of the build:

- Rust 1.100, Node 26, pnpm 12, Tauri's Linux libraries and Dovecot 2.4.5 are installed.
- The GitHub repository exists and push access works.
- Permissions for cargo, pnpm, git, gh, dovecot and doveadm are set in `.claude/settings.local.json`.

Checklist:

- [x] M0 Foundation
- [x] M1 Core modules
- [x] M1 Real-mail pass
- [x] M2 Desktop UI
- [x] M3 Scale and robustness
- [x] M4 Linux packages
- [x] M5 Windows and macOS
- [x] M6 Android
- [x] After the owner's first test (Arch package): every pane resizable, senders bold and unread mail grey in the list, plain Write and filter buttons, the More menu under its button, "Check mail", automatic checks and notifications per account, notifications off per rule
- [x] 64-bit ARM: the Arch package built and smoke-tested on Arch Linux ARM; deb, rpm, AppImage and the Windows installer for ARM built and tested by the **build** workflow
- [x] After the owner's first test on ARM: "Check mail" in the app never came back, because the notification library had switched zbus to its `tokio` feature, with which the keyring library cannot work. Fixed, with a test of the app's keyring calls against a GNOME Keyring made for the test (`scripts/with-test-keyring.sh`, run by the **check** workflow)
