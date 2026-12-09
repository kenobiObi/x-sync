#!/usr/bin/env bash
# Removes x-sync installed by install.sh. Pairing data is kept unless --purge is given.
set -uo pipefail

systemctl --user disable --now xsync.service 2>/dev/null || true
rm -f "$HOME/.config/systemd/user/xsync.service"
systemctl --user daemon-reload 2>/dev/null || true

sudo rm -f /usr/local/bin/xsync \
    /etc/udev/rules.d/60-xsync-uinput.rules \
    /etc/modules-load.d/xsync-uinput.conf \
    /usr/local/share/applications/xsync.desktop \
    /usr/local/share/icons/hicolor/scalable/apps/xsync.svg
sudo udevadm control --reload-rules 2>/dev/null || true

if command -v firewall-cmd >/dev/null 2>&1 && sudo firewall-cmd --state >/dev/null 2>&1; then
    sudo firewall-cmd --permanent --remove-port=47800/tcp >/dev/null 2>&1 || true
    sudo firewall-cmd --reload >/dev/null 2>&1 || true
fi
if command -v ufw >/dev/null 2>&1; then sudo ufw delete allow 47800/tcp >/dev/null 2>&1 || true; fi

if [ "${1:-}" = "--purge" ]; then
    rm -rf "$HOME/.config/xsync" "$HOME/.local/share/xsync"
    echo "Configuration and trusted phones deleted."
fi
echo "x-sync removed."
