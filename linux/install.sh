#!/bin/sh
# Builds the app and installs it for the current user, plus the udev rule
# (needs sudo) that lets it open the receiver without root.
set -eu

cd "$(dirname "$0")/.."

cargo build --release

bin="$HOME/.local/bin/mouse-battery"
install -Dm755 target/release/mouse-battery "$bin"

apps="$HOME/.local/share/applications"
mkdir -p "$apps"
sed "s|^Exec=.*|Exec=\"$bin\"|" linux/attack-shark-x1-battery.desktop > "$apps/attack-shark-x1-battery.desktop"

echo "Installing the udev rule (asks for your password)..."
sudo install -Dm644 linux/70-attack-shark-x1.rules /etc/udev/rules.d/70-attack-shark-x1.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw --action=change

echo
echo "Installed $bin"
echo "Start it from the app menu (Attack Shark X1 Battery) or run: $bin"
if [ "${XDG_CURRENT_DESKTOP:-}" != "${XDG_CURRENT_DESKTOP#*GNOME}" ] &&
    ! gnome-extensions list --enabled 2>/dev/null | grep -q appindicatorsupport; then
    echo
    echo "GNOME needs the AppIndicator extension to show tray icons:"
    echo "  sudo dnf install gnome-shell-extension-appindicator"
    echo "  gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com"
    echo "(log out and back in if the icon does not appear)"
fi
