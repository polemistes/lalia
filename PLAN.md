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
| Storage | One `.eml` file per message, named by SHA-256, plus a SQLite index with FTS5 full-text search. SQLite is built in, except in the Arch package, which uses the system's (M4) |
| Mail parsing and building | `mail-parser`, `mail-builder` |
| IMAP, SMTP | `async-imap` (chosen at the start of the build: mature, pluggable authenticators for XOAUTH2 and OAUTHBEARER); a small SMTP submission client of our own on the same TLS code (`lettre` was planned, but it cannot use our TLS setup, so a pinned certificate would not work for sending) |
| Import | Own streaming parsers for mbox (with Thunderbird status and tag headers) and Maildir (with Evolution's layout) |
| Thumbnails | `image` crate for pictures; PDF pages rendered in the UI with pdf.js |
| Showing HTML mail | `ammonia` sanitizes in the core; remote images are removed until allowed; the UI shows the result in a sandboxed frame with a content security policy |
| Passwords and tokens | OS keyring, never in the database or logs: `keyring-core` with the native stores on macOS and Windows, `secret-service` 6 (Secret Service over D-Bus) on Linux. The `keyring` 4 bundle is not used because its Linux store pulls in zbus 5 parts that RustSec marks as unmaintained |
| TLS | `rustls` with `ring` through `tokio-rustls`; on Linux the trust roots are the system's list and nothing else, so that a certificate authority the distribution removes is no longer trusted here either; on Windows, macOS and Android `webpki-roots` (Mozilla's list) is built in as well; an account can pin a server certificate by SHA-256 for self-signed servers |
| App shell | Tauri 2 |
| Desktop notifications | `notify-rust`, called from the shell. Not Tauri's notification plugin: on Linux it pulls in the zbus 5 parts that RustSec marks as unmaintained, while `notify-rust` alone uses the zbus 6 the keyring code already has. Both use zbus with its own runtime (`notify-rust` with feature `z`, not `z-with-tokio`): the keyring library cannot work with zbus's `tokio` feature, and one crate turning it on turns it on for the whole app |
| UI | TypeScript, React, virtualized lists |
| Types across the boundary | TypeScript types generated from the Rust API types |
| UI tests | Playwright against the dev bridge |
| Licence check | `cargo-deny`, so every dependency is compatible with GPL-3.0-or-later |

Crate versions and maintenance status are checked at the start of the build, and a choice is replaced if it has gone stale. At the start (December 2026), async-imap pulls in `chrono` and `pin-utils`, which RustSec marks as unmaintained (not vulnerable); `deny.toml` allows these two notices with reasons, and they are checked again at every milestone.

## 3. Repository layout

