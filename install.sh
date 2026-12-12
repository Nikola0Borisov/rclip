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

echo ":: Adding rclip to your app launcher"
mkdir -p ~/.local/share/applications
cp contrib/rclip.desktop ~/.local/share/applications/rclip.desktop

echo ":: Installing systemd user service (not enabled)"
mkdir -p ~/.config/systemd/user
cp contrib/rclip.service ~/.config/systemd/user/rclip.service
systemctl --user daemon-reload

cat <<MSG

Done. Next:
  1. Start it:            rclip start      (pick your screen in the dialog;
                                            tick "Allow a restore token" so it won't ask again)
  2. Hotkey + autostart:  add these to ~/.config/hypr/hyprland.conf
                            exec-once = rclip start
                            bind = ALT, F10, exec, rclip save
  3. Settings window:     rclip settings   (or "rclip" in your app launcher, or the tray icon)
Clips go to ~/Videos/Clips.
MSG
