#!/bin/sh
set -eu

install_unstaged() {
    if [ "$(uname -sm)" != "Linux x86_64" ]; then
        echo "Unstaged requires Linux x86-64." >&2
        exit 1
    fi

    version=v0.1.0-beta.2
    sha256=642fa0dfe6e66fec6ce2434c33f752134b589505a146345aeeaec04a59a10283
    package=unstaged-linux-x64
    dest="$HOME/.local/opt/$package"
    bin="$HOME/.local/bin/unstaged"

    mkdir -p "$HOME/.local/opt" "$HOME/.local/bin"
    tmp=$(mktemp -d "$HOME/.local/opt/.unstaged.XXXXXXXX")
    trap 'rm -rf "$tmp"' EXIT
    cd "$tmp"

    echo "Downloading Unstaged $version..."
    curl -fsSL --proto '=https' "https://github.com/Mesya82/unstaged/releases/download/$version/$package.tar.gz" -o "$package.tar.gz"
    printf '%s  %s\n' "$sha256" "$package.tar.gz" | sha256sum -c -
    tar -xzf "$package.tar.gz"
    test -x "$package/unstaged"

    mkdir -p "$dest"
    mv -f "$package"/* "$dest/"
    if [ ! -e "$bin" ] && [ ! -L "$bin" ]; then
        ln -s "$dest/unstaged" "$bin"
    fi

    if [ "$(command -v unstaged || true)" -ef "$dest/unstaged" ]; then
        echo "Installed $version. Run unstaged to open it."
    else
        echo "Installed $version. Run ~/.local/opt/$package/unstaged to open it."
    fi
}

install_unstaged