```
crates/lalia-core/   store, index, query, boxes, views, import, dedup,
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

**Location.** A message has zero or more server locations (account, folder, UID) and optionally a kept copy on this device. The UI shows one of three states: Server, This device, Both. A downloaded body that is only cache does not count as a kept copy. All queries work across locations, and `location:` can restrict them. Lalia never puts mail in both places on purpose: mail lives on the server or on this device. "Both" exists to find mail that is in both places anyway, for example after importing backup files whose mail is also on a server, or after connecting a server that holds mail imported earlier from a backup.

**Account of a message.** A message belongs to every account it has been found on, and keeps belonging to it after it is moved to this device. Mail imported from files that no account has seen belongs to no account ("Imported"). Filtering by account uses this and never looks at the location: account says whose mail it is, location says where it is.

**Own mail.** Mail whose sender is one of the user's own addresses: the addresses of the accounts and those listed in Settings.

**Box.** A place received mail is sorted into. A message is in at most one box. Moving a message by hand, into a box or back to the Inbox, overrides the filters: they never move that message again. A box can keep its mail in the Inbox until it is read ("Stay in the Inbox until read", off by default). A box says whether new mail that goes into it is announced ("Notify about new mail", on by default, off for Junk). Own mail is sorted too: a filter can match it (`to:board@example.org`), and when no filter puts it in a box, a message goes to the box of the message it replies to, so a box holds both sides of a conversation. The built-in box **Junk** cannot be deleted and holds mail in a server junk folder or imported from a folder named Junk or Spam (its built-in filter, first in the list, is `role:junk`). Boxes have an order, for display only.

**Filter.** A rule for new mail (called a rule in the code, a filter in the UI): a query, and what to do with the mail it matches: put it in a box, add tags, or both. Filters are one ordered list. For new mail, the first enabled filter in the list that matches and names a box picks the box; every enabled filter that matches adds its tags. Running the filters on existing mail adds tags and places mail that is in no box and was never placed by hand; it never moves mail from one box to another. A dry run counts per box and per tag, including how many server copies would change.

**Tag.** A mark on a message; a message can have any number of tags, and a tag never moves mail. A tag has a name, a colour, an order and an IMAP keyword. Tags are set by hand, by bulk actions (dry run, undo) and by filters. A tag removed from a message by hand, here or in another program, is not put back by filters. Tags show as coloured marks in the message list and the reader. Selecting tags in the left pane narrows what is shown, as people do.

Tags are written to the server, so they follow the mail to other devices and other programs:
- A tag's keyword is fixed when the tag is made, in the form Thunderbird uses: the name in lower case, characters not allowed in an IMAP keyword replaced by `_`, and other than ASCII letters written in IMAP's modified UTF-7. Renaming a tag does not change its keyword. Thunderbird's five labels `$label1` to `$label5` are the tags Important, Work, Personal, To Do and Later; Lalia makes such a tag the first time it sees the keyword.
- Setting or removing a tag on mail with server copies queues a flag change for its keyword on every copy (the same queue as read and flagged, grouped into UID sets per folder, so thousands of messages are a few commands). Mail uploaded to a server gets its tags' keywords in the upload. Mail moved to this device keeps its tags here.
- When sync sees a keyword added to or removed from a server copy, by another program or another device, the tag follows, unless a change of the same tag on the same message is still queued here: then the local change wins, as for read and flagged.
- Deleting a tag removes its keyword from all server copies (shown as a count first).
- A folder whose server does not accept new keywords (no `\*` in PERMANENTFLAGS) keeps the tags of its mail on this device only, and the account shows that once.
- Keywords found in mail that are not tags and are not the system ones (`$Forwarded`, `$MDNSent`, `Junk`, `NonJunk`, `$Junk`, `$NotJunk`, `$Phishing` and the like) are listed in the Tags section, and each can be made into a tag with one click.
- Which tags exist is synced between devices; which mail has which tag travels through the server keywords. Mail only on this device keeps its tags here.

Searching for keywords directly, tags or not, is `keyword:`.

**Inbox.** A view, not a folder: all mail from every source that is not own mail, not a draft and in no box, plus unread mail in boxes that keep their mail in the Inbox until read. Own mail that has one of the user's own addresses among its recipients (To, Cc or Bcc) is in the Inbox as well as in Sent. Views are queries, so such a message is stored once and simply matches both. The Inbox can be very long for someone with much old mail; it is read from the top, newest first.

**Sent.** A view: own mail that is not a draft, and mail in a server folder whose role is sent. It shows all of it, whatever box it is in. **All mail** shows everything, own mail included.

**Attachment.** Its own record: message, filename, type, size, content hash, thumbnail. The same file sent in many mails is recognized by hash.

**View.** Query + grouping + sort order within groups + layout (list, table, conversation, attachment grid; which header fields and columns are shown). The inbox, saved searches and the attachment browser are all views. Views target either messages or attachments.

**Contact.** Name, several addresses, notes, groups, vCard fields. Collected automatically from mail headers as suggestions, confirmed or edited by the user. Contacts and groups can be used in queries.

**Address books.** Two: the personal one (the contacts above) and the collected one, made by the program from the senders and recipients of all mail, without the user's own addresses. Both can be sorted by name or by the most recent mail. An address in the collected book can be added to the personal one, or hidden; hidden addresses can be shown again. The collected book can be filtered by criteria: text, domain, automatic senders (no-reply and the like), addresses the user never wrote to, addresses seen in fewer than N mails, and addresses not seen since a date. Everything the filter shows can be hidden, or shown again, in one bulk action with a dry run that gives the count first. An address that is already in the personal book is marked in the collected one. Selecting people in them, groups included, is for doing something with them: write to them, copy or drag their addresses, show only their mail, make a filter, add them to a group (M11).

**Recipients.** While a recipient is typed, both address books, the groups and the user's own addresses are searched together.
- *What matches:* every word typed must be found in the name or the address. Matches at the start of a word come before those inside one.
- *Order:* after that, people the user has written to come first, those written to often and recently before the others, then the other contacts, then the rest of the collected addresses by their newest mail.
- *Left out:* hidden addresses and automatic senders, unless they are contacts.
- *Several addresses:* a contact is written to at the preferred address, the first one, unless another is chosen.
- *Many who see each other:* before a message is sent that shows more than ten people each other's addresses, the user is asked whether to move them to Bcc. A reply asks only when people have been added to those who were there.

**Scope ("Show only").** Location, accounts, people and tags narrow whatever is shown: the Inbox, a box, Sent, All mail or a saved view. Location is one of Anywhere, Only on the server, Only on this device, Both. Accounts are a set (all of them by default, "Imported" included). People are a set of addresses, personal contacts and groups; mail matches when it is from or to any of them. Tags are a set too; mail matches when it has any of them. The core turns the scope into a query and runs it with the view; the UI only sends what is ticked. In the UI this is called "Show only", because "filter" is the word for rules.

**Pending operations.** Changes to the server (flag, move, delete, upload) are queued, survive restarts and are replayed when online.

**Checking mail and notifications.** Each account says whether its mail is checked automatically, how often (in minutes), and whether new mail is announced. The core decides which accounts are due (`lalia sync --due`) and which new mail is worth announcing: mail not known before, unread, not sent by the user, in a folder that has been synced before (so the first sync of an account is quiet), not in sent, drafts, trash or junk, and not put in the Junk box. A box can turn the announcement off for the mail that goes into it. Checks of one data directory never run at the same time. The app asks for the due checks while it is open, and once at start for every account that is checked automatically; it shows the result as a desktop notification, or as a notice in the window where there is none (Android, the development bridge).

**Watching the servers.** Checks at intervals are not enough: new mail should show when it arrives, and mail read here must not be announced as new by the phone a minute later. So while the app is open, the core keeps watch over every account with an IMAP server, one task per account (`lalia watch` from the command line).

- *New mail at once.* For an account that is checked automatically, on a server with IDLE, the watcher holds one connection in IDLE on the Inbox. When the server reports a change there, it syncs the Inbox alone and reports the result as a check does, new mail to announce included. If mail left the Inbox, or mail known from another folder came into it, a full check follows at once: mail that another program moved is found where it is now and is never taken for deleted. IDLE is started again after 4 minutes without a word from the server, at least every 25 minutes, and right away when the clock shows that the machine has slept. A lost connection is opened again after a wait that grows from 5 seconds to 5 minutes, and the Inbox is then synced whatever it looks like, since flags may have changed with nobody watching. The checks at intervals go on as before: they cover the other folders, and the servers without IDLE.
- *Changes sent at once.* A change put in the queue wakes the watcher of its account. Flag changes (read, flagged, answered, tags) are sent right away, also for an account that is not checked automatically; for that one the connection is opened for the purpose and closed again. Moves, deletions and uploads start a full check at once, for accounts that are checked automatically. So mail read here is read on the phone within a second or two, and mail read there is read here.
- The watcher takes its turn with the checks: no two syncs of a data directory run at once. It never tells the user about a failure; the check at intervals does that.
- A sync counts a flag update only when the message changed here. Sending a read mark is then not followed by a report of changes, which would make the UI load its lists again and take the mail being read out of a list of unread mail.
- The UI gets the watcher's reports by asking for the news after the last it has seen (`watch`, which waits up to 25 seconds for something to happen and can be asked by several at once without any of them missing a report), and treats them as the result of a check.

Check, against Dovecot and without any call to sync (`crates/lalia-core/tests/watch.rs`, `watch_from_cli`, and in the UI the two tests of checking mail and of read marks in `layout-and-checks.spec.ts`): mail appended by another client is here and announced within seconds; mail marked read here has `\Seen` on the server within seconds, and the report of it counts no flag update; mail marked read by another client is read here; mail another client moved out of the Inbox is in its new folder and not in the trash; a watcher whose connection is cut opens a new one and brings in what came, and what was read elsewhere, meanwhile; an account that is not checked automatically holds no connection but still sends its read marks; an account added while the watch runs is watched, a deleted one is let go; stopping the watch closes every connection.

**Identifiers.** Boxes, filters, tags, views and contacts have UUIDs from the start, so they can be synced between devices in M6.

### Query language

One language for search, rules, views and bulk actions:

```
from:anna@example.org box:family has:attachment
(list:rust-users OR domain:rust-lang.org) -is:read
larger:5M before:2020-01-01 location:server
attachment:type:pdf attachment:larger:1M group:year sort:attachment-size-desc
contact-group:customers duplicate:yes
```

The parser produces a syntax tree that compiles to SQL. The UI has a visual builder that reads and writes the same text.

Fields for boxes and the built-in views (from M8):
- `box:NAME` and `box:none`. There is no `category:` any more.
- `tag:NAME`, `tag:none` and `has:tag`: Lalia's tags.
- `keyword:NAME`: IMAP keywords stored on the server by other programs, such as Thunderbird's `$label1`. This was `tag:` before M8; `tag:` now means Lalia's tags only.
- `in:inbox`, `in:sent`, `in:drafts` and `in:trash`, each meaning the view of that name as defined above.
- `is:mine`: own mail.
- `role:inbox|sent|drafts|trash|junk|archive`: mail in a server folder with that role, or imported from a folder of that name (Junk also matches Spam).
- `account:none`: mail that belongs to no account.
- `id:` with one message id or several (`id:3,5,8`): the messages selected in the list.

A rule may not use `box:`, `has:box` or `in:` (except `in:all`), because those depend on rules themselves. It may use `role:` and `is:mine`.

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

1. Filter new mail: make a filter from any mail in a couple of clicks and put matching mail in a box, tag it, or both.
2. Add a feature of a mail (sender, domain, list, subject, ...) to an existing box.
3. Choose which mail shows in the inbox until it is read, and after that only in its box.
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
| Boxes, filters and tags | 1, 2, 3 | Filter from a message's features, retroactive run, placing by hand, staying in the Inbox until read |
| Attachments | 11, 12, 13 | Extraction, hashes, thumbnails, attachment-targeted views |
| Contacts | address book | Harvesting, merge, groups, vCard import and export round-trip |
| IMAP sync and locations | 4, 5 | Two-way sync against Dovecot, move to device and back, offline queue replay, interrupted-transfer recovery |
| Send | compose, reply, forward | Message built and delivered to the test SMTP sink |
| Bulk actions | 9 | Dry run, execute, undo from trash |

Then the real-mail pass from section 7.

**M2. Desktop UI.** Account setup, import wizard, sidebar of boxes, message list, reader, "filter from this mail" dialog, view builder and switcher, layout editor, attachment browser and viewer, address book, compose, bulk action preview, location indicators and move actions, keyboard shortcuts.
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
- Libraries come from the distribution where it has them: GTK, WebKitGTK and what belongs to them are requirements of every package except the AppImage, which carries its own so that it runs anywhere. Every package but the AppImage requires `ca-certificates` too. Rust libraries are compiled in, as in the distributions' own packages.
- SQLite is a requirement of the Arch package (`LIBSQLITE3_SYS_USE_PKG_CONFIG=1` in the PKGBUILD). It stays built in in the deb and rpm: the database code needs 3.45.3, and one deb serves Ubuntu releases that have 3.37 and 3.45.1. So both kinds are tested: the **check** workflow runs everything against Arch's SQLite, the **build** workflow runs the core tests against the built-in one.
- Tauri's bundler puts its own small GStreamer plugin (`libgsttauriasset.so`, downloaded as a binary from the Tauri project) into the deb and rpm. Lalia does not use it and Tauri has no switch for it, so `packaging/linux/remove-gstreamer-plugin.sh` builds the two packages again without it, and fails if anything else in them would change. The Arch package and the AppImage never had it.

**M5. Windows and macOS.** Built and tested by the **build** workflow, Windows for x86_64 and for ARM (`windows-11-arm`), macOS for Apple silicon and for Intel. Check: core tests and an app start-up smoke test pass on all four.

**M6. Android.** Phone layouts on the same UI code; APK built by the **build** workflow with an emulator smoke test. Sync of boxes, rules, views and contacts between devices through a dedicated folder on the user's own IMAP account, tested between two local instances against Dovecot.

How the Android app is made and tested:
- The same UI, with a phone layout below 720 px: one pane at a time, the sidebar as a drawer, the reader over the list, dialogs over the whole screen (Playwright, `app/tests/phone.spec.ts`).
- The Tauri shell is also a library (`lalia_app_lib`) with a mobile entry point. On Android the data lives in the app's own storage and passwords in the Android Keystore (`android-native-keyring-store`, through keyring-core as on macOS and Windows). The Android activity is our own (`packaging/android/MainActivity.kt`, copied over the generated one): it keeps the page clear of the system bars, a display cutout and the on-screen keyboard.
- The **build** workflow generates the Android project with `tauri android init`, starts a debug APK on an emulator and runs `packaging/smoke/android-smoke.sh`: a first start on empty data, then the app's self-check on 50 imported messages (asked for by a request file in its storage, since an Android app gets no environment), including storing a password in the keystore and removing it. A release APK for phones (arm64 and 32-bit arm) is built unsigned and signed on the owner's machine with `packaging/android/sign-apk.sh`, using the release key in `signing/` (git-ignored, never committed or uploaded; every update must be signed with the same key).

How the sync between devices works (`device_sync` in the core, `lalia device-sync` on the command line):
- The user turns it on for one account. That account gets a folder named `Lalia-Settings` (under `INBOX` where the server wants folders there). Mail sync never reads this folder as mail, and it is not shown as a mail folder.
- The folder holds one message per part: `organizing` (boxes, rules, views) and `contacts` (contacts and groups). A message carries the whole state of its part as JSON: every item with its id, its content and the time it was last changed, and a marker for every deleted item.
- A device keeps a copy of what it last agreed with the folder. At sync it compares its tables with that copy to find what changed or was deleted here, reads the messages in the folder, and joins all of it item by item: the newest change wins, and a change at the same second is settled by comparing content, so every device reaches the same result whatever order they sync in. Deletions are changes like any other.
- After the join: two boxes, or two contact groups, with the same name become one (the one with the smaller id stays, and rules and members move to it); filters of a deleted box lose their box, and a filter left with neither box nor tags goes too. Tags join in the same way by name; the tag with the smaller id stays, and its keyword is kept. If the result differs from what the folder holds, or the folder holds more than one message for a part (two devices wrote at once), the device writes one new message and then removes the old ones.
- Built-in views are matched by what they are (inbox, attachments, ...) and not by id. Accounts, passwords and mail are not part of this; neither is which mail was put in a box.
- When filters, boxes or tags arrive from another device, the filters are run on the mail that is already here.
- It runs at the end of the mail sync of that account. A failure is reported and does not stop mail sync. A message written by a newer format than this program knows is left alone.

**M7. OAuth2 for Gmail and Microsoft.** Not part of this build. Design in section 5.

**M8. The left pane.** After the owner's first look at the UI. The model is in section 4 (Box, Inbox, Sent, Account of a message, Own mail, Address books, Filters). Work in this order, core and command line first, each step committed with its tests.

1. *Boxes and filters in the core.* Categories go entirely: `categories.rs` becomes `boxes.rs`, and nothing about categories is kept or converted (nobody has used the program yet). Migration `0008` drops the category tables and creates:
   - Boxes: id, name, colour, order, `stay_until_read`, `notify`.
   - Box membership: at most one row per message (`message_id` is the key), with its source (filter or hand) and filter.
   - Placing by hand recorded per message, so filters leave that message's box alone afterwards, both "into a box by hand" and "back to the Inbox by hand".
   - Rules (filters): one ordered list, each with a query, an optional box, a set of tags (a table of rule and tag), and enabled. A rule needs a box or at least one tag. The `notify` column of rules goes; the announcement in `sync.rs` asks the box the new mail went into.
   - The built-in Junk box, with its built-in rule `role:junk` first in the list.
   - Rules and saved views that use `category:` are deleted, so none is left that no longer parses.

   New mail: the first matching enabled rule with a box picks the box; if none, the box of the replied-to message (In-Reply-To, then References). Every matching rule adds its tags, except tags removed by hand from that message. A run on existing mail does the same for unplaced mail and adds tags to all matching mail; its dry run counts per box and per tag. Bulk actions `assign`/`unassign` become `move-to-box` and `to-inbox`, still undoable. "Filter from this mail" (`suggest_rules`) gives queries; the rule made from one names a box, tags, or both. `order_rules` sets the order of the whole list. The type `Box` must not shadow Rust's `Box`: call it `MailBox` (`MailBoxInput` and so on) in Rust and TypeScript.
2. *Queries.* The new fields of section 4: `box:`, `in:inbox`, `in:sent`, `in:drafts`, `is:mine`, `role:`, `account:none`, `tag:` and `keyword:` (`Field::Tag` in `query/ast.rs` becomes `Field::Keyword`, and a new `Field::Tag` is Lalia's tags). The Inbox SQL (`INBOX_SQL` in `query/compile.rs`) follows the new definition. Own addresses come from `own_addresses()`, which the compiler needs at compile time. Own mail is in the Inbox when any of its To, Cc or Bcc addresses is an own address. Built-in views (`BUILTIN` in `views.rs`):
   - Inbox `in:inbox`
   - Unread `is:unread -is:mine -box:junk`
   - Sent `in:sent`
   - Drafts `in:drafts`
   - All mail
   - Attachments
   - Trash

   They are matched by key as now. The notification rules in `sync.rs` also leave out mail the rules put in Junk.
3. *Account of a message.* A table `message_accounts (message_id, account_id)`:
   - Filled from `locations` by the migration, and by sync whenever a location is added.
   - Never emptied when a location goes, so moving to this device keeps it.
   - Removed with the account (cascade).

   `account:` uses this table, and `account:none` finds mail with no row.
4. *Address books.* An `AddressFilter` (text, domain, automatic senders, never written to, seen in fewer than N mails, not seen since a date, hidden or not) is used both for listing and for bulk hiding. `hide_addresses(filter, dry_run)` and `unhide_addresses(filter, dry_run)` return the count, and change nothing in a dry run. `list_addresses` gives one page of the collected book:
   - Options: an `AddressFilter`, sort `name` or `recent`, offset and limit.
   - It returns the total, and for each address its name, `last_seen`, the counts from and to it, whether it is hidden, and the id of the contact that has it, if any.
   - It covers everything in `harvested_addresses` except own addresses. Automatic senders are included, the user can hide them.

   Also add `unhide_address`, and `list_contacts` sorted by name or by the newest `last_seen` of the contact's addresses. Harvesting already runs after sync, import and send, and already stores `last_seen`. Check that it is the date of the newest mail with the address.
5. *Tags.* Tables for tags (UUID, name, colour, order, keyword; the keyword unique), for which message has which tag, and for tags removed by hand. `save_tag`, `delete_tag` (with a dry run that counts messages and server copies), `order_tags`, `list_tags` with counts, `tag_messages` and `untag_messages`, `unknown_keywords` (with counts) and `adopt_keyword`, and the bulk actions `add-tag` and `remove-tag`. On the server side:
   - Every change of a message's tags, from any path (by hand, bulk, rule, undo, tag deletion), goes through one function that also calls `queue_flags` with the keyword. The flag op is replayed in UID sets per folder.
   - Sync reads keywords as it does now (`message_keywords`) and turns added and removed keywords that belong to a tag into tag changes, skipping those with a queued local change; a keyword removed on the server counts as removed by hand.
   - Upload (`OpPayload::Upload`) includes the keywords of the message's tags.
   - A folder without `\*` in PERMANENTFLAGS is recorded, its flag ops leave tag keywords out, and the account reports it.
   - Import already reads Thunderbird's tags from `X-Mozilla-Keys` as keywords; they become tags the same way as keywords from a server.
   Tags are part of the `organizing` part of sync between devices.
6. *Filters.* A `Scope` type:
   - `location`: anywhere, server-only, device-only or both.
   - `accounts`: none means all; otherwise a list of account ids, with `"none"` for Imported.
   - `people`: a list of addresses and contact ids.
   - `tags`: a list of tag ids.

   The core turns it into a query, combined with AND with the view's query and the search text. People are joined with OR, accounts with OR, tags with OR. `run_view`, search and the bulk-action preview take a scope. Counts in the sidebar (unread and total per view and box) do not follow the filters.
7. *Sync between devices.* The `organizing` part carries boxes, filters (with their tags) and tags instead of categories and rules per category, and the format number goes up. A message in an older format is ignored and replaced at the next write, not converted.
8. *Command line.*
   - `lalia box …` replaces `lalia category …` (which is removed), with the same subcommands plus `move` and `to-inbox`.
   - `lalia people list [--sort name|recent] [--search T] [--hidden] [--limit N] [--offset N]`, `lalia people hide|unhide ADDRESS`, `lalia people hide|unhide --where …` (the address filter as options, with `--dry-run`), and `lalia people add ADDRESS` (into the personal book). The address filter options also work on `lalia people list`.
   - `lalia tag list|save|delete|order`, `lalia tag add|remove TAG IDS…`, `lalia tag keywords` (keywords that are not tags) and `lalia tag adopt KEYWORD`.
   - `lalia rule …` for the one list of filters: add and change with `--box` and `--tag` (repeatable), `order`, `run`, `preview`.
   - The view and search commands get `--location`, `--account` (repeatable, `none` for Imported), `--person ADDRESS` and `--contact ID`, both repeatable, and `--tag NAME`, repeatable.
9. *API.* Dispatch commands for all of the above. The TypeScript types are regenerated, and the `Scope` type is sent with every list request.
10. *UI.* The left pane, top to bottom. Every section folds with a chevron and remembers its state in `localStorage`, like the pane sizes.
   - **Mail:** Inbox, Unread, Sent, Drafts, All mail, Attachments, Trash, with unread counts on Inbox, Unread and Drafts. Keep `data-view="inbox"` and `data-view="all"`, which the smoke test uses.
   - **Boxes:** Junk, then the user's boxes in order, each with its unread and total counts, an edit button and "New box". `CategoryDialog.tsx` becomes the box dialog, with "Stay in the Inbox until read" and "Notify about new mail" as checkboxes, and the filters that put mail in the box.
   - **Tags:** each tag with its colour and count, an edit button and "New tag". Clicking selects a tag to show only its mail, Ctrl/Cmd-click adds or removes it, as for people. Keywords found in mail that are not tags are listed below, folded, each with "Make a tag".
   - **The filter window** (`FilterDialog.tsx`, "Filter from this mail" and "New filter"): the query (from the suggestions or written), then "Put in box" (a box, a new box, or none) and "Add tags" (any number, and new tags made on the spot). At least one of the two must be chosen. The preview shows the matches, and what a run on existing mail would do per box and per tag, server copies included. A window "Filters" lists all filters in order, to reorder, turn off, edit and delete them; it opens from the toolbar's More menu and from the box dialog.
   - **Views:** the saved views, as now.
   - **Location:** a radio group, Anywhere, Only on the server, Only on this device, Both, with the existing location icons.
   - **Accounts:** a checkbox per account, plus "Imported" when such mail exists. All are ticked by default, and the choice is remembered.
   - **Address book:** tabs Personal | Collected, a search field, sorting by Name or Recent, and "Show hidden" on Collected. Each row shows name and address, and in Collected a mark when the address is in Personal. Row buttons: "Add to Personal" (opens the contact editor filled in) and "Hide"/"Show". A filter button on Collected opens the address filter (domain, automatic senders, never written to, fewer than N mails, not seen since); while it is on, "Hide all shown" (or "Show all shown" among hidden ones) asks for confirmation with the count from the dry run. The list is virtualized (`@tanstack/react-virtual`) and pages through `list_addresses`. It fills the height left in the pane and scrolls on its own; the whole pane scrolls only when the sections above take more than the pane. Neither scrollbar may lie over the buttons at the right end of the rows: WebKitGTK's float over the content, so both get room of their own where there is a pointer. Clicking a row selects only it; Ctrl/Cmd-click or the row's checkbox adds or removes it; Shift-click selects a range. The selection may mix both tabs. (Since M11 a click selects the person without narrowing the message list; "Show messages" does that.)

   Above the message list, a "Show only" bar of chips shows each active narrowing (a location other than Anywhere, accounts when not all are ticked, each selected person, each selected tag), each with an ×, and "Show all". In the message list, unread mail has a red dot before the sender (with the accessible name "Unread"), besides the present styling, and tags show as small coloured marks. The reader shows the message's tags and a tag button to set or remove them; the toolbar has the same for the selected messages, and the bulk dialog has "Add tag" and "Remove tag". The word "category" disappears from the core, the API, the CLI and the UI (toolbar, reader with "Move to box" and "Back to Inbox", filter dialog, bulk dialog, view builder). The phone layout shows the same sections in its drawer and must work at 360 px wide.
11. *Checks.*
    - **Core tests:** the Inbox definition (own mail out, own mail with an own address among the recipients in, and also in Sent, drafts out, boxed mail out, "until read" kept until read); Sent, Drafts and Unread; Junk from a server junk folder and from an imported Spam folder; one box per message; rule order across boxes; replies following their thread's box; hand placement surviving rule runs both ways; a run on existing mail never moving mail between boxes; `message_accounts` surviving a move to this device and going with its account; `account:none`; the four location values, Both only with an imported copy of server mail; the address list by name and by date, with search, hide, unhide, paging and the Personal mark; filters combined with each built-in view; notification per box (no announcement for mail a box with notification off takes, nor for Junk); tags set, removed, shown only, bulk-added with undo, and their definitions synced between devices; filters with a box only, tags only and both, in one ordered list, with the first box winning and all tags added, and a tag removed by hand not put back; the tag keyword form (spaces, `_`, non-ASCII), Thunderbird's `$label1`–`$label5`, and tags from `X-Mozilla-Keys` in an imported mbox; `keyword:` finding Thunderbird's keywords from IMAP; bulk hiding and showing by each address criterion, with the dry-run count equal to what changes.
    - **Sync between devices:** the existing tests, with boxes, filters and tags, against Dovecot.
    - **Tags on the server, against Dovecot:** a tag set here appears as the keyword on every server copy, also when set offline and replayed; a keyword set or removed by another IMAP client (a test client storing flags directly) sets or removes the tag here; a queued local change wins over the server; tag deletion removes the keyword; an upload carries the keywords; a filter run on 10,000 messages sends its keyword changes in UID sets (count the IMAP commands); a folder that does not accept keywords (simulated if Dovecot cannot be made to refuse) keeps tags locally and is reported.
    - **CLI tests** for the new commands.
    - **Playwright:** `w01-03-sorting` and `w04-05-locations` rewritten for boxes and the new Location; a new `left-pane.spec.ts` that folds sections, ticks accounts, picks a location, selects people in both tabs (one, several, across tabs), selects tags, checks the chips and the list contents, hides and shows an address, hides a filtered set of addresses in bulk, adds one to Personal, tags messages from the reader and the toolbar, makes a filter that puts mail in a box and adds two tags (one new) from the filter window, reorders filters, and checks the red dot; `phone.spec.ts` updated. Screenshots of the pane at desktop and phone widths reviewed.
    - **Scale:** `lalia dev bench` gets cases for Inbox, Unread, Sent, one box, Inbox with one person, Inbox with two accounts ticked out of three, and the collected address list in both sorts. All must stay under 300 ms on the 200,000-mail fixture.
    - **The rest:** every check CI runs; the Arch package built and smoke-tested; the **build** workflow run once at the end.

**M10. Attachments and writing.** After the owner's test of daily use: attachments could only be sent one at a time through a typed path, could not be saved under their own names or all at once, and mail was written in a dialog over the main window.

Receiving:

- The reader lists every file that came with a mail. Left out are only pictures that the HTML body really shows. A part the sender marked "inline" (as Apple Mail marks PDFs, and phones mark photos) is listed, counts for the paperclip and `has:attachment` unless it is a picture, and goes along when the mail is forwarded.
- "Save as…" on each file asks where, with the file's own name filled in. "Save all…" asks for a folder and puts every file there under its own name. The name is changed only where the system cannot have it (a path in the name, control characters, on Windows also `:*?"<>|`) and gets a number when it is taken. The dialogs start in the folder used last, at first Downloads.
- A file is replaced only when the user has said so in the save dialog, and then in one step, so a failed write leaves the old one whole. "Save all" never replaces a file, and one attachment that cannot be read does not stop the others.

