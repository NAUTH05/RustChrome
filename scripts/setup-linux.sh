#!/usr/bin/env bash
# RustChrome 0.2.5 setup for Linux x86_64. Verifies the published checksum.
set -euo pipefail

VERSION="0.2.5"
REPO="RustChrome/RustChrome"
BASE="https://github.com/${REPO}/releases/download/v${VERSION}"
NAME="rustchrome-${VERSION}-x86_64-linux"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Downloading RustChrome ${VERSION}..."
curl -fsSL "${BASE}/${NAME}.tar.gz" -o "${TMP}/${NAME}.tar.gz"
curl -fsSL "${BASE}/${NAME}.tar.gz.sha256" -o "${TMP}/${NAME}.tar.gz.sha256"

(cd "$TMP" && sha256sum -c "${NAME}.tar.gz.sha256")

DEST="${XDG_DATA_HOME:-$HOME/.local/share}/rustchrome/app-${VERSION}"
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
mkdir -p "$DEST" "$BIN"
tar xzf "${TMP}/${NAME}.tar.gz" -C "$TMP"
cp -a "${TMP}/${NAME}/." "$DEST/"
ln -sfn "${DEST}/rustchrome" "${BIN}/rustchrome"

mkdir -p "${XDG_DATA_HOME:-$HOME/.local/share}/applications"
cat > "${XDG_DATA_HOME:-$HOME/.local/share}/applications/rustchrome.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=RustChrome
Exec=${BIN}/rustchrome %U
Icon=web-browser
Terminal=false
Categories=Network;WebBrowser;
EOF

echo "RustChrome ${VERSION} installed to ${DEST}"
echo "Run: ${BIN}/rustchrome"
