#!/usr/bin/env sh
# Lumen Linux Installer (POSIX sh)
# Installs lumen + lumenlance to ${XDG_DATA_HOME:-$HOME/.local/share}/lumen/bin
# and symlinks them into $HOME/.local/bin.
set -eu

LUMEN_REPO="${LUMEN_REPO:-JamesKnight0001/Lumen}"
EXT_REPO="${EXT_REPO:-JamesKnight0001/Lumen_lang}"
LLVM_REPO="${LLVM_REPO:-JamesKnight0001/lumen-llvm}"
LLVM_TAG="${LLVM_TAG:-latest}"
VERSION="latest"
USE_LOCAL=0
WITH_EXT=0
WITH_LLVM=0

usage() {
  cat <<'EOF'
Usage: install-linux.sh [OPTIONS]

Options:
  --version <tag>   GitHub release tag to install (default: latest)
  --tag <tag>       Alias for --version
  --local           Install binaries from a local workspace build
  --with-ext        Also install the Lumen VS Code extension if `code` is available
  --with-llvm       Also install bundled Lumen LLVM toolchain (falls back to system clang)
  -h, --help        Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version|--tag)
      [ "$#" -ge 2 ] || { echo "error: $1 requires a value" >&2; exit 1; }
      VERSION="$2"
      shift 2
      ;;
    --local)
      USE_LOCAL=1
      shift
      ;;
    --with-ext)
      WITH_EXT=1
      shift
      ;;
    --with-llvm)
      WITH_LLVM=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option '$1'" >&2
      usage >&2
      exit 1
      ;;
  esac
done

ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
  x86_64|amd64) ARCH="x86_64" ;;
  aarch64|arm64) ARCH="aarch64" ;;
  *)
    echo "error: unsupported CPU architecture '$ARCH_RAW' (supported: x86_64, aarch64)" >&2
    exit 1
    ;;
esac

DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
ROOT_DIR="$DATA_HOME/lumen"
BIN_DIR="$ROOT_DIR/bin"
LINK_DIR="$HOME/.local/bin"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/lumen-install.XXXXXX")"

cleanup() {
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

stop_existing() {
  if command -v ps >/dev/null 2>&1; then
    ps -eo pid=,args= 2>/dev/null | while read -r pid args; do
      [ -n "${pid:-}" ] || continue
      [ "$pid" = "$$" ] && continue
      case "$args" in
        *"$BIN_DIR/lumen"*|*"$BIN_DIR/lumenlance"*|*"$LINK_DIR/lumen"*|*"$LINK_DIR/lumenlance"*)
          kill "$pid" 2>/dev/null || true
          ;;
      esac
    done
  fi
}

fetch_file() {
  url="$1"
  dest="$2"
  tok="${LUMEN_GITHUB_TOKEN:-${GITHUB_TOKEN:-}}"
  if command -v curl >/dev/null 2>&1; then
    if [ -n "$tok" ]; then
      curl -fsSL -H "Authorization: Bearer $tok" -o "$dest" "$url"
    else
      curl -fsSL -o "$dest" "$url"
    fi
  elif command -v wget >/dev/null 2>&1; then
    if [ -n "$tok" ]; then
      wget -q --header="Authorization: Bearer $tok" -O "$dest" "$url"
    else
      wget -q -O "$dest" "$url"
    fi
  else
    echo "error: neither curl nor wget was found; install curl or wget first" >&2
    exit 1
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | awk '{print $1}'
  else
    return 1
  fi
}

verify_sha256_if_listed() {
  sums_file="$1"
  asset_name="$2"
  target_file="$3"
  [ -f "$sums_file" ] || return 0
  expected="$(awk -v a="$asset_name" '{f=$2; sub(/^\*/, "", f); sub(/^.*\//, "", f); if (f == a) { print tolower($1); exit }}' "$sums_file")"
  [ -n "$expected" ] || return 0
  if actual="$(sha256_of "$target_file")"; then
    actual_lower="$(printf '%s' "$actual" | tr '[:upper:]' '[:lower:]')"
    if [ "$actual_lower" != "$expected" ]; then
      echo "error: SHA-256 verification failed for $asset_name (expected $expected, got $actual_lower)" >&2
      return 1
    fi
    echo "SHA-256 verified ($asset_name)."
  fi
}

