#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Robert Emil Berge
#
# Sign a release APK from the build workflow with the release key:
#
#   packaging/android/sign-apk.sh UNSIGNED.apk SIGNED.apk
#
# The key and its password are in signing/ (git-ignored, never committed):
# signing/lalia-release.keystore (PKCS12, alias "lalia") and
# signing/lalia-release.password. Every update of the app must be signed
# with this same key, or Android will not install it over the old one.
# apksigner and zipalign come from the Android SDK build-tools: set
# BUILD_TOOLS to their folder, or have them on PATH.

set -euo pipefail

in=${1:?usage: sign-apk.sh UNSIGNED.apk SIGNED.apk}
out=${2:?usage: sign-apk.sh UNSIGNED.apk SIGNED.apk}
root=$(cd "$(dirname "$0")/../.." && pwd)
keystore=$root/signing/lalia-release.keystore
password=$root/signing/lalia-release.password
tools=${BUILD_TOOLS:+$BUILD_TOOLS/}

[ -f "$keystore" ] && [ -f "$password" ] || { echo "no release key in $root/signing" >&2; exit 1; }

# The APK must already be aligned (4 bytes, and 16 kB pages for native
# libraries); signing keeps the alignment.
"${tools}zipalign" -c -P 16 4 "$in" || { echo "$in is not aligned" >&2; exit 1; }
"${tools}apksigner" sign --ks "$keystore" --ks-key-alias lalia --ks-pass "file:$password" \
  --out "$out" "$in" 2> >(grep -v '^WARNING' >&2)
rm -f "$out.idsig"
"${tools}apksigner" verify --print-certs "$out" 2>/dev/null | grep -E "certificate (DN|SHA-256)"
