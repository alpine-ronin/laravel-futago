#!/bin/sh
#
# Installs the futago binary for this system, checked against its SHA-256, in ~/.local/bin. Commands still run from
# a clone of the repository (see docs/usage.md).
#
#   curl -fsSL https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/install.sh | sh                  latest release
#   curl -fsSL https://raw.githubusercontent.com/alpine-ronin/laravel-futago/main/install.sh | sh -s -- 0.1.1     a given release
#
# The version can also come from FUTAGO_VERSION; FUTAGO_INSTALL_DIR=/usr/local/bin installs elsewhere. Running the
# script again updates futago.

set -eu

repository=alpine-ronin/laravel-futago
directory=${FUTAGO_INSTALL_DIR:-"$HOME/.local/bin"}
version=${1:-${FUTAGO_VERSION:-latest}}

case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) echo "No futago binary for $(uname -s).: build it with cargo (see docs/usage.md)." >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    aarch64 | arm64) arch=aarch64 ;;
    *) echo "No futago binary for $(uname -m): build it with cargo (see docs/usage.md)." >&2; exit 1 ;;
esac

asset="futago-$os-$arch"
case "$version" in
    latest) url="https://github.com/$repository/releases/latest/download/$asset" ;;
    v*) url="https://github.com/$repository/releases/download/$version/$asset" ;;
    *) url="https://github.com/$repository/releases/download/v$version/$asset" ;;
esac

temporary=$(mktemp -d)
trap 'rm -rf "$temporary"' EXIT

echo "Downloading $url"
curl -fsSL -o "$temporary/$asset" "$url" || {
    echo "No futago binary at $url: is $version a release of https://github.com/$repository/releases?" >&2
    exit 1
}
curl -fsSL -o "$temporary/$asset.sha256" "$url.sha256"

cd "$temporary"
if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c "$asset.sha256" >/dev/null
else
    shasum -a 256 -c "$asset.sha256" >/dev/null
fi
cd - >/dev/null

mkdir -p "$directory"
mv "$temporary/$asset" "$directory/futago"
chmod +x "$directory/futago"
# macOS: a downloaded file is quarantined until approved; this one was checked above.
if [ "$os" = macos ]; then
    xattr -d com.apple.quarantine "$directory/futago" 2>/dev/null || true
fi

echo "Installed futago $version in $directory/futago"
case ":$PATH:" in
    *":$directory:"*) ;;
    *) echo "Add $directory to your PATH, for example: echo 'export PATH=\"$directory:\$PATH\"' >> ~/.profile" ;;
esac
