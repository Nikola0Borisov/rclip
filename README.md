# rclip

An always-on replay buffer for Linux, like Medal's instant clips. It records
your screen all the time, keeps only the last N seconds of **encoded** video in
RAM, and writes them to an `.mp4` when you press a hotkey. No re-encoding on
save, so clips appear in under a second.

Built for Arch / CachyOS on Wayland (Hyprland, KDE, GNOME), NVIDIA or AMD/Intel.

```
screen (xdg-desktop-portal → PipeWire) ─► H.264 GPU encoder ─┐
desktop audio (+ mic) ─► AAC ─────────────────────────────────┴► ring buffer (last 30s)
                                       `rclip save` (hotkey) ─► mp4mux ─► ~/Videos/Clips/clip_….mp4
```

## Install

```sh
./install.sh
```

That installs the GStreamer packages with pacman, builds with
`cargo install --path .`, and drops a systemd user unit (not enabled).

Packages it needs: `gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad
gst-plugins-ugly gst-libav gst-plugin-pipewire libnotify`, plus a portal
backend such as `xdg-desktop-portal-hyprland`.

## Use

1. Run `rclip` in a terminal. Your desktop's screen-share picker opens: pick
   the monitor. On Hyprland, tick **Allow a restore token** so it won't ask
   again next time.
2. Bind a key. Hyprland (`~/.config/hypr/hyprland.conf`):
   ```
   exec-once = rclip run
   bind = ALT, F10, exec, rclip save
   bind = ALT SHIFT, F10, exec, rclip save 10
   ```
   KDE: System Settings → Shortcuts → Add New → Command → `rclip save`.
3. Press the key. A notification shows the saved file.

| Command | What it does |
|---|---|
| `rclip` / `rclip run` | Start recording (foreground) |
| `rclip save [SECONDS]` | Save the buffer, or only the last SECONDS |
| `rclip length SECONDS` | Change buffer length until restart |
| `rclip status` | Encoder, audio, buffer fill, RAM use |
| `rclip quit` | Stop |
| `rclip reset-source` | Forget the chosen screen |
| `rclip run --test` | Test pattern instead of the screen |

Autostart with systemd instead of `exec-once`:
`systemctl --user enable --now rclip` (needs your compositor to start
`graphical-session.target`, e.g. via uwsm).

## Settings

`~/.config/rclip/config.toml` (created on first run):

```toml
clip_seconds = 30            # buffer length, 5..600
fps = 60
bitrate_kbps = 20000         # ~75 MB of RAM for 30s
keyframe_interval_secs = 1   # clips start on a keyframe, so may run up to +1s
encoder = "auto"             # auto | nvenc | vaapi | x264
output_dir = "~/Videos/Clips"
system_audio = true          # default output's monitor
microphone = false           # mixed into the same track
mic_device = ""              # pactl list short sources; empty = default
show_cursor = true
notify = true
max_height = 0               # e.g. 1080 to downscale a 1440p/4K screen
```

`auto` tries NVENC (`nvh264enc`), then VA-API (`vah264enc`), then x264.

## Troubleshooting

- **"portal ScreenCast is not available"**: install and run your portal
  backend (`xdg-desktop-portal-hyprland`), then log out and in.
- **Black or frozen video on NVIDIA**: make sure `nvidia_drm.modeset=1`
  (CachyOS sets this by default) and you're on a recent xdg-desktop-portal-hyprland.
- **No audio**: `pactl get-default-sink` should name your speakers/headset;
  rclip records that sink's monitor.
- Debug logs: `GST_DEBUG=2 rclip run`.

## Code map

- `src/portal.rs`: screen-share permission, returns the PipeWire fd + node
- `src/pipeline.rs`: capture → encode → appsink, encoder auto-pick
- `src/ring.rs`: the rolling buffer, trimmed by timestamp on keyframe boundaries
- `src/save.rs`: snapshot → mp4 without re-encoding
- `src/main.rs`: CLI, control socket (`$XDG_RUNTIME_DIR/rclip.sock`), notifications

## Next up

GUI settings window (egui) and tray icon, clip list/trim, Wayland
GlobalShortcuts portal so no compositor bind is needed.
