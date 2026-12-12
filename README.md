# rclip

**Instant replay for Linux.** rclip records your screen in the background and
keeps the last 30 seconds in memory. When something cool happens in a game,
press a key and those 30 seconds are saved as an `.mp4`. It works like Medal
or ShadowPlay's instant replay, but it's built for Wayland.

<p align="center"><img src="docs/settings.png" alt="rclip settings window" width="380"></p>

## Features

- **Always-on replay buffer**: 5 to 600 seconds, kept as compressed video in RAM (30s at 20 Mbps is about 75 MB)
- **Hardware encoding**: NVENC (NVIDIA) or VA-API (AMD / Intel), with x264 as a CPU fallback
- **Instant saves**: clips are written without re-encoding, so they appear in under a second
- **Game and mic audio**: records desktop audio, plus your microphone mixed into the same track if you want
- **Wayland native**: captures through xdg-desktop-portal and PipeWire, and works on Hyprland, KDE Plasma and GNOME
- **Low overhead**: zero-copy GPU capture where supported, and only asks the compositor for the frames it needs
- **Tray icon, settings window and notifications**, or drive it entirely from the CLI
- Clips always start on a keyframe, so they never open on a smeared frame

## Requirements

- Linux with a Wayland compositor and an xdg-desktop-portal backend
  (`xdg-desktop-portal-hyprland`, `-kde` or `-gnome`)
- PipeWire (default on modern distros)
- GStreamer 1.22+ with the good, bad and ugly plugins plus libav
- Rust 1.88+ to build

rclip is developed on Arch / CachyOS with Hyprland. Other distros should work
if the same GStreamer plugins are installed.

## Install

### Arch / CachyOS / Manjaro

```sh
git clone https://github.com/Nikola0Borisov/rclip
cd rclip
bash install.sh
```

`install.sh` installs the dependencies with pacman, builds a release binary
with `cargo install`, links it into `/usr/local/bin`, and adds an **rclip**
entry to your app launcher.

### Other distros

Install the equivalent packages, then build:

```sh
# Debian / Ubuntu
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
  gstreamer1.0-libav gstreamer1.0-pipewire libnotify-bin

# Fedora
sudo dnf install gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugins-ugly-free \
  gstreamer1-plugin-libav pipewire-gstreamer libnotify

cargo install --path .
```

## Quick start

```sh
rclip start       # start recording in the background
```

The first time, your desktop's screen-share dialog opens. Pick your monitor.
On Hyprland, tick **Allow a restore token** so it won't ask again.

Then bind a key to `rclip save`. For Hyprland, add this to
`~/.config/hypr/hyprland.conf`:

```ini
exec-once = rclip start                     # start with your session
bind = ALT, F10, exec, rclip save           # save the whole buffer
bind = ALT SHIFT, F10, exec, rclip save 10  # save only the last 10 seconds
bind = ALT CTRL, F10, exec, rclip settings  # open settings
```

For KDE Plasma, go to System Settings → Shortcuts → Add New → Command and
enter `rclip save`. To start rclip at login, add `rclip start` under
System Settings → Autostart.

For GNOME, go to Settings → Keyboard → Custom Shortcuts and add `rclip save`.

Clips are saved to `~/Videos/Clips`.

### Autostart with systemd (alternative)

If your session starts `graphical-session.target` (KDE, GNOME, or Hyprland via uwsm):

```sh
cp contrib/rclip.service ~/.config/systemd/user/
systemctl --user enable --now rclip
```

## Usage

| Command | What it does |
|---|---|
| `rclip start` | Start recording in the background |
| `rclip save [SECONDS]` | Save the buffer, or only the last SECONDS |
| `rclip status` | Show the encoder, capture mode, buffer fill and RAM use |
| `rclip settings` | Open the settings window |
| `rclip restart` | Restart the recorder to apply config changes |
| `rclip quit` | Stop recording |
| `rclip length SECONDS` | Change the buffer length until the next restart |
| `rclip run [--test]` | Run in the foreground (`--test` records a test pattern) |
| `rclip reset-source` | Forget the chosen monitor |
| `rclip log` | Print the path of the background log |

**Tray icon.** Left-click opens settings. The right-click menu has Save clip,
Save last 10s, Open clips folder, Settings and Quit. You need a tray in your
bar for it to show, such as the Waybar `tray` module, Quickshell, KDE, or GNOME
with the AppIndicator extension.

## Configuration

You can change settings in the settings window. The clip length applies
right away. Everything else applies when you click **Save & restart recorder**.

You can also edit `~/.config/rclip/config.toml` directly and then run `rclip restart`:

