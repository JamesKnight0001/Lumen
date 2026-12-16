#!/usr/bin/env sh
set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
binary="$script_dir/lumen"

if [ "$(uname -s)" != Linux ] || [ "$(uname -m)" != x86_64 ]; then
    echo "Lumen's Linux archive supports x86-64 GNU/Linux." >&2
    exit 1
fi
if [ ! -f "$binary" ]; then
    echo "The lumen executable is missing beside this script: $binary" >&2
    exit 1
fi

if command -v ldd >/dev/null 2>&1; then
    loader_output=$(ldd "$binary" 2>&1 || true)
    missing=$(printf '%s\n' "$loader_output" | sed -n '/not found/p')
    if [ -n "$missing" ]; then
        echo "The Lumen executable has missing shared libraries:" >&2
        echo "$missing" >&2
        exit 1
    fi
fi

custom_install_dir=$(printenv LUMEN_INSTALL_DIR 2>/dev/null || true)
if [ -n "$custom_install_dir" ]; then
    install_dir=$custom_install_dir
else
    install_dir=${HOME:?HOME must be set}/.local/bin
fi
mkdir -p "$install_dir"
staged=$(mktemp "$install_dir/.lumen-install.XXXXXX")
trap 'rm -f -- "$staged"' EXIT HUP INT TERM
cp "$binary" "$staged"
chmod 0755 "$staged"
if ! "$staged" --version >/dev/null; then
    echo "The Lumen executable cannot run on this system; the existing installation was kept." >&2
    exit 1
fi
mv -- "$staged" "$install_dir/lumen"
trap - EXIT HUP INT TERM

echo "Installed Lumen to $install_dir/lumen"
case ":${PATH:-}:" in
    *":$install_dir:"*) ;;
    *) echo "Add this directory to PATH: $install_dir" ;;
esac
if ! command -v curl >/dev/null 2>&1; then
    echo "Install curl to use HTTP requests and package downloads." >&2
fi
