#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Robert Emil Berge
#
# Smoke test of the Android app on an emulator (PLAN.md, M6), through the
# app's own self-check (app/src-tauri/src/smoke.rs):
#
#   packaging/smoke/android-smoke.sh APK LALIA_CLI [SCREENSHOT_DIR]
#
# APK must be a debug build, so that `adb run-as` can reach the app's
# storage. LALIA_CLI is the command line built for this machine. The test:
# 1. installs the APK and starts it on an empty data directory;
# 2. puts 50 generated messages, imported here with the command line, into
#    the app's data directory, with a request for a self-check that also
#    stores a password in the Android Keystore and removes it;
# 3. opens a mail link, which starts the app again, and waits for its
#    report: the page loaded, listed the messages and opened one, the
#    keystore worked, and the link opened a message to write.
# Only the emulator is touched.

set -euo pipefail

apk=${1:?usage: android-smoke.sh APK LALIA_CLI [SCREENSHOT_DIR]}
cli=${2:?usage: android-smoke.sh APK LALIA_CLI [SCREENSHOT_DIR]}
shots=${3:-}
pkg=io.github.polemistes.lalia

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

fail() {
  echo "android smoke test failed: $*" >&2
  adb logcat -d -t 400 | grep -iE "lalia|tauri|rust|webview|chromium|AndroidRuntime" | tail -80 >&2 || true
  exit 1
}

start_app() {
  adb shell monkey -p "$pkg" -c android.intent.category.LAUNCHER 1 > /dev/null
}

stop_app() {
  # Stop it and wait until its process is gone, so that nothing it still
  # writes meets what comes next.
  adb shell am force-stop "$pkg"
  for _ in $(seq 20); do
    adb shell pidof "$pkg" > /dev/null 2>&1 || return 0
    sleep 1
  done
  fail "the app did not stop"
}

shot() {
  [ -n "$shots" ] || return 0
  mkdir -p "$shots"
  adb exec-out screencap -p > "$shots/$1.png"
}

in_app() {
  # A command run as the app, in its storage.
  adb shell "run-as $pkg sh -c '$1'"
}

"$cli" dev gen-mbox --count 50 --seed 3 --large-every 0 --out "$work/m.mbox" > /dev/null
imported=$("$cli" --data-dir "$work/data" import "$work/m.mbox" | python3 -c 'import json, sys; print(json.load(sys.stdin)["imported"])')
# In the skin that brings its own fonts, which this web view must take.
"$cli" --data-dir "$work/data" settings set --skin amber > /dev/null
if [ "$imported" = 1 ]; then want="1 message"; else want="$imported messages"; fi

adb install -r "$apk" > /dev/null
# Android shows the version the APK carries: it must be this release's.
version=$("$cli" --version | awk '{print $2}')
installed=$(adb shell dumpsys package "$pkg" | tr -d '\r' | sed -n 's/^ *versionName=//p' | head -n 1)
[ "$installed" = "$version" ] || fail "the APK says version $installed, not $version"
adb logcat -c || true

# 1. A first start makes the data directory.
start_app
db=""
for _ in $(seq 120); do
  db=$(in_app "find . -name lalia.db 2>/dev/null" | tr -d '\r' | head -n 1)
  [ -n "$db" ] && break
  sleep 1
done
[ -n "$db" ] || fail "the app made no database within 120 s"
dir=$(dirname "$db")
echo "data directory (relative to the app's storage): $dir"
sleep 5
shot android-first-start
stop_app

# 2. The imported messages and the request for a self-check.
in_app "rm -rf $dir/* && mkdir -p $dir"
tar -C "$work/data" -cf - . | adb exec-in "run-as $pkg sh -c 'cd $dir && tar -xf -'"
echo "{\"expect\": \"$want\", \"keyring\": true, \"links\": 1}" | adb exec-in "run-as $pkg sh -c 'cat > $dir/smoke-request.json'"
# adb can return before tar on the device has written everything: wait
# until the database there is as big as here, and the request is there.
size=$(wc -c < "$work/data/lalia.db" | tr -d ' ')
arrived=""
for _ in $(seq 30); do
  there=$(in_app "wc -c < $dir/lalia.db 2>/dev/null" | tr -d '\r ' || true)
  if [ "$there" = "$size" ] && in_app "ls $dir" | tr -d '\r' | grep -qx smoke-request.json; then
    arrived=yes
    break
  fi
  sleep 1
done
[ -n "$arrived" ] || fail "the data did not arrive (database: $there of $size bytes)"

# 3. The self-check. Only this app is asked to open the link, whatever other
# mail programs the device has.
adb shell am start -W -a android.intent.action.VIEW -c android.intent.category.BROWSABLE \
  -d "'mailto:anna@example.org?subject=From%20a%20link'" -p "$pkg" > "$work/started" 2>&1 || true
cat "$work/started"
grep -q "Status: ok" "$work/started" || fail "the app does not open mail links"
report=""
for _ in $(seq 180); do
  report=$(in_app "cat $dir/smoke-report.json 2>/dev/null" | tr -d '\r' || true)
  [ -n "$report" ] && break
  sleep 1
done
[ -n "$report" ] || fail "no report within 180 s"
echo "report: $report"
python3 - "$report" "$want" <<'EOF' || fail "the report is not right"
import json, sys
r = json.loads(sys.argv[1])
want = sys.argv[2]
problems = []
if not r.get("ok"):
    problems.append(f"not ok at stage {r.get('stage')}: {r.get('error')}")
if r.get("status") != want:
    problems.append(f"list shows {r.get('status')!r}, expected {want!r}")
if r.get("opened") is not True:
    problems.append("no message opened")
if r.get("watch") is not True:
    problems.append("the watch over the servers did not answer")
if r.get("skin") != "amber":
    problems.append(f"the skin is {r.get('skin')!r}")
if not all(f in r.get("fonts", "") for f in ("Chakra Petch", "VT323")):
    problems.append(f"fonts of the skin are missing, loaded: {r.get('fonts')!r}")
if r.get("links") != 1:
    problems.append("the mail link opened no message to write")
if r.get("keyring") is not True:
    problems.append("the keystore did not keep the password")
for p in problems:
    print(p, file=sys.stderr)
sys.exit(1 if problems else 0)
EOF

# For review: the app with the messages, on a phone screen.
stop_app
start_app
sleep 8
shot android-list
stop_app
echo "android smoke test passed: the app started, showed $want, opened one and used the keystore"
