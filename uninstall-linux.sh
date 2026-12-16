#!/usr/bin/env sh
set -eu

custom_install_dir=$(printenv LUMEN_INSTALL_DIR 2>/dev/null || true)
if [ -n "$custom_install_dir" ]; then
    install_dir=$custom_install_dir
else
    install_dir=${HOME:?HOME must be set}/.local/bin
fi
binary="$install_dir/lumen"
if [ -e "$binary" ]; then
    rm -- "$binary"
    echo "Removed $binary"
else
    echo "No Lumen executable found at $binary"
fi
