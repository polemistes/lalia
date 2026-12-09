#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Robert Emil Berge
#
# Smoke test of a built Arch package without installing it (PLAN.md, M4):
# unpack it into a temporary directory, check what is in it, and drive its
# desktop app through WebDriver on a virtual display.
#
#   packaging/smoke/arch-package.sh packaging/arch/lalia-*.pkg.tar.*
#
# Needs xvfb-run, WebKitWebDriver (part of webkit2gtk-4.1 on Arch) and node.
# No window appears on the desktop.

set -euo pipefail

pkg=${1:?usage: arch-package.sh PACKAGE.pkg.tar.zst (or .xz)}
pkg=$(realpath -- "$pkg")
here=$(cd "$(dirname "$0")" && pwd)

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
bsdtar -xf "$pkg" -C "$dir"

for f in usr/bin/lalia-app usr/bin/lalia usr/share/applications/lalia.desktop \
    usr/share/icons/hicolor/scalable/apps/lalia-app.svg usr/share/icons/hicolor/128x128/apps/lalia-app.png; do
    [ -e "$dir/$f" ] || { echo "missing from the package: $f"; exit 1; }
done
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$dir/usr/share/applications/lalia.desktop"
fi
if "$dir/usr/bin/lalia" dev bridge --help >/dev/null 2>&1; then
    echo "the packaged command line has the development bridge"
    exit 1
fi

# Keep the app off a Wayland desktop: only xvfb-run's X display.
env -u WAYLAND_DISPLAY GDK_BACKEND=x11 xvfb-run -a \
    node "$here/webdriver-smoke.mjs" "$dir/usr/bin/lalia-app" "$dir/usr/bin/lalia" "${2:-}"
