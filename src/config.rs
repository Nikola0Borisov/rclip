use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// User settings, stored in ~/.config/rclip/config.toml.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// How many seconds the rolling buffer keeps (10..=600).
    pub clip_seconds: u32,
    /// Output frame rate.
    pub fps: u32,
    /// Video bitrate in kbit/s.
    pub bitrate_kbps: u32,
    /// Seconds between keyframes. Clips start on a keyframe, so a clip can be
    /// up to this much longer than `clip_seconds`.
    pub keyframe_interval_secs: u32,
    /// "auto", "nvenc", "vaapi" or "x264".
    pub encoder: String,
    /// Where clips are written. "~" is expanded.
    pub output_dir: String,
    /// Record desktop/game audio (default output's monitor).
    pub system_audio: bool,
    /// Record the microphone, mixed into the same audio track.
    pub microphone: bool,
    /// PulseAudio/PipeWire source name for the mic. Empty = default input.
    pub mic_device: String,
    /// Draw the mouse cursor into the video.
    pub show_cursor: bool,
    /// Send a desktop notification when a clip is saved.
    pub notify: bool,
    /// Scale the output down to this height (keeps aspect). 0 = native.
    pub max_height: u32,
    /// "auto" (try zero-copy GPU capture, fall back to CPU), "gpu" or "cpu".
    pub capture: String,
    /// Show a tray icon while recording.
    pub tray: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            clip_seconds: 30,
            fps: 60,
            bitrate_kbps: 20_000,
            keyframe_interval_secs: 1,
            encoder: "auto".into(),
            output_dir: "~/Videos/Clips".into(),
            system_audio: true,
            microphone: false,
            mic_device: String::new(),
            show_cursor: true,
            notify: true,
            max_height: 0,
            capture: "auto".into(),
            tray: true,
        }
    }
}

pub fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("~/.config"))
        .join("rclip/config.toml")
}

fn state_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("rclip")
}

pub fn log_path() -> PathBuf {
    state_dir().join("rclip.log")
}

pub fn restore_token_path() -> PathBuf {
    state_dir().join("restore_token")
}

pub fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(p)
}

impl Config {
    /// Loads the config, writing a commented default file on first run.
    pub fn load() -> Result<Self> {
        let path = config_path();
        if !path.exists() {
            let cfg = Config::default();
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            cfg.save()?;
            eprintln!("rclip: wrote default config to {}", path.display());
            return Ok(cfg);
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Config =
            toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        cfg.clip_seconds = cfg.clip_seconds.clamp(5, 600);
        cfg.fps = cfg.fps.clamp(10, 240);
        cfg.keyframe_interval_secs = cfg.keyframe_interval_secs.clamp(1, 10);
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let body = format!(
            "# rclip settings. Edit with `rclip settings`, or by hand and then `rclip restart`.\n{}",
            toml::to_string_pretty(self)?
        );
        std::fs::write(&path, body).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    pub fn output_dir(&self) -> PathBuf {
        expand_tilde(&self.output_dir)
    }
}

pub fn load_restore_token() -> Option<String> {
    std::fs::read_to_string(restore_token_path())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn save_restore_token(token: &str) {
    let p = restore_token_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, token);
}

pub fn clear_restore_token() {
    let _ = std::fs::remove_file(restore_token_path());
}
