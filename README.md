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
cd ~/Projects/rclip
bash install.sh
```

This installs the GStreamer packages with pacman, builds with
`cargo install --path .`, links `rclip` into `/usr/local/bin` (so fish and
Hyprland binds can find it), adds an **rclip** entry to your app launcher, and
drops a systemd user unit (not enabled).

Packages it needs: `gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad
gst-plugins-ugly gst-libav gst-plugin-pipewire libnotify`, plus a portal
backend such as `xdg-desktop-portal-hyprland`.

To update after pulling new code, run `bash install.sh` again, then `rclip restart`.

## Running it in the background (no terminal)

`rclip start` launches the recorder detached from the terminal and returns
right away. You can close the terminal and it keeps recording. Output goes
to a log file (`rclip log` prints where).

The first time, a screen-share picker pops up. Pick your monitor and tick
**Allow a restore token** so it never asks again.

### Start it automatically at login (pick one)

**Hyprland (recommended).** Add to `~/.config/hypr/hyprland.conf`:

```
exec-once = rclip start
bind = ALT, F10, exec, rclip save
bind = ALT SHIFT, F10, exec, rclip save 10
bind = ALT CTRL, F10, exec, rclip settings
```

**systemd user service.** Only if your session starts
`graphical-session.target` (KDE, GNOME, or Hyprland via uwsm):

```sh
systemctl --user enable --now rclip
```

**KDE.** System Settings → Autostart → Add → `rclip start`. Then
System Settings → Shortcuts → Add New → Command → `rclip save` for the hotkey.

### Controlling it

- **Tray icon**: left-click opens settings. The right-click menu has Save
  clip, Save last 10s, Open clips folder, Settings, and Quit. It needs a tray
  in your bar (Waybar `tray` module, Quickshell SystemTray, or KDE/GNOME).
- **Settings window**: `rclip settings`, or "rclip" in your app launcher.
- **Terminal**:

| Command | What it does |
|---|---|
| `rclip start` | Start recording in the background |
| `rclip save [SECONDS]` | Save the buffer, or only the last SECONDS |
| `rclip status` | Encoder, capture path, audio, buffer fill, RAM use |
| `rclip settings` | Open the settings window |
| `rclip restart` | Restart the recorder to apply config changes |
| `rclip quit` | Stop |
| `rclip length SECONDS` | Change buffer length until restart |
| `rclip run [--test]` | Run in this terminal (`--test`: test pattern) |
| `rclip reset-source` | Forget the chosen screen |
| `rclip log` | Path of the background log |

## Settings

Change them in `rclip settings` (clip length applies right away; everything
else when you press **Save & restart recorder**), or edit
`~/.config/rclip/config.toml` and run `rclip restart`:

```toml
clip_seconds = 30            # buffer length, 5..600
fps = 60
bitrate_kbps = 20000         # ~75 MB of RAM for 30s
keyframe_interval_secs = 1   # clips start on a keyframe, so may run up to +1s
encoder = "auto"             # auto | nvenc | vaapi | x264
capture = "auto"             # auto | gpu | cpu
output_dir = "~/Videos/Clips"
system_audio = true          # default output's monitor
microphone = false           # mixed into the same track
mic_device = ""              # pactl list short sources; empty = default
show_cursor = true
notify = true
tray = true
max_height = 0               # e.g. 1080 to downscale a 1440p/4K screen
```

`encoder = "auto"` tries NVENC (`nvh264enc`), then VA-API (`vah264enc`), then x264.

## Game FPS and performance

On Wayland the compositor has to copy every captured frame for the recorder.
Two things in rclip keep that cheap:

1. **Capture rate cap.** rclip asks the portal for frames no faster than its
   own `fps` (60 by default). Without that, xdg-desktop-portal-hyprland grabs
   up to 120 frames a second. On a high-refresh monitor that's a lot of extra
   compositor work, all thrown away.
2. **Zero-copy GPU capture** (`capture = "auto"`). Frames stay on the GPU as
   DMA-BUFs and go straight to NVENC (via OpenGL) or VA-API. The older path
   made the compositor read every frame back into system RAM. That stalls the
   GPU, which can tank a VSync'd game. If the GPU path fails to start, rclip
   falls back to the CPU path by itself. `rclip status` shows which one is in use.

If a game still drops frames while rclip runs:

- Check `rclip status`. If it says `capture cpu`, try `capture = "gpu"` and
  `rclip restart`, then read `rclip log` for the reason it fails.
- Lower `fps` to 30 or set `max_height = 1080` to test whether capture load is the cause.
- Optional: cap the portal for every app in `~/.config/hypr/xdph.conf`:
  ```
  screencopy {
      max_fps = 60
      allow_token_by_default = true
  }
  ```
- `rclip quit` and compare. If FPS is the same without rclip, it's not rclip.

## Troubleshooting

- **`Unknown command: rclip`**: `sudo ln -sf ~/.cargo/bin/rclip /usr/local/bin/rclip`
- **"portal ScreenCast is not available"**: install and run your portal
  backend (`xdg-desktop-portal-hyprland`), then log out and in.
- **No audio**: `pactl get-default-sink` should name your speakers/headset;
  rclip records that sink's monitor.
- **No tray icon**: your bar needs a StatusNotifierItem tray. Everything else
  works without it.
- Debug logs: `rclip quit; GST_DEBUG=2 rclip run`.

## Code map

- `src/portal.rs`: screen-share permission, returns the PipeWire fd + node
- `src/pipeline.rs`: capture → encode → appsink, GPU/CPU paths, encoder auto-pick
- `src/ring.rs`: the rolling buffer, trimmed by timestamp on keyframe boundaries
- `src/save.rs`: snapshot → mp4 without re-encoding
- `src/daemon.rs`: recorder process, control socket, GPU→CPU fallback, restart
- `src/tray.rs`: tray icon (ksni)
- `src/gui.rs`: settings window (egui)
- `src/main.rs`: CLI, `rclip start`
