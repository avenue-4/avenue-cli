#!/bin/sh
# Installs the Avenue 4 creator CLI (`avenue`) to ~/.avenue/bin.
#   curl -fsSL https://avenue4.dev/cli/install.sh | sh
# Environment: AVENUE_CLI_BASE_URL (default https://avenue4.dev/cli/latest/), AVENUE_INSTALL_DIR (default ~/.avenue/bin).
set -eu

BASE_URL="${AVENUE_CLI_BASE_URL:-https://avenue4.dev/cli/latest/}"
case "$BASE_URL" in */) ;; *) BASE_URL="$BASE_URL/" ;; esac
INSTALL_DIR="${AVENUE_INSTALL_DIR:-$HOME/.avenue/bin}"

fail() { echo "avenue install: $*" >&2; exit 1; }

os=$(uname -s)
arch=$(uname -m)
case "$arch" in
  arm64|aarch64) arch=aarch64 ;;
  x86_64|amd64) arch=x86_64 ;;
  *) fail "unsupported CPU architecture: $arch" ;;
esac
case "$os" in
  Darwin) target="$arch-apple-darwin" ;;
  Linux) target="$arch-unknown-linux-musl" ;;
  *) fail "unsupported OS: $os (on Windows use install.ps1)" ;;
esac

if command -v curl >/dev/null 2>&1; then
  fetch() { curl -fsSL "$1" -o "$2"; }
elif command -v wget >/dev/null 2>&1; then
  fetch() { wget -q "$1" -O "$2"; }
else
  fail "curl or wget is required"
fi

if command -v sha256sum >/dev/null 2>&1; then
  sha256() { sha256sum "$1" | cut -d' ' -f1; }
elif command -v shasum >/dev/null 2>&1; then
  sha256() { shasum -a 256 "$1" | cut -d' ' -f1; }
else
  fail "sha256sum or shasum is required to verify the download"
fi

archive="avenue-$target.tar.gz"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "Downloading $BASE_URL$archive"
fetch "$BASE_URL$archive" "$tmp/$archive" || fail "download failed: $BASE_URL$archive"
fetch "$BASE_URL$archive.sha256" "$tmp/$archive.sha256" || fail "download failed: $BASE_URL$archive.sha256"

expected=$(cut -d' ' -f1 < "$tmp/$archive.sha256" | tr -d '\r\n' | tr 'A-F' 'a-f')
actual=$(sha256 "$tmp/$archive")
[ -n "$expected" ] || fail "empty checksum file"
[ "$expected" = "$actual" ] || fail "SHA-256 mismatch for $archive (expected $expected, got $actual)"

tar -xzf "$tmp/$archive" -C "$tmp"
bin=$(find "$tmp" -type f -name avenue | head -n 1)
[ -n "$bin" ] || fail "the archive holds no 'avenue' binary"

mkdir -p "$INSTALL_DIR"
chmod 755 "$bin"
mv -f "$bin" "$INSTALL_DIR/avenue"
echo "Installed $("$INSTALL_DIR/avenue" --version) to $INSTALL_DIR/avenue"

case ":$PATH:" in
  *":$INSTALL_DIR:"*) ;;
  *)
    echo
    echo "Add it to your PATH, e.g. in ~/.zshrc or ~/.bashrc:"
    echo "  export PATH=\"$INSTALL_DIR:\$PATH\""
    ;;
esac
