#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Robert Emil Berge
#
# Check that every tracked source file starts with the licence header:
# an SPDX line and a copyright line within the first five lines.
# Generated files (app/src/generated/, pnpm-lock.yaml) are skipped.

set -euo pipefail
cd "$(dirname "$0")/.."

status=0
while IFS= read -r -d '' f; do
    case "$f" in
        app/src/generated/*|*/pnpm-lock.yaml|pnpm-lock.yaml) continue ;;
    esac
    head5=$(head -n 5 -- "$f")
    if ! grep -q "SPDX-License-Identifier: GPL-3.0-or-later" <<<"$head5" \
        || ! grep -q "Copyright (C) " <<<"$head5"; then
        echo "missing licence header: $f"
        status=1
    fi
done < <(git ls-files -z --cached --others --exclude-standard -- \
    '*.rs' '*.toml' '*.sql' '*.ts' '*.tsx' '*.js' '*.mjs' '*.css' '*.html' \
    '*.sh' '*.yml' '*.yaml' '*.in' '*.kt' '*.nsh' 'PKGBUILD')

if [ "$status" -eq 0 ]; then
    echo "licence headers ok"
fi
exit "$status"
