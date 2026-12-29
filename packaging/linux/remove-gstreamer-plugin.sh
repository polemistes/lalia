#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 Robert Emil Berge
#
# Take Tauri's GStreamer plugin out of a deb or an rpm (PLAN.md, M4). Tauri's
# bundler puts usr/lib/Lalia/gstreamer-1.0/libgsttauriasset.so into both, for
# apps that play sound and video from files. Lalia does not, and there is no
# switch for it. The package is built again without it, in its place:
#
#   packaging/linux/remove-gstreamer-plugin.sh \
#     target/release/bundle/deb/*.deb target/release/bundle/rpm/*.rpm
#
# Everything else in the package must stay as it was; if not, the script
# fails and leaves the package alone. A package without the plugin is left
# alone too. Needs dpkg-deb for a deb; rpmbuild, rpm2cpio and cpio for an rpm.

set -euo pipefail

plugin=usr/lib/Lalia/gstreamer-1.0/libgsttauriasset.so

work=$(mktemp -d)
trap 'rm -rf -- "${work:?}"' EXIT

die() {
    echo "$1" >&2
    exit 1
}

# Remove the plugin from an unpacked package, and the directories that hold
# nothing else.
remove_plugin() {
    rm -- "$1/$plugin"
    (cd "$1" && rmdir -p --ignore-fail-on-non-empty -- "$(dirname "$plugin")")
}

# The descriptions of the package before and after may differ only by the
# plugin and the directories that held it.
compare() {
    local dir=$1 pkg=$2
    grep -vE '[ /]usr/lib(/Lalia(/gstreamer-1\.0(/libgsttauriasset\.so)?)?)?$' \
        "$dir/old.txt" > "$dir/expected.txt"
    diff -u "$dir/expected.txt" "$dir/new.txt" \
        || die "$pkg: more than the plugin would change"
}

# Fields, control files, and each file's mode, owner and contents.
describe_deb() {
    local files
    files=$(mktemp -d "$work/XXXXXX")
    dpkg-deb --field "$1" | grep -v '^Installed-Size:'
    dpkg-deb --ctrl-tarfile "$1" | tar -t | sed 's|^\./||' | grep . | sort
    dpkg-deb --fsys-tarfile "$1" | tar -tv --numeric-owner \
        | awk '{print $1, $2, $6}' | sed 's| \./| |; s|/$||' | grep -v ' $' | sort -k3
    dpkg-deb --fsys-tarfile "$1" | tar -x -C "$files"
    (cd "$files" && find . -type f -exec sha256sum {} + | sed 's|  \./|  |' | sort -k2)
}

