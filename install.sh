#!/bin/sh
# Installs the app_image_installer binary from the GitHub releases.
#
#   curl -fsSL https://raw.githubusercontent.com/Drew-Chase/app_image_installer/master/install.sh | sh
#
# Options (pass them after `sh -s --` when piping):
#   --version <TAG>   Install this release tag instead of the latest release.
#   --dir <DIR>       Install into DIR. Default: ~/.local/bin, or
#                     /usr/local/bin when run as root.
#   -h, --help        Show this help.
#
# The same settings can be given as environment variables:
# APP_IMAGE_INSTALLER_VERSION and APP_IMAGE_INSTALLER_DIR.
#
# The download is checked against the release's SHA256SUMS before anything is
# installed. Nothing outside the install directory is changed.

set -eu

REPO="Drew-Chase/app_image_installer"
BIN="app_image_installer"
# Overridable for mirrors and for testing the script against local files.
RELEASES_URL="${APP_IMAGE_INSTALLER_RELEASES_URL:-https://github.com/$REPO/releases}"
API_URL="https://api.github.com/repos/$REPO/releases/latest"

version="${APP_IMAGE_INSTALLER_VERSION:-}"
install_dir="${APP_IMAGE_INSTALLER_DIR:-}"

say() {
    printf '%s\n' "$*"
}

fail() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

usage() {
    cat <<EOF
Installs the $BIN binary from https://github.com/$REPO/releases.

Usage: install.sh [--version <TAG>] [--dir <DIR>]

  --version <TAG>   Install this release tag instead of the latest release.
  --dir <DIR>       Install into DIR. Default: ~/.local/bin, or /usr/local/bin
                    when run as root.
  -h, --help        Show this help.

Environment: APP_IMAGE_INSTALLER_VERSION, APP_IMAGE_INSTALLER_DIR.
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        --version)
            [ $# -ge 2 ] || fail "--version needs a release tag, e.g. --version v0.1.0"
            version="$2"
            shift 2
            ;;
        --version=*)
            version="${1#*=}"
            shift
            ;;
        --dir)
            [ $# -ge 2 ] || fail "--dir needs a directory"
            install_dir="$2"
            shift 2
            ;;
        --dir=*)
            install_dir="${1#*=}"
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            fail "unknown option '$1' (see --help)"
            ;;
    esac
done

# Downloads $1 to the file $2.
fetch() {
    if command -v curl > /dev/null 2>&1; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif command -v wget > /dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        fail "curl or wget is needed to download $BIN"
    fi
}

[ "$(uname -s)" = "Linux" ] || fail "$BIN only runs on Linux (this is $(uname -s))"

case "$(uname -m)" in
    x86_64 | amd64) arch="x86_64" ;;
    aarch64 | arm64) arch="aarch64" ;;
    *) fail "there is no prebuilt $BIN for $(uname -m); build it from source with: cargo install --git https://github.com/$REPO" ;;
esac

if [ -z "$install_dir" ]; then
    if [ "$(id -u)" -eq 0 ]; then
        install_dir="/usr/local/bin"
    else
        [ -n "${HOME:-}" ] || fail "HOME isn't set; pass --dir"
        install_dir="$HOME/.local/bin"
    fi
fi

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' INT TERM

if [ -z "$version" ]; then
    fetch "$API_URL" "$tmp/latest.json" || fail "can't look up the latest release of $REPO"
    version="$(sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' "$tmp/latest.json" | head -n 1)"
    [ -n "$version" ] || fail "can't find the latest release of $REPO; pass --version"
fi

asset="$BIN-$(printf '%s' "$version" | tr '/' '-')-$arch-linux"
say "Downloading $BIN $version for $arch"
fetch "$RELEASES_URL/download/$version/$asset.tar.gz" "$tmp/$asset.tar.gz" \
    || fail "can't download $asset.tar.gz from release $version"
fetch "$RELEASES_URL/download/$version/SHA256SUMS" "$tmp/SHA256SUMS" \
    || fail "can't download SHA256SUMS from release $version"

expected="$(awk -v f="$asset.tar.gz" '$2 == f || $2 == "*" f { print $1 }' "$tmp/SHA256SUMS")"
[ -n "$expected" ] || fail "SHA256SUMS has no entry for $asset.tar.gz"
if command -v sha256sum > /dev/null 2>&1; then
    actual="$(sha256sum "$tmp/$asset.tar.gz" | awk '{ print $1 }')"
elif command -v shasum > /dev/null 2>&1; then
    actual="$(shasum -a 256 "$tmp/$asset.tar.gz" | awk '{ print $1 }')"
else
    fail "sha256sum or shasum is needed to verify the download"
fi
[ "$actual" = "$expected" ] || fail "checksum mismatch for $asset.tar.gz (expected $expected, got $actual)"

tar -xzf "$tmp/$asset.tar.gz" -C "$tmp"
[ -f "$tmp/$asset/$BIN" ] || fail "the archive doesn't contain $BIN"

mkdir -p "$install_dir" 2> /dev/null || fail "can't create $install_dir; run with sudo or pass --dir"
[ -w "$install_dir" ] || fail "can't write to $install_dir; run with sudo or pass --dir"

# Copy next to the target, then rename, so an existing binary is replaced atomically.
cp "$tmp/$asset/$BIN" "$install_dir/.$BIN.new"
chmod 755 "$install_dir/.$BIN.new"
mv -f "$install_dir/.$BIN.new" "$install_dir/$BIN"

say "Installed $("$install_dir/$BIN" --version) to $install_dir/$BIN"

case ":${PATH:-}:" in
    *":$install_dir:"*) ;;
    *)
        say ""
        say "$install_dir isn't on your PATH. Add this to your shell profile:"
        say "  export PATH=\"$install_dir:\$PATH\""
        ;;
esac
