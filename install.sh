#!/usr/bin/env bash
# Installs rclip on Arch / CachyOS.
set -euo pipefail
cd "$(dirname "$0")"

echo ":: Installing runtime + build packages (sudo)"
RUST=""
command -v cargo >/dev/null || RUST="rust"
sudo pacman -S --needed --noconfirm $RUST \
  pkgconf gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
  gst-plugins-ugly gst-libav gst-plugin-pipewire libnotify

if ! pacman -Qq | grep -qE '^xdg-desktop-portal-(hyprland|kde|gnome|wlr)$'; then
  echo "!! No xdg-desktop-portal backend found. On Hyprland: sudo pacman -S xdg-desktop-portal-hyprland"
fi

echo ":: Building (release)"
cargo install --path . --locked --force

echo ":: Linking rclip into /usr/local/bin so every shell and Hyprland binds can find it"
sudo ln -sf "$HOME/.cargo/bin/rclip" /usr/local/bin/rclip

echo ":: Installing systemd user service (not enabled)"
mkdir -p ~/.config/systemd/user
cp contrib/rclip.service ~/.config/systemd/user/rclip.service
systemctl --user daemon-reload

cat <<MSG

Done. Next:
  1. Run it once in a terminal so you can pick your screen:   rclip
     (on Hyprland, tick "Allow a restore token" in the picker so it won't ask again)
  2. Add a hotkey, e.g. in hyprland.conf:  bind = ALT, F10, exec, rclip save
  3. Optional autostart:  systemctl --user enable --now rclip
Clips go to ~/Videos/Clips. Settings: $(echo ~/.config/rclip/config.toml)
MSG