find_local_bin() {
  name="$1"
  subpath="$2"
  alt="${subpath#*/}"
  for base in "." ".." "$(dirname "$0")" "$(dirname "$0")/.."; do
    for rel in "$subpath" "$alt"; do
      for prof in release debug; do
        cand="$base/$rel/target/$prof/$name"
        if [ -f "$cand" ]; then
          printf '%s' "$cand"
          return 0
        fi
      done
    done
  done
  return 1
}

find_clang() {
  if [ -x "$ROOT_DIR/llvm/bin/clang" ]; then
    printf '%s' "$ROOT_DIR/llvm/bin/clang"
    return 0
  fi
  for name in clang clang-21 clang-20 clang-19 clang-18 clang-17 clang-16; do
    if command -v "$name" >/dev/null 2>&1; then
      command -v "$name"
      return 0
    fi
  done
  for ver in 21 20 19 18 17 16; do
    cand="/usr/lib/llvm-$ver/bin/clang"
    if [ -x "$cand" ]; then
      printf '%s' "$cand"
      return 0
    fi
  done
  return 1
}

install_llvm_bundle() {
  LLVM_ASSET="lumen-llvm-$ARCH-linux-gnu.tar.gz"
  LLVM_TGZ="$TMP_DIR/$LLVM_ASSET"
  LLVM_STAGE="$TMP_DIR/llvm-extract"
  LLVM_DEST="$ROOT_DIR/llvm"
  HAVE_TGZ=0

  if [ "$USE_LOCAL" -eq 1 ]; then
    for base in "." ".." "$(dirname "$0")" "$(dirname "$0")/.."; do
      cand="$base/lumen-llvm/dist/$LLVM_ASSET"
      if [ -f "$cand" ]; then
        cp -f "$cand" "$LLVM_TGZ"
        HAVE_TGZ=1
        echo "Using local LLVM bundle ($cand)..."
        break
      fi
    done
  fi

  if [ "$HAVE_TGZ" -eq 0 ]; then
    if [ "$LLVM_TAG" = "latest" ]; then
      LLVM_URL="https://github.com/$LLVM_REPO/releases/latest/download/$LLVM_ASSET"
    else
      LLVM_URL="https://github.com/$LLVM_REPO/releases/download/$LLVM_TAG/$LLVM_ASSET"
    fi
    echo "Downloading $LLVM_ASSET ($LLVM_TAG)..."
    if fetch_file "$LLVM_URL" "$LLVM_TGZ" 2>/dev/null; then
      if fetch_file "${LLVM_URL}.sha256" "${LLVM_TGZ}.sha256" 2>/dev/null; then
        if ! verify_sha256_if_listed "${LLVM_TGZ}.sha256" "$LLVM_ASSET" "$LLVM_TGZ"; then
          echo "warning: bundled LLVM checksum failed; falling back to system toolchain." >&2
          rm -f "$LLVM_TGZ"
          return 1
        fi
      fi
      HAVE_TGZ=1
    else
      echo "warning: bundled LLVM archive unavailable at $LLVM_URL; falling back to system toolchain." >&2
      return 1
    fi
  fi

  mkdir -p "$LLVM_STAGE"
  if ! tar -xzf "$LLVM_TGZ" -C "$LLVM_STAGE" 2>/dev/null; then
    echo "warning: failed to extract $LLVM_ASSET; falling back to system toolchain." >&2
    return 1
  fi

  LLVM_SRC=""
  if [ -x "$LLVM_STAGE/bin/clang" ]; then
    LLVM_SRC="$LLVM_STAGE"
  else
    for d in "$LLVM_STAGE"/*; do
      if [ -d "$d" ] && [ -x "$d/bin/clang" ]; then
        LLVM_SRC="$d"
        break
      fi
    done
  fi

  if [ -z "$LLVM_SRC" ]; then
    echo "warning: extracted LLVM bundle missing bin/clang; falling back to system toolchain." >&2
    return 1
  fi

  rm -rf "$LLVM_DEST"
  mv "$LLVM_SRC" "$LLVM_DEST"
  echo "Installed bundled LLVM -> $LLVM_DEST"
  return 0
}

mkdir -p "$BIN_DIR" "$LINK_DIR"
stop_existing

LUMEN_ASSET="lumen-linux-$ARCH"
LANCE_ASSET="lumenlance-linux-$ARCH"

if [ "$USE_LOCAL" -eq 1 ]; then
  echo "Installing Lumen from local workspace ($ARCH)..."
  LOCAL_LUMEN="$(find_local_bin lumen Lumen/compiler || true)"
  [ -n "$LOCAL_LUMEN" ] || {
    echo "error: local lumen binary not found (build with cargo build --release --manifest-path Lumen/compiler/Cargo.toml)" >&2
    exit 1
  }
  cp -f "$LOCAL_LUMEN" "$BIN_DIR/lumen"
  chmod 755 "$BIN_DIR/lumen"
  LOCAL_LANCE="$(find_local_bin lumenlance Lumenlance/server || true)"
  if [ -n "$LOCAL_LANCE" ]; then
    cp -f "$LOCAL_LANCE" "$BIN_DIR/lumenlance"
    chmod 755 "$BIN_DIR/lumenlance"
  fi
else
  if [ "$VERSION" = "latest" ]; then
    BASE_URL="https://github.com/$LUMEN_REPO/releases/latest/download"
    EXT_BASE="https://github.com/$EXT_REPO/releases/latest/download"
  else
    BASE_URL="https://github.com/$LUMEN_REPO/releases/download/$VERSION"
    EXT_BASE="https://github.com/$EXT_REPO/releases/download/$VERSION"
  fi

  echo "Downloading $LUMEN_ASSET ($VERSION)..."
  fetch_file "$BASE_URL/$LUMEN_ASSET" "$TMP_DIR/lumen"
  if fetch_file "$BASE_URL/SHA256SUMS" "$TMP_DIR/SHA256SUMS" 2>/dev/null; then
    verify_sha256_if_listed "$TMP_DIR/SHA256SUMS" "$LUMEN_ASSET" "$TMP_DIR/lumen"
  fi
  mv -f "$TMP_DIR/lumen" "$BIN_DIR/lumen"
  chmod 755 "$BIN_DIR/lumen"

  if fetch_file "$EXT_BASE/$LANCE_ASSET" "$TMP_DIR/lumenlance" 2>/dev/null || fetch_file "$BASE_URL/$LANCE_ASSET" "$TMP_DIR/lumenlance" 2>/dev/null; then
    mv -f "$TMP_DIR/lumenlance" "$BIN_DIR/lumenlance"
    chmod 755 "$BIN_DIR/lumenlance"
  fi
fi

if [ "$WITH_LLVM" -eq 1 ]; then
  if ! install_llvm_bundle; then
    if SYS_CLANG="$(find_clang 2>/dev/null)"; then
      echo "Using system clang ($SYS_CLANG) for native builds."
    else
      echo "Note: install clang and lld (e.g. \`sudo apt install clang lld\`) for native builds."
    fi
  fi
fi

ln -sf "$BIN_DIR/lumen" "$LINK_DIR/lumen"
if [ -f "$BIN_DIR/lumenlance" ]; then
  ln -sf "$BIN_DIR/lumenlance" "$LINK_DIR/lumenlance"
fi

# Ensure ~/.local/bin is in PATH via ~/.profile (idempotent)
case ":${PATH:-}:" in
  *":$LINK_DIR:"*|*":$BIN_DIR:"*) ;;
  *)
    PROFILE="$HOME/.profile"
    touch "$PROFILE"
    if ! grep -F "$LINK_DIR" "$PROFILE" >/dev/null 2>&1; then
      {
        printf '\n# Added by Lumen installer\n'
        printf 'export PATH="%s:$PATH"\n' "$LINK_DIR"
      } >> "$PROFILE"
      echo "Updated $PROFILE with $LINK_DIR on PATH."
    fi
    ;;
esac

if [ "$WITH_EXT" -eq 1 ] && command -v code >/dev/null 2>&1; then
  VSIX_LOCAL=""
  for base in "." ".." "$(dirname "$0")" "$(dirname "$0")/.."; do
    for f in "$base"/Lumen_lang/lumen-lang-*.vsix; do
      [ -f "$f" ] && VSIX_LOCAL="$f"
    done
  done
  if [ "$USE_LOCAL" -eq 1 ] && [ -n "$VSIX_LOCAL" ]; then
    code --install-extension "$VSIX_LOCAL" --force || true
  fi
fi

VER_OUT="$("$BIN_DIR/lumen" version 2>/dev/null || echo "installed")"
echo "Installed Lumen ($VER_OUT) -> $BIN_DIR"
echo "Symlinks: $LINK_DIR/lumen"
if ! find_clang >/dev/null 2>&1; then
  echo "Note: clang not found. Install clang and lld for native builds (\`sudo apt install clang lld\` or equivalent), or re-run with --with-llvm."
fi
echo "Open a new login shell or run: export PATH=\"$LINK_DIR:\$PATH\""