Sending:

- "Attach files…" takes any number of files at once; files can also be dropped on the message or pasted into it. Each is listed with its name and size, and can be removed. What cannot be read is said when it is added, not when the mail is sent.
- `DraftAttachment` is a path, an attachment of a stored message, or the content itself (name and base64), for files that have no path: pasted pictures, and files chosen on Android.

Writing:

- On the desktop every message is written in a window of its own, any number at once, and the main window stays free. The window is the same page, told by its address what to write (`#compose=…`). It loads its own draft from the core and tells the main window when the mail is sent. On a phone, which has no windows, writing takes the whole screen as before.
- Closing a window with something written in it asks first. Drafts are not kept: that is not part of this.

File dialogs:

- The shell has one command for them (`pick`), and every dialog belongs to the window that asked for it, so that a tiling window manager shows it as a dialog over that window. Tauri's own command leaves the parent out on Linux when opening files; Hyprland then tiled the dialog into a part of the screen where its buttons did not fit.
- On Linux it is the desktop's own file dialog, through the XDG desktop portal, in a process of its own: a fault in it cannot take Lalia, and mail being written, down with it. The packages depend on `xdg-desktop-portal`.

Check: core and command-line tests for names, saving one and all, replacing, forwarding and the three kinds of attachment; Playwright for attaching several files, dropping, pasting, removing, saving one and all, two messages written at once and the question before closing; the app itself under a headless Hyprland, with the portal's dialog.

