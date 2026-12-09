#!/usr/bin/env bash
# Removes RemoteLink installed by install.sh. Pairing data is kept unless --purge is given.
set -uo pipefail

systemctl --user disable --now remotelink.service 2>/dev/null || true
rm -f "$HOME/.config/systemd/user/remotelink.service"
systemctl --user daemon-reload 2>/dev/null || true

sudo rm -f /usr/local/bin/remotelink \
    /etc/udev/rules.d/60-remotelink-uinput.rules \
    /etc/modules-load.d/remotelink-uinput.conf \
    /usr/local/share/applications/remotelink.desktop \
    /usr/local/share/icons/hicolor/scalable/apps/remotelink.svg
sudo udevadm control --reload-rules 2>/dev/null || true

if command -v firewall-cmd >/dev/null 2>&1 && sudo firewall-cmd --state >/dev/null 2>&1; then
    sudo firewall-cmd --permanent --remove-port=47800/tcp >/dev/null 2>&1 || true
    sudo firewall-cmd --reload >/dev/null 2>&1 || true
fi
if command -v ufw >/dev/null 2>&1; then sudo ufw delete allow 47800/tcp >/dev/null 2>&1 || true; fi

if [ "${1:-}" = "--purge" ]; then
    rm -rf "$HOME/.config/remotelink" "$HOME/.local/share/remotelink"
    echo "Configuration and trusted phones deleted."
fi
echo "RemoteLink removed."
