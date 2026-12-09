#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Robert Emil Berge
#
# Run a command with a keyring made for the occasion: a private D-Bus
# session and a GNOME Keyring that starts empty and unlocked, with all its
# files in a temporary directory. The keyring of whoever runs this is not
# reached, and nothing is left behind.
#
#   scripts/with-test-keyring.sh cargo test --release -p lalia-app --test keyring
#
# The command sees LALIA_TEST_KEYRING=1, which the keyring tests ask for.
# Needs dbus-run-session (dbus) and gnome-keyring-daemon (gnome-keyring).

set -euo pipefail

if [ "${1:-}" = --inside ]; then
    shift
    # The password on standard input makes and unlocks the login keyring.
    printf 'test' | gnome-keyring-daemon --unlock --components=secrets > /dev/null
    for _ in $(seq 50); do
        if dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
            org.freedesktop.DBus.NameHasOwner string:org.freedesktop.secrets 2> /dev/null | grep -q 'boolean true'; then
            exec "$@"
        fi
        sleep 0.1
    done
    echo "the test keyring did not start" >&2
    exit 1
fi

[ $# -gt 0 ] || { echo "usage: with-test-keyring.sh COMMAND [ARGUMENT...]" >&2; exit 2; }
for tool in dbus-run-session dbus-send gnome-keyring-daemon; do
    command -v "$tool" > /dev/null || { echo "missing: $tool" >&2; exit 1; }
done

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir -m 700 "$dir/run" "$dir/data"

# Not exec: the temporary directory is removed when the session has ended,
# and the keyring daemon ends with the session's bus.
env -u DBUS_SESSION_BUS_ADDRESS -u GNOME_KEYRING_CONTROL \
    XDG_RUNTIME_DIR="$dir/run" XDG_DATA_HOME="$dir/data" \
    LALIA_TEST_KEYRING=1 \
    dbus-run-session -- "$0" --inside "$@"
