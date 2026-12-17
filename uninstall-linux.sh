#!/usr/bin/env sh
# Lumen Linux Uninstaller (POSIX sh)
set -eu

DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
ROOT_DIR="$DATA_HOME/lumen"
BIN_DIR="$ROOT_DIR/bin"
LINK_DIR="$HOME/.local/bin"

echo "Stopping running Lumen processes (if any)..."
if command -v ps >/dev/null 2>&1; then
  ps -eo pid=,args= 2>/dev/null | while read -r pid args; do
    [ -n "${pid:-}" ] || continue
    [ "$pid" = "$$" ] && continue
    case "$args" in
      *"$ROOT_DIR/"*|*"$LINK_DIR/lumen"*|*"$LINK_DIR/lumenlance"*)
        kill "$pid" 2>/dev/null || true
        ;;
    esac
  done
fi

for name in lumen lumenlance; do
  if [ -L "$LINK_DIR/$name" ]; then
    rm -f "$LINK_DIR/$name"
  fi
done

if [ -d "$ROOT_DIR" ]; then
  rm -rf "$ROOT_DIR"
  echo "Removed $ROOT_DIR"
fi

for rc in "$HOME/.profile" "$HOME/.bashrc" "$HOME/.zshrc"; do
  [ -f "$rc" ] || continue
  if grep -F "# Added by Lumen installer" "$rc" >/dev/null 2>&1 || grep -F "$BIN_DIR" "$rc" >/dev/null 2>&1 || grep -F "$LINK_DIR" "$rc" >/dev/null 2>&1; then
    tmp_rc="${rc}.lumen.tmp"
    awk -v bd="$BIN_DIR" -v ld="$LINK_DIR" '
      $0 == "# Added by Lumen installer" { next }
      index($0, "export PATH=") && (index($0, bd) || index($0, ld)) { next }
      { print }
    ' "$rc" > "$tmp_rc" && mv -f "$tmp_rc" "$rc"
  fi
done

echo "Lumen uninstalled."