**M11. The address book and writing to people.** After the owner's test of daily use: the address book could only narrow the message list. Its main purpose is to give addresses to mail being written. The model is in section 4 (Address books, Recipients). Core and command line first, each step committed with its tests.

1. *A trial of dragging, before anything else.* Text dragged from the main window to a window for writing, in the app under the headless Hyprland. Done: it arrives, with the app's own kind of data beside the text.
   - On Linux, Tauri's handler for dropped files takes only files, by its source, and leaves dragged text to the page. The drag must not offer a list of links (`text/uri-list`), which it would take for files. A mail link dragged from a browser does come that way, and goes to To.
   - On Windows the handler takes the page's place for every drag, and on macOS it answers for every drag. There the windows are made without it (`disable_drag_drop_handler`), and files dropped on a message are read by the page, as in a browser today.
   - If text cannot be dragged between two windows somewhere, copying and the address book in the window for writing (5) cover it there, and this plan says so.
2. *Core: finding people.*
   - `harvested_addresses` gets `last_to`, the date of the newest mail the user sent to the address (migration 0010; filled by harvesting).
   - `suggest_recipients(text, limit)` searches contacts, collected addresses and groups at once, in the order given in section 4. For a contact with several addresses, each address that matches is a suggestion of its own, and the preferred one comes first; a match on the name gives them all.
   - `recipients_of(people)` turns a selection of addresses, contacts and groups into recipients with names, in order and without repeats, and gives the same as text to copy. Contacts without an address are counted, so that the UI can say so.
   - `parse_recipients(text)` and the text form move from `Compose.tsx` to the core. Reading takes commas, semicolons and line breaks between recipients, quoted names, `mailto:` addresses, and a name and an address in two columns of a spreadsheet. Each entry that is not an address comes back with the reason.
   - `people_in_mail(messages, everyone)`: the senders, or everyone in From, To and Cc, without the user's own addresses. Reply-To takes the place of From where there is one.
   - `add_to_group(group, people)`: the group by id or name, made if it is new. Addresses that no contact has become contacts, with the name they were seen with.
   - `account_for(recipients)`: the account the user last wrote to them from.
   - `parse_mailto(url)`: a draft with recipients, subject and text (RFC 6068). Everything else in the link is ignored, attachments above all: a link must never be able to attach a file.
   - The scope's `people` may also hold groups.
   - `SendReport` says how many recipients can see each other, and whether to ask about Bcc (section 4). A message with nobody in To and Cc gets `To: undisclosed-recipients:;`.
   - The user's own copy of what is sent names the recipients in Bcc, which what is sent never does. Without it nobody could see later who got a message sent to all in Bcc, and they would not count as written to.
