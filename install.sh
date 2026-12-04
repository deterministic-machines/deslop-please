#!/bin/sh
# Installs deslop-please from the binaries on its GitHub releases, for a
# machine without a Rust toolchain:
#
#   curl -fsSL https://raw.githubusercontent.com/deterministic-machines/deslop-please/main/install.sh | sh
#
# DESLOP_PLEASE_VERSION picks the release (`0.2.0`), the latest by default.
# DESLOP_PLEASE_INSTALL_DIR is where the binary goes, `~/.local/bin` by default.

# All in a function, so a download cut short runs nothing.
main() {
    set -eu
    repo=https://github.com/deterministic-machines/deslop-please
    name=deslop-please

    target=$(target)
    downloader
    version=${DESLOP_PLEASE_VERSION:-}
    if [ -z "$version" ]; then
        # The latest release redirects to its tag's page.
        page=$(latest "$repo/releases/latest") || page=
        case $page in
            */releases/tag/v*) version=${page##*/tag/} ;;
            *) fail "cannot find the latest release at $repo/releases" ;;
        esac
    fi
    version=${version#v}
    dir=${DESLOP_PLEASE_INSTALL_DIR:-$HOME/.local/bin}

    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM

    archive=$name-$target-v$version.tar.gz
    url=$repo/releases/download/v$version/$archive
    say "downloading $url"
    fetch "$url" "$tmp/$archive" || fail "cannot download $url"
    fetch "$url.sha256" "$tmp/$archive.sha256" || fail "cannot download $url.sha256"
    # The `.sha256` file is the hash, then the archive's name.
    expected=$(cut -d ' ' -f 1 "$tmp/$archive.sha256")
    actual=$(sha256 "$tmp/$archive")
    [ "$actual" = "$expected" ] || fail "$archive has checksum $actual, not $expected"

    tar -xzf "$tmp/$archive" -C "$tmp" "$name"
    mkdir -p "$dir"
    # Copied beside the old one and renamed over it, so the binary at its
    # path is never half written.
    cp "$tmp/$name" "$dir/.$name.new"
    chmod 755 "$dir/.$name.new"
    mv -f "$dir/.$name.new" "$dir/$name"
    say "installed $version at $dir/$name"
    case :$PATH: in
        *":$dir:"*) ;;
        *) say "$dir is not on PATH; add it with: export PATH=\"$dir:\$PATH\"" ;;
    esac
}

say() {
    echo "$name: $*"
}

fail() {
    say "$*" >&2
    exit 1
}

# The release's target for this machine: what release.yml builds.
target() {
    os=$(uname -s)
    cpu=$(uname -m)
    # A shell under Rosetta says x86_64 on an Apple Silicon Mac.
    if [ "$os-$cpu" = Darwin-x86_64 ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null)" = 1 ]; then
        cpu=arm64
    fi
    case $os-$cpu in
        Linux-x86_64 | Linux-amd64) echo x86_64-unknown-linux-musl ;;
        Linux-aarch64 | Linux-arm64) echo aarch64-unknown-linux-musl ;;
        Darwin-arm64 | Darwin-aarch64) echo aarch64-apple-darwin ;;
        *) fail "no prebuilt binary for $os on $cpu; build it with: cargo install $name" ;;
    esac
}

# Defines `fetch URL FILE`, and `latest URL` for where URL redirects to.
downloader() {
    if command -v curl >/dev/null 2>&1; then
        fetch() { curl -fsSL --proto '=https' -o "$2" "$1"; }
        latest() { curl -fsSLI --proto '=https' -o /dev/null -w '%{url_effective}' "$1"; }
    elif command -v wget >/dev/null 2>&1; then
        # The checksum comes from the same server, so it only means something
        # over a connection whose certificate is checked.
        if wget --help 2>&1 | grep -q BusyBox; then
            fail "BusyBox wget does not check TLS certificates; install curl"
        fi
        fetch() { wget -q --https-only -O "$2" "$1"; }
        latest() {
            # Its log says `Location: URL [following]`.
            wget -S --spider "$1" 2>&1 | sed -n 's/^ *[Ll]ocation: *\([^ ]*\).*/\1/p' | tail -n 1
        }
    else
        fail "needs curl or wget to download"
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        fail "needs sha256sum or shasum to check the download"
    fi
}

main "$@"