```toml
clip_seconds = 30            # buffer length, 5..600
fps = 60
bitrate_kbps = 20000
keyframe_interval_secs = 1   # clips start on a keyframe, so they may run up to this much longer
encoder = "auto"             # auto | nvenc | vaapi | x264
capture = "auto"             # auto | gpu | cpu
output_dir = "~/Videos/Clips"
system_audio = true          # records the default output device
microphone = false           # mixed into the same audio track
mic_device = ""              # from `pactl list short sources`; empty = default
show_cursor = true
notify = true
tray = true
max_height = 0               # e.g. 1080 to downscale a 1440p / 4K screen; 0 = native
```

## How it works

```
screen ── portal ── PipeWire ──► H.264 encoder (NVENC / VA-API / x264) ─┐
desktop audio (+ mic) ─────────► AAC encoder ───────────────────────────┴─► ring buffer (last N s)
                                                                              │
                                                  rclip save ─► mp4mux ─► clip_YYYY-MM-DD_HH-MM-SS.mp4
```

1. **Capture.** rclip asks for screen access through `xdg-desktop-portal`
   and receives a PipeWire stream. That's the only way apps are allowed to
   capture the screen on Wayland. A restore token is saved, so the dialog
   appears only once.
2. **Encode first, then buffer.** Raw 1080p60 is about 10 GB per 30 seconds,
   so every frame is compressed on the GPU as it arrives. Only the small
   encoded packets go into the buffer.
3. **Ring buffer.** Packets older than N seconds are dropped one GOP (the
   frames from one keyframe to the next) at a time, so the buffer always
   starts on a keyframe.
4. **Save.** On `rclip save`, the buffered packets are copied out (a cheap
   refcount copy). A separate thread muxes them into an MP4 without
   re-encoding, while recording keeps running.
5. **Control.** The CLI, the tray and the settings window talk to the
   recorder over a Unix socket at `$XDG_RUNTIME_DIR/rclip.sock`.

### Capture modes and performance

On Wayland the compositor hands the recorder a copy of every frame. rclip
keeps that cost low in two ways:

- **It requests only the frames it needs.** rclip asks the portal for at most
  `fps` frames per second. Otherwise `xdg-desktop-portal-hyprland` captures at
  up to 120 fps, which costs GPU time on high-refresh monitors.
- **Zero-copy GPU capture** (`capture = "auto"`). Frames stay on the GPU as
  DMA-BUFs and go straight to NVENC (through OpenGL) or VA-API. That way the
  compositor never has to read them back into system memory.

When the recorder starts, it tries GPU zero-copy first. If that doesn't
produce video, it falls back to CPU copy, and then to CPU copy without the
fps request. `rclip status` shows which one is running.

> The GPU zero-copy path is new and has had little testing so far. If you try
> it, please open an issue with your GPU, driver and compositor, and say
> whether `rclip status` shows `capture gpu`.

If a game loses FPS while rclip is running:

- Lower `fps` to 30 or set `max_height = 1080` and see if it helps.
- On Hyprland, you can cap the portal for every app in `~/.config/hypr/xdph.conf`:
  ```ini
  screencopy {
      max_fps = 60
      allow_token_by_default = true
  }
  ```
- Run `rclip quit` and compare. If FPS stays the same, rclip isn't the cause.

## Troubleshooting

| Problem | Fix |
|---|---|
| `Unknown command: rclip` (fish) | `sudo ln -sf ~/.cargo/bin/rclip /usr/local/bin/rclip` |
| "portal ScreenCast is not available" | Install your portal backend (e.g. `xdg-desktop-portal-hyprland`), then log out and back in |
| No audio in clips | `pactl get-default-sink` should name your speakers or headset; rclip records that device |
| No tray icon | Your bar needs a StatusNotifierItem tray. Everything else works without it |
| Picks the wrong monitor | `rclip reset-source`, then `rclip restart` |
| Anything else | `rclip quit`, then `GST_DEBUG=2 rclip run`, and open an issue with the output |

## Roadmap

- [ ] Hotkey through the GlobalShortcuts portal, so no compositor bind is needed
- [ ] Clip library with trimming in the settings window
- [ ] Separate audio tracks for game and mic
- [ ] HEVC / AV1 encoding
- [ ] AUR package

## Contributing

Issues and pull requests are welcome. To hack on it:

```sh
cargo run -- run --test   # records a test pattern, no portal needed
cargo test
```

Code map:

| File | What's in it |
|---|---|
| `src/portal.rs` | Screen-share permission. Returns the PipeWire fd and node |
| `src/pipeline.rs` | Capture → encode → appsink, the GPU and CPU paths, encoder auto-pick |
| `src/ring.rs` | The rolling buffer, trimmed on keyframe boundaries |
| `src/save.rs` | Snapshot → MP4 without re-encoding |
| `src/daemon.rs` | The recorder process: control socket, capture fallback, restart |
| `src/tray.rs` | Tray icon (StatusNotifierItem via `ksni`) |
| `src/gui.rs` | Settings window (`egui`) |
| `src/main.rs` | CLI and `rclip start` |

## License

[MIT](LICENSE)
