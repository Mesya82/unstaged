# Unstaged

Unstaged is a desktop Git client for reviewing local changes on Linux and Windows. The Windows app also opens WSL worktrees.

- Review staged, unstaged, and untracked changes in a split or inline diff.
- Comment on files or lines and copy the review as Markdown.
- Highlight code and Ctrl-click to jump to definitions in TypeScript, Angular, C#, and Rust. [Language pack setup](https://github.com/Mesya82/unstaged/tree/main/packs)

## Download and run

Choose the package for your desktop from [GitHub Releases](https://github.com/Mesya82/unstaged/releases).

### Linux x64

The Linux preview targets **Ubuntu 24.04 LTS on x86-64** with an X11 or Wayland desktop, Git and a working Vulkan driver. Bazzite x86-64 users can try the same build in Desktop Mode. Bazzite testing is pending.

#### Install with curl

Run this in a desktop terminal as your regular user.

```sh
curl -fsSL https://raw.githubusercontent.com/Mesya82/unstaged/main/install.sh | sh
```

The [installer](https://github.com/Mesya82/unstaged/blob/main/install.sh) verifies the SHA-256 checksum for the version pinned in the script, installs under `~/.local/opt/unstaged-linux-x64` and creates a shortcut in `~/.local/bin` if the name is available. It needs no sudo access.

Follow the printed launch command or run `~/.local/opt/unstaged-linux-x64/unstaged` directly. Pass a worktree path as the first argument to open it immediately.

#### Ubuntu dependencies

On Ubuntu, install Git, desktop fonts and the runtime libraries with the following command.

```sh
sudo apt install git libc6 libgcc-s1 libxcb1 libxkbcommon0 libxkbcommon-x11-0 libwayland-client0 libvulkan1 fonts-dejavu-core
```

#### Manual download

Download `unstaged-linux-x64.tar.gz`. From the download directory, extract the archive and launch Unstaged.

```sh
tar -xzf unstaged-linux-x64.tar.gz
./unstaged-linux-x64/unstaged
```

Choose **Open folder** or pass a local worktree path as the first argument. For portable syntax highlighting, put the optional `unstaged-*-wasm.zip` files in `unstaged-linux-x64/language-packs/` and restart the app. Leave the ZIPs intact.

### Windows x64

Extract `unstaged-windows-x64.zip` and open `unstaged.exe`. Install Git in the environment where the worktree lives.

## Build from source

Build with `cargo build --locked`. [Contributing](https://github.com/Mesya82/unstaged/blob/main/CONTRIBUTING.md) · [GPLv3 only](LICENSE)
