# Lalia

An email client built for organizing, sorting and filtering large amounts of mail, with a good address book.

**[Download Lalia 0.1.0 beta](https://github.com/polemistes/lalia/releases/tag/v0.1.0)** for Windows, macOS (Apple silicon), Linux and Android. It is a beta version, and things may break: have a backup of your mail.

- Boxes to sort mail into, and filters that fill them, made from any mail in a couple of clicks
- Tags that follow the mail to your other devices and other mail programs, as IMAP keywords
- An inbox that is a view: what is in no box yet, and what you want there until it is read
- "Show only": narrow anything to a place, accounts, people or tags
- Mail on the server and mail kept on your device, searchable together
- New mail when it arrives, and what you read here marked as read on the server at once, so your phone does not announce it again
- Mail in any order: by date, sender, subject or size, chosen over the list or by the headings of the table
- Two skins, one like the amber computer screens of old films, and HTML mail in the skin's style or as it was sent
- An address book to write from: write to, copy or drag one person, several or a group, with everyone found in your mail at hand
- Views that combine a search, grouping, sorting and layout
- An attachment browser with thumbnails and a viewer
- Duplicate detection, bulk archive and purge with preview and undo
- Import from mbox and Maildir

**Status:** the core is built and tested (milestone M1): import, search and views, boxes, filters and tags, duplicates, bulk actions with undo, attachments, the address book, two-way IMAP sync and sending all work from the command line (`lalia --help`). The desktop app is built too (M2), with every one of the fifteen workflows in [PLAN.md](PLAN.md) tested in a browser by Playwright. It stays fast with 200,000 messages (M3): they import in two to three minutes, and every list and search answers in about 0.3 seconds or less. Boxes, filters and tags in a new left pane, with mail narrowed by place, account, person and tag, are the latest addition (M8). The app now also watches the servers while it is open: new mail comes through IMAP IDLE instead of waiting for the next check, and read marks, flags and tags are sent as they are set. Files are attached any number at a time and saved under their own names, one or all together, and each message is written in a window of its own (M10). The address book is there to write from, and the recipient fields find people in all of it as you type (M11). Linux packages are built too (M4): an Arch package from this repository, and deb, rpm and AppImage from the `build` workflow on GitHub. The first release is 0.1.0, a beta version. There is also a choice of looks, and HTML mail can be shown in the style of the look (M12).

## Running from source

You need Rust, Node with pnpm, and on Linux the WebKitGTK 4.1 libraries that Tauri uses.

```sh
(cd app && pnpm install && pnpm build)   # the user interface
cargo run --release -p lalia-app         # the desktop app
cargo run --release -p lalia-cli -- --help   # the command line
```

Both keep their data in the platform data directory, or in `$LALIA_DATA_DIR` if it is set.

## Packages

Every package installs the desktop app as `lalia-app` and the command line as `lalia`. Linux, Windows and macOS packages are made for both x86_64 and 64-bit ARM.

- **Arch Linux and Arch Linux ARM:** `cd packaging/arch && makepkg -si` builds and installs the commit that is checked out, for the machine it is built on. It uses the system's libraries, SQLite included.
- **deb, rpm, AppImage:** built by the `build` workflow (Actions, "build", "Run workflow"), which keeps them as artifacts of the run, `linux-packages-x86_64` and `linux-packages-arm64`. To build them yourself on Debian or Ubuntu, for the machine you build on:

  ```sh
  (cd app && pnpm install)
  cargo build --release -p lalia-cli --no-default-features   # the packages carry the command line
  (cd app && pnpm tauri build --bundles deb,rpm,appimage)    # result in target/release/bundle/
  packaging/linux/remove-gstreamer-plugin.sh target/release/bundle/{deb/*.deb,rpm/*.rpm}   # a plugin Tauri adds and Lalia does not use; needs rpmbuild and cpio
  ```

Lalia can be the system's mail program, so that mail links in the browser open in it. It never makes itself so: on Linux there is a button for it in Lalia's settings, on Windows it is under "Default apps" in the system's settings, on macOS in the settings of the Mail app, and Android asks when a link is opened.

Account passwords are kept in the desktop's keyring, so a Secret Service provider (GNOME Keyring, KWallet, KeePassXC) must be running.

## Licence

Copyright (C) 2026 Robert Emil Berge

Lalia is free software: you can redistribute it and/or modify it under the terms of the GNU General Public License as published by the Free Software Foundation, either version 3 of the License, or (at your option) any later version. It is distributed without any warranty. See [LICENSE](LICENSE).
