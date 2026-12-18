#!/bin/sh
set -eu

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
    echo "usage: package.sh <app-name> <app-id> <executable> [output-directory]" >&2
    exit 2
fi

app_name=$1
app_id=$2
executable=$3
if [ "$#" -eq 4 ]; then output_dir=$4; else output_dir=dist; fi

case "$app_name" in
    ""|*[!A-Za-z0-9._-]*) echo "app name must contain only letters, digits, dot, underscore, or hyphen" >&2; exit 2 ;;
esac
case "$app_id" in
    ""|*[!A-Za-z0-9._-]*) echo "app id must contain only letters, digits, dot, underscore, or hyphen" >&2; exit 2 ;;
esac
if [ ! -f "$executable" ]; then
    echo "executable not found: $executable" >&2
    exit 1
fi

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
stage=$(mktemp -d)
archive=
archive_tmp=
trap 'rm -rf "$stage"; if [ -n "$archive_tmp" ]; then rm -f "$archive_tmp"; fi' EXIT HUP INT TERM
package_root="$stage/package"
mkdir -p "$package_root/usr/bin" \
    "$package_root/usr/share/applications" \
    "$package_root/usr/share/icons/hicolor/scalable/apps"
install -m 0755 "$executable" "$package_root/usr/bin/$app_name"
sed -e "s|@APP_NAME@|$app_name|g" -e "s|@APP_ID@|$app_id|g" \
    "$script_dir/lumen.desktop.in" > "$package_root/usr/share/applications/$app_id.desktop"
install -m 0644 "$script_dir/icon.svg" \
    "$package_root/usr/share/icons/hicolor/scalable/apps/$app_id.svg"

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$package_root/usr/share/applications/$app_id.desktop"
fi

mkdir -p "$output_dir"
archive="$output_dir/$app_name-linux-x86_64.tar.gz"
if [ -e "$archive" ]; then
    echo "output already exists: $archive" >&2
    exit 1
fi
archive_tmp=$(mktemp "$output_dir/.$app_name.XXXXXX")
tar -C "$package_root" -czf "$archive_tmp" usr
if ! ln "$archive_tmp" "$archive"; then
    echo "could not publish package without replacing an existing output: $archive" >&2
    exit 1
fi
rm -f "$archive_tmp"
archive_tmp=
printf 'Created %s\n' "$archive"