rebuild_deb() {
    local pkg=$1 dir=$2 size
    local root=$dir/root
    dpkg-deb --raw-extract "$pkg" "$root"
    [ -e "$root/$plugin" ] || return 0
    remove_plugin "$root"
    (cd "$root" && find . -path ./DEBIAN -prune -o -type f -printf '%P\0' \
        | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
    size=$(find "$root" -path "$root/DEBIAN" -prune -o -type f -printf '%s\n' \
        | awk '{s += $1} END {print int(s / 1024)}')
    sed -i "s/^Installed-Size: .*/Installed-Size: $size/" "$root/DEBIAN/control"
    dpkg-deb --root-owner-group -Zgzip --build "$root" "$dir/new.deb" > /dev/null
    describe_deb "$pkg" > "$dir/old.txt"
    describe_deb "$dir/new.deb" > "$dir/new.txt"
    compare "$dir" "$pkg"
    cat "$dir/new.deb" > "$pkg"
    echo "$pkg: built again without the GStreamer plugin"
}

# Not with the system's package database, which need not exist.
query_rpm() {
    mkdir -p "$work/rpmdb"
    rpm --dbpath "$work/rpmdb" -qp "$@"
}

# What the package needs, without what rpm adds for its own file format.
rpm_requires() {
    query_rpm --requires "$1" | grep -v '^rpmlib(' | sort -u
}

describe_rpm() {
    local what
    query_rpm --qf 'name %{NAME}\nversion %{VERSION}\nrelease %{RELEASE}\narch %{ARCH}\nlicense %{LICENSE}\nsummary %{SUMMARY}\nurl %{URL}\ndescription %{DESCRIPTION}\n' "$1"
    rpm_requires "$1"
    for what in provides recommends conflicts obsoletes scripts; do
        query_rpm "--$what" "$1" | sed "s/^/$what /" | sort
    done
    query_rpm --qf '[%{FILEMODES:perms} %{FILEUSERNAME} %{FILEGROUPNAME} %{FILEDIGESTS} %{FILENAMES}\n]' "$1" | sort -k5
}

rebuild_rpm() {
    local pkg=$1 dir=$2 mode user group name what
    local root=$dir/root
    mkdir "$root"
    # Older versions of rpm2cpio report a failure after unpacking everything,
    # because Tauri leaves the size of the contents out of the package. A file
    # that is missing or damaged is found by the comparison at the end.
    { rpm2cpio "$pkg" || true; } \
        | (cd "$root" && cpio -idm --quiet --no-absolute-filenames)
    [ -e "$root/$plugin" ] || return 0
    remove_plugin "$root"
    {
        # The files as they are: not stripped, compressed or split.
        echo '%global debug_package %{nil}'
        echo '%global __os_install_post %{nil}'
        echo '%global _build_id_links none'
        echo '%global _binary_payload w6.gzdio'
        # Not the name of the machine that builds it.
        echo '%global _buildhost localhost'
        query_rpm --qf 'Name: %{NAME}\n%|EPOCH?{Epoch: %{EPOCH}\n}|Version: %{VERSION}\nRelease: %{RELEASE}\nLicense: %{LICENSE}\nSummary: %{SUMMARY}\nURL: %{URL}\n' "$pkg"
        # The requirements as they were, nothing that rpmbuild finds itself.
        echo 'AutoReqProv: no'
        rpm_requires "$pkg" | sed 's/^/Requires: /'
        echo '%description'
        query_rpm --qf '%{DESCRIPTION}\n' "$pkg"
        echo '%install'
        echo 'mkdir -p %{buildroot}'
        echo "cp -a '$root'/. %{buildroot}/"
        echo '%files'
        query_rpm --qf '[%{FILEMODES:octal} %{FILEUSERNAME} %{FILEGROUPNAME} %{FILENAMES}\n]' "$pkg" \
            | while read -r mode user group name; do
                [ -e "$root$name" ] || continue
                what=''
                [ ! -d "$root$name" ] || what='%dir '
                echo "%attr(${mode: -4}, $user, $group) $what\"$name\""
            done
    } > "$dir/lalia.spec"
    rpmbuild -bb --quiet --target "$(query_rpm --qf '%{ARCH}' "$pkg")" \
        --define "_topdir $dir/build" --define "_rpmdir $dir" \
        --define '_rpmfilename new.rpm' --define "_dbpath $work/rpmdb" \
        "$dir/lalia.spec"
    describe_rpm "$pkg" > "$dir/old.txt"
    describe_rpm "$dir/new.rpm" > "$dir/new.txt"
    compare "$dir" "$pkg"
    cat "$dir/new.rpm" > "$pkg"
    echo "$pkg: built again without the GStreamer plugin"
}

[ $# -gt 0 ] || die "usage: remove-gstreamer-plugin.sh PACKAGE.deb|PACKAGE.rpm..."
for pkg in "$@"; do
    dir=$(mktemp -d "$work/XXXXXX")
    case $pkg in
        *.deb) rebuild_deb "$pkg" "$dir" ;;
        *.rpm) rebuild_rpm "$pkg" "$dir" ;;
        *) die "neither a deb nor an rpm: $pkg" ;;
    esac
done
