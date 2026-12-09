#!/usr/bin/env bash
# RemoteLink installer for Fedora, Debian and Ubuntu (builds from source).
# Usage: ./install.sh        (run as your normal user, sudo is requested when needed)
set -euo pipefail

if [ "$(id -u)" -eq 0 ]; then
    echo "Run this script as your normal user, not as root (it calls sudo when needed)." >&2
    exit 1
fi

cd "$(dirname "$0")"
MIN_RUST="1.80"

echo "==> Installing build dependencies"
if command -v dnf >/dev/null 2>&1; then
    sudo dnf install -y gcc make curl
elif command -v apt-get >/dev/null 2>&1; then
    sudo apt-get update
    sudo apt-get install -y build-essential pkg-config curl
else
    echo "Unsupported distribution: install gcc, make and curl manually." >&2
fi

version_ge() { [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n1)" = "$2" ]; }

echo "==> Checking the Rust toolchain"
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"
need_rust=1
if command -v cargo >/dev/null 2>&1; then
    current="$(rustc --version | awk '{print $2}')"
    if version_ge "$current" "$MIN_RUST"; then need_rust=0; fi
fi
if [ "$need_rust" -eq 1 ]; then
    echo "Installing Rust with rustup (needs Rust >= $MIN_RUST)"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
    . "$HOME/.cargo/env"
fi

echo "==> Building RemoteLink"
cargo build --release

echo "==> Installing files"
sudo install -Dm755 target/release/remotelink /usr/local/bin/remotelink
sudo install -Dm644 packaging/60-remotelink-uinput.rules /etc/udev/rules.d/60-remotelink-uinput.rules
sudo install -Dm644 packaging/remotelink-uinput.conf /etc/modules-load.d/remotelink-uinput.conf
sudo install -Dm644 packaging/remotelink.desktop /usr/local/share/applications/remotelink.desktop
sudo install -Dm644 packaging/remotelink.svg /usr/local/share/icons/hicolor/scalable/apps/remotelink.svg
sudo sh packaging/post-install-common.sh
if command -v update-desktop-database >/dev/null 2>&1; then sudo update-desktop-database /usr/local/share/applications 2>/dev/null || true; fi

mkdir -p "$HOME/.config/systemd/user"
sed 's|^ExecStart=.*|ExecStart=/usr/local/bin/remotelink daemon|' packaging/remotelink.service \
    > "$HOME/.config/systemd/user/remotelink.service"
systemctl --user daemon-reload
systemctl --user enable --now remotelink.service

echo
echo "RemoteLink is running. Next steps:"
echo "  1. If 'remotelink status' says uinput is NOT accessible, log out and log in again."
echo "  2. Open \"RemoteLink\" from your applications menu (or run: remotelink gui)"
echo "     and use the \"Pair a phone\" page, or run: remotelink pair in a terminal"
