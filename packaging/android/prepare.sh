#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Robert Emil Berge
#
# Put Lalia's own parts into the Android project that `tauri android init`
# makes (app/src-tauri/gen/android, not in the repository):
# - our activity, which keeps the page clear of the system bars;
# - in the manifest, that the app opens mail links (mailto:).
#
#   packaging/android/prepare.sh      # from anywhere, after the init

set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
main=${1:-$here/../../app/src-tauri/gen/android/app/src/main}

activity=$main/java/io/github/polemistes/lalia/MainActivity.kt
test -f "$activity"
cp "$here/MainActivity.kt" "$activity"

python3 - "$main/AndroidManifest.xml" <<'EOF'
import sys

path = sys.argv[1]
text = open(path, encoding="utf-8").read()
filters = """\
    <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <category android:name="android.intent.category.BROWSABLE" />
                <data android:scheme="mailto" />
            </intent-filter>
            <intent-filter>
                <action android:name="android.intent.action.SENDTO" />
                <category android:name="android.intent.category.DEFAULT" />
                <data android:scheme="mailto" />
            </intent-filter>
        """
if 'android:scheme="mailto"' not in text:
    end = "</activity>"
    if text.count(end) != 1:
        sys.exit("one activity was expected in the manifest")
    text = text.replace(end, filters + end)
    open(path, "w", encoding="utf-8").write(text)
EOF