3. *Command line and API.* `lalia people suggest TEXT`, `lalia people recipients [ADDRESS…] [--contact ID] [--group NAME]`, `lalia people parse TEXT` (`-` reads standard input), `lalia people in-mail IDS… [--everyone]`, `lalia people group NAME ADDRESS…`, `lalia people query` and `lalia people account`, `lalia send --careful` (sends nothing when the app would ask first), `lalia mailto URL` (prints the draft, sends nothing), and `--group NAME` beside `--person` and `--contact` where mail is listed. Dispatch commands for all of it, and the TypeScript types generated again.
4. *UI: the recipient fields.* To, Cc and Bcc show each recipient as a block with name and address, and a × to remove it.
   - What is typed becomes a block at Enter, Tab, comma or semicolon, or when the field is left. An address that is not valid is marked at once, and "Send" names it.
   - The completion list belongs to the page (today it is the browser's own, which cannot show or order what is needed). Each line shows name and address, and marks contacts and groups. Up and Down choose, Enter and Tab take, Escape closes. A complete address that was typed is taken as typed, unless a line was chosen with the arrows.
   - A group is replaced by its members when it is added, so that everyone who gets the mail is seen and can be removed.
   - A pasted or dropped list becomes blocks. Text without any address stays as typed text. An address that is already in the message is not added again; dropped from one field on another, it moves.
   - Blocks are chosen by click, Ctrl/Cmd-click, Shift-click and the arrow keys, and copied, removed, dragged to another field, or double-clicked to edit. Many recipients scroll within a field of at most five lines.
   - The menu of a block: Copy, Edit, the contact's other addresses, Move to To/Cc/Bcc, Add to Personal, Remove. "Save as a group…" for all recipients is beside the fields when there is more than one.
5. *UI: the address book.*
   - Rows show name and address as before. A click selects, without changing the message list; Ctrl/Cmd-click, Shift-click and the checkboxes select several, across both tabs. Escape clears.
   - Above the list are **Write**, **Copy** and **Show messages** for what is selected. They are always there, and off when nothing is: a list that moved at the first click would put the second click of a double click on another row. The line under them says how many are selected, with "More…" for the menu. "Show messages" sets "Show only" to the selection; the chips above the message list stay as they are.
   - Double-click or Enter writes to the person at once, and so does a Write button on each row beside the present ones.
   - Right-click, a long press on the phone, and the keyboard's menu key open the menu: Write, Write with these in Cc, Write with these in Bcc, Copy, Copy only the address, the contact's other addresses, Show messages, Make a filter, Add to group (the groups, and a new one), Add to Personal or Edit, Hide or Show. On a row outside the selection it is about that row alone.
   - Ctrl/Cmd+C copies the selection as `Anna Berg <anna@example.org>, …`. Dragging a selected row takes the whole selection along, any other row only itself. A drag must have its text the moment it starts, so it is fetched when the selection changes, and for other rows and the addresses in the reader when the pointer comes to them.
   - In Personal, the groups come first in the list, with the number of members. They are selected, written to, copied, dragged and shown like people. Their menu also has Show members, Rename and Delete (which asks, and leaves the contacts).
   - The window for writing has an "Address book" button that opens the same list beside the message, or over it with "Done" where there is no room (under 700 px, and on the phone). There the bar has To, Cc and Bcc, and double-click or Enter adds to To. The list is therefore a part of its own that is told its selection and its actions, since the window for writing does not have the main window's state.
   - The windows tell each other when the address books have changed.
   - The contact editor gets "Write", and its "Show their mail" becomes "Show messages".
6. *UI: addresses elsewhere.*
   - Every address in the reader's header opens the same menu, by click and by right-click. In the message list, right-click gives it for the sender. Both also have "Write to everyone in this mail"; with several messages selected, "Write to the senders".
   - One menu component for all of these, usable with the keyboard, and never outside the window.
7. *UI: help while writing.*
   - From is set to `account_for` the recipients of a new message, with a note that says so. It stops as soon as the user chooses an account. Replies keep the account of the mail they answer.
   - When `SendReport` says to ask, "Send" asks first: "12 people will see each other's addresses", with "Move all to Bcc", "Send as it is" and "Keep writing".
8. *Mail links.*
   - A mail link in a message opens a message to write in Lalia, not in the system's mail program as today. On Android too.
   - Lalia can be the system's mail program: `MimeType=x-scheme-handler/mailto` in the desktop file, the registry entries from the Windows installer, `CFBundleURLTypes` on macOS, an intent filter on Android. Lalia never makes itself the default by itself. On Linux, Settings has a button for it.
   - A link always opens a message to look at; nothing is ever sent by it.
   - Lalia started again while it runs hands its link to the one that runs, or brings its window to the front, and ends. It does this through a socket in the data directory (a named pipe on Windows), open to the user only; macOS and Android do it by themselves. Not Tauri's plugin for it: that one brings back zbus 5 beside the zbus 6 in use (`app/src-tauri/Cargo.toml` says why that matters).
9. *Checks.*
   - **Core and command line:** the order of suggestions (often and recently written to, contacts and collected, words in any order, æøå in both cases), what is left out (hidden, automatic) and what is not (the same, as contacts); recipients of mixed selections with repeats and contacts without an address; reading and writing lists, as a round trip with commas, quotes and brackets in names; the people in a mail with Reply-To and own addresses; groups made and added to, and synced between devices; the account last used; mail links with several recipients, encoded text, `attach` and other fields; a message with Bcc only, at the test sink; the question about Bcc for a new message, a reply and a reply with people added; "Show only" with a group.
   - **Speed:** suggestions are a case of `lalia dev bench` on the 200,000-mail fixture, under 50 ms.
   - **Playwright:** `left-pane.spec.ts`, `phone.spec.ts` and `m2-more.spec.ts` changed for the new click and fields; a new `address-book.spec.ts` that writes to one person, to a selection across tabs and to a group, copies and pastes, drags to each field and between fields, uses the keyboard alone, saves a group, answers the question about Bcc, and uses the menus in the reader and the message list. The phone at 360 px: select, write, and the address book over the message.
   - **The app itself:** the smoke tests open a mail link in a message, start Lalia with a link, and start it a second time with another (on Windows and macOS too; on Android a link starts it). The **build** workflow checks that the Windows installer registers mail links and takes them away again. Under the headless Hyprland: one person and a selection dragged between the windows, copying to another program, files dropped as before, and the main window closed and brought back by a second start. With real keys on a virtual X display: copying, cutting and pasting, in the app and to and from another program (the virtual keyboard under Hyprland does not reach GTK's editing). These tests use a home directory of their own and never change the owner's default programs.
   - **The rest:** every check CI runs; the Arch package built and smoke-tested; the **build** workflow run once at the end; README brought up to date.

Not part of this: drafts that are kept, address books on a server (CardDAV), pictures of people, and one mail to each of many people with their names filled in.

**M12. Skins, and HTML mail in the skin's style.** The owner's wish: a choice of looks, and beside today's one like the computer screens of films from the 1970s and 80s. To be built after M11. More skins may follow, so a skin is a set of values, not a second stylesheet.

1. *One stylesheet, many skins.* First without any change to be seen.
   - Everything a skin decides becomes a variable in `styles.css`: the colours that are still written out (about 20), the thickness of lines, corners, shadows, and the fonts for text, headings and mail. `data-skin` on the root element chooses the set.
   - "Standard" is today's look but for slightly adjusted colours (6), and follows the system's light or dark mode as before. It stays the default.
   - A check fails when a colour is written outside the sets of variables. The colours the user can give boxes and tags are not part of a skin and stay as they are.
2. *Choosing.* Settings gets "Skin", which shows at once and is taken back by Cancel, and "HTML mail opens" (as the skin does it, in the skin's style, as sent). Both are settings of the core, which decides how a mail opens, and can be set with `lalia settings set --skin NAME --html-mail skin|restyled|as-sent`. They count in every window, also those for writing that are open, and on the phone. The skin is known before the first paint, so that no white window flashes up.
3. *The skin "Amber".*
   - Black background, amber text, orange lines, red for what is unread or wrong. Thick lines between the parts of the window, square corners, no soft shadows, headings as filled orange bars.
   - VT323 for headings and buttons, where the letters may be clunky; Chakra Petch for lists, fields and mail. Jura stands in for letters Chakra Petch does not have: Greek with the ancient accents, and Cyrillic. Fixed-width text is in Share Tech Mono.
   - The fonts come with the program (`app/src/fonts/`), each with its licence beside it (SIL Open Font License 1.1, which allows this; `cargo deny` does not see fonts). Nothing is fetched from the network. The packages carry these licences too.
   - Settings has "Scanlines and glow" for this skin, off at first.
   - File dialogs and title bars are drawn by the system and stay as they are.
4. *Plain text mail* uses the skin's mail font. Where that is not a fixed-width font, the reader has a "Fixed width" button, for tables and drawings made of spaces. In Standard, plain text stays in fixed width.
5. *HTML mail in the skin's style.* The reader gets a switch, "Skin" or "As sent". It is for the message shown; the next one opens as Settings says. In Amber mail opens in the skin's style, in Standard as sent. The switch is there in Standard too: with the system in dark mode, HTML mail is no longer a white rectangle.
   - The core makes the restyled HTML, from the mail as sanitized: `read_message` is asked for one or the other, and `lalia show ID --json --restyled` prints it. Colours, backgrounds, fonts and shadows are taken out of `style`, with `bgcolor` and what `<font>` says. Widths, alignment, spacing, bold, italic, lists, tables, links and pictures stay; lines stay as thin lines in the skin's colour, and large text stays larger than the rest. The UI adds the skin's own style sheet to the frame, with the fonts as data, which the frame's content security policy already allows. No rule of the sanitizer or the policy is loosened.
   - Text the sender has hidden must not come to light when its style goes: `display:none`, `visibility:hidden`, no height, no opacity, letters under 3 px, or the colour of the background behind it. It is left out. The sanitizer sees one attribute at a time, so this is a walk over the tree, with `html5ever` and `cssparser`, which `ammonia` already brings.
   - Pictures keep their colours. What is lost is known, and the reason for the switch: colours that mean something, buttons (they become links), and dark logos without a background of their own.
   - Only what is shown changes. The stored mail, replies, forwards and saved files are the same with every skin.
6. *Checks.*
   - **Core and command line:** made-up mail with every kind of style named above, each way of hiding text, white text on a dark background (which must stay), nested tables, and `!important` in the sender's style. Nothing the sanitizer takes away comes back, and remote pictures stay blocked. The settings, with an unknown skin falling back to Standard.
   - **Looks:** text against its background has a contrast of at least 4.5 to 1 in every skin, worked out from the variables (`scripts/check-skins.mjs`). Standard fell short in some places, such as white on the light blue buttons in dark mode; its colours were adjusted for that, at the owner's wish. Playwright takes pictures of the main window, the window for writing, the address book, a dialog and the phone at 360 px in each skin; they are looked at in the session, and no text may be cut off in the rows, which have a fixed height.
   - **Playwright:** choosing a skin, Cancel, the choice after a new start and in an open window for writing; the switch in the reader and what the next message does; "Fixed width"; letters with æøå, Greek and Cyrillic in the fonts meant for them. The present tests pass without change in Standard.
   - **The app itself:** the smoke test starts with Amber chosen and finds the fonts loaded, since the Playwright tests run in Chromium and the app on Linux and macOS in WebKit. The Arch package is built and smoke-tested, and the **build** workflow run once at the end. README brought up to date.

Not part of this: a square cursor (WebKitGTK 2.54 has no setting for one, and the owner let it go), skins made by users, and a tint laid over HTML mail (tried in a mock-up; restyling was better).

**M9. Android: mail checked in the background.** Postponed by the owner: not to be started until they ask. It needs two things from them first (below).

With Lalia closed on the phone, mail is checked about every 15 minutes, the shortest time Android allows for work that repeats, and new mail is announced with an Android notification. The owner chose this over a service that holds IDLE connections in the background, and over push through a server of our own, which would have to hold mail passwords. While the app is open on screen it gets new mail at once, as on the desktop (section 4, Watching the servers).

The design so far:

- A job that repeats (Android's JobScheduler: every 15 minutes, only with a network, kept across restarts of the phone) in a process of its own. There it never meets the app's own start of the native library, and a fault in it cannot take the app down. The process ends after each check, so that it reads the passwords as they are now.
- The job calls the core through one native entry in the app's library: open the data directory (`lalia` in the app's storage), check the accounts that are due (`sync_due`), and answer with the new mail worth announcing. The job shows it as a notification that opens the app. Failures are not announced.
- `notify` shows an Android notification on Android too (today: a notice in the window), so that mail the app fetches while it is still alive in the background is not taken in without a word.
- Checks never run at once in two processes: every sync takes a lock file in the data directory. A background check that finds it taken leaves the turn to the other. This also keeps the command line and the app apart.
- The app loads its lists again when it comes to the front.
- The app asks for permission to show notifications at its first start (Android 13 and later).
- The native entry may need two pieces of `unsafe` code: the exported function, and handing Android's context to the keyring library. It would be the only exception to `unsafe_code = "forbid"`, kept in one module of the app's crate. First to be checked: whether the libraries in use offer safe ways for both.
- The Android project stays generated by `tauri android init`. A script puts the Kotlin files and the manifest entries in place, as the build workflow does with the activity today.

Before the work starts, from the owner:

- The development machine set up for Android builds: the Rust targets, the NDK in the Android SDK, and a JDK that Gradle accepts. On GitHub a try takes about 25 minutes.
- A test copy of the app on the owner's phone, beside the real one and under its own name, which talks only to the test Dovecot on the development machine through the USB cable (`adb reverse`). The owner has said yes to both, for later.

Check. On the emulator, in the **build** workflow: the job, made to run, reads a password from the keystore in its own process and gets as far as the connection; `notify` posts a notification. On a device with the test server: mail delivered while the app is closed is announced after the job has run, once and not twice, and is in the list when the app is opened; a password changed in the app is the one the next check uses.

## 9. What the build cannot verify

- Windows, macOS and Android are tested in CI only; nobody has used them by hand.
- Dragging addresses between windows is tried with a real pointer on Linux only. On Windows and macOS the tests cover the page's part of it (M11).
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
- [x] M8 The left pane: boxes instead of categories (with notification per box), tags written to the server as IMAP keywords, filters that set a box, tags or both, Inbox/Unread/Sent/Drafts, Location, accounts as checkboxes, personal and collected address books with bulk hiding, "Show only" by location, accounts, people and tags
- [x] After the owner's test of daily use: new mail at once through IMAP IDLE, and read marks, flags and tags sent to the server at once (the watcher)
- [x] M10 Attachments and writing: many files at once, saving under their own names and all together, a window for each message being written, file dialogs that belong to their window
- [x] Libraries from the system (the owner's wish): the Arch package uses the system's SQLite, Linux trusts only the system's certificate authorities, and Tauri's unused GStreamer plugin is out of the deb and rpm (M4)
- [x] M11 The address book and writing to people: write to, copy and drag one person, a selection or a group; recipient fields that search both books; the same menu on every address; mail links open in Lalia
- [x] After the owner's question about the order of mail: a "Sort" menu over the list and the attachment grid, and headings that sort the table. Before, only views of one's own could have another order than the newest first. By sender now goes by the names as they are shown. Each view keeps its order (the boxes share that of All mail, as they do its display mode), one for the list and one for the grid; a `sort:` typed in the search counts for more
- [x] Release 0.1.0, a beta version, on GitHub as a pre-release (tag `v0.1.0`, commit 99e34a7), without the Intel Mac at the owner's wish. The Arch package in it is without its `.BUILDINFO`, which lists what is installed on the machine it was built on
- [ ] M12 Skins: today's look as "Standard", and "Amber", like the computer screens of films from the 1970s and 80s; HTML mail in the skin's style, with a switch to see it as sent
- [ ] M9 Android: mail checked every 15 minutes in the background, with Android notifications. Postponed by the owner: do not start it until they ask (section 8 says what it needs first)
