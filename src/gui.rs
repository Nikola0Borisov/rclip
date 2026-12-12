//! Settings window (egui). Talks to the recorder over the control socket and
//! edits ~/.config/rclip/config.toml.

use crate::config::Config;
use anyhow::{Result, anyhow};
use eframe::egui;
use std::time::{Duration, Instant};

pub fn run() -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("rclip")
            .with_app_id("rclip")
            .with_inner_size([460.0, 640.0])
            .with_min_inner_size([380.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native("rclip", options, Box::new(|_cc| Ok(Box::new(App::new()))))
        .map_err(|e| anyhow!("could not open the settings window: {e}"))
}

struct App {
    cfg: Config,
    saved_cfg: Config,
    status: Option<String>,
    last_poll: Instant,
    message: String,
}

impl App {
    fn new() -> Self {
        let cfg = Config::load().unwrap_or_default();
        let mut app = Self {
            saved_cfg: cfg.clone(),
            cfg,
            status: None,
            last_poll: Instant::now() - Duration::from_secs(10),
            message: String::new(),
        };
        app.poll();
        app
    }

    fn poll(&mut self) {
        self.status = crate::send("status").ok();
        self.last_poll = Instant::now();
    }

    fn dirty(&self) -> bool {
        toml::to_string(&self.cfg).ok() != toml::to_string(&self.saved_cfg).ok()
    }

    fn save_config(&mut self) -> bool {
        match self.cfg.save() {
            Ok(()) => {
                self.saved_cfg = self.cfg.clone();
                true
            }
            Err(e) => {
                self.message = format!("Couldn't save settings: {e:#}");
                false
            }
        }
    }
}

fn combo<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, options: &[(T, &str)]) {
    let current = options
        .iter()
        .find(|(v, _)| v == value)
        .map(|(_, l)| l.to_string())
        .unwrap_or_else(|| "Custom".into());
    egui::ComboBox::from_id_salt(id)
        .selected_text(current)
        .show_ui(ui, |ui| {
            for (v, label) in options {
                ui.selectable_value(value, *v, *label);
            }
        });
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if self.last_poll.elapsed() > Duration::from_secs(1) {
            self.poll();
        }
        ui.ctx().request_repaint_after(Duration::from_secs(1));

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("rclip");

                // ---------- recorder ----------
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    match &self.status {
                        Some(s) => {
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(
                                    egui::vec2(12.0, 12.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter().circle_filled(
                                    r.center(),
                                    5.0,
                                    egui::Color32::from_rgb(220, 60, 60),
                                );
                                ui.label("Recording");
                            });
                            ui.small(s.trim_start_matches("recording | "));
                            ui.horizontal(|ui| {
                                if ui.button("Save clip now").clicked() {
                                    self.message = match crate::send("save") {
                                        Ok(m) => m,
                                        Err(e) => format!("{e:#}"),
                                    };
                                }
                                if ui.button("Stop recorder").clicked() {
                                    let _ = crate::send("quit");
                                    self.message = "Recorder stopped.".into();
                                    std::thread::sleep(Duration::from_millis(300));
                                    self.poll();
                                }
                            });
                        }
                        None => {
                            ui.label("Recorder is not running.");
                            if ui.button("Start recorder").clicked() {
                                self.message = match crate::start_background() {
                                    Ok(()) => {
                                        "Starting… pick your screen if a dialog opens.".into()
                                    }
                                    Err(e) => format!("{e:#}"),
                                };
                            }
                        }
                    }
                    if ui.button("Open clips folder").clicked() {
                        let _ = std::fs::create_dir_all(self.cfg.output_dir());
                        let _ = std::process::Command::new("xdg-open")
                            .arg(self.cfg.output_dir())
                            .spawn();
                    }
                });

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Clip").strong());
                egui::Grid::new("clip")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Clip length");
                        let r = ui.add(
                            egui::Slider::new(&mut self.cfg.clip_seconds, 5..=300).suffix(" s"),
                        );
                        if r.drag_stopped() || (r.changed() && !r.dragged()) {
                            // Applies live, no restart needed.
                            let _ = crate::send(&format!("length {}", self.cfg.clip_seconds));
                        }
                        ui.end_row();

                        ui.label("Save to");
                        ui.text_edit_singleline(&mut self.cfg.output_dir);
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Video").strong());
                egui::Grid::new("video")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Frame rate");
                        combo(
                            ui,
                            "fps",
                            &mut self.cfg.fps,
                            &[
                                (30, "30 fps"),
                                (60, "60 fps"),
                                (90, "90 fps"),
                                (120, "120 fps"),
                                (144, "144 fps"),
                            ],
                        );
                        ui.end_row();

                        ui.label("Resolution");
                        combo(
                            ui,
                            "res",
                            &mut self.cfg.max_height,
                            &[
                                (0, "Native"),
                                (1440, "1440p"),
                                (1080, "1080p"),
                                (720, "720p"),
                            ],
                        );
                        ui.end_row();

                        ui.label("Quality");
                        combo(
                            ui,
                            "bitrate",
                            &mut self.cfg.bitrate_kbps,
                            &[
                                (8_000, "Low (8 Mbps)"),
                                (15_000, "Medium (15 Mbps)"),
                                (20_000, "High (20 Mbps)"),
                                (40_000, "Very high (40 Mbps)"),
                                (80_000, "Insane (80 Mbps)"),
                            ],
                        );
                        ui.end_row();

                        ui.label("Bitrate");
                        ui.add(
                            egui::Slider::new(&mut self.cfg.bitrate_kbps, 2_000..=100_000)
                                .logarithmic(true)
                                .suffix(" kbps"),
                        );
                        ui.end_row();

                        ui.label("Encoder");
                        let mut enc = self.cfg.encoder.clone();
                        egui::ComboBox::from_id_salt("enc")
                            .selected_text(&enc)
                            .show_ui(ui, |ui| {
                                for (v, l) in [
                                    ("auto", "auto"),
                                    ("nvenc", "nvenc (NVIDIA)"),
                                    ("vaapi", "vaapi (AMD / Intel)"),
                                    ("x264", "x264 (CPU)"),
                                ] {
                                    ui.selectable_value(&mut enc, v.to_string(), l);
                                }
                            });
                        self.cfg.encoder = enc;
                        ui.end_row();

                        ui.label("Capture");
                        let mut cap = self.cfg.capture.clone();
                        egui::ComboBox::from_id_salt("cap")
                            .selected_text(&cap)
                            .show_ui(ui, |ui| {
                                for (v, l) in [
                                    ("auto", "auto"),
                                    ("gpu", "gpu (zero-copy)"),
                                    ("cpu", "cpu (most compatible)"),
                                ] {
                                    ui.selectable_value(&mut cap, v.to_string(), l);
                                }
                            });
                        self.cfg.capture = cap;
                        ui.end_row();

                        ui.label("Keyframe every");
                        ui.add(
                            egui::Slider::new(&mut self.cfg.keyframe_interval_secs, 1..=5)
                                .suffix(" s"),
                        );
                        ui.end_row();

                        ui.label("");
                        ui.checkbox(&mut self.cfg.show_cursor, "Show mouse cursor");
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Audio").strong());
                ui.checkbox(&mut self.cfg.system_audio, "Desktop / game audio");
                ui.checkbox(&mut self.cfg.microphone, "Microphone");
                if self.cfg.microphone {
                    ui.horizontal(|ui| {
                        ui.label("Mic device");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.cfg.mic_device)
                                .hint_text("default (see: pactl list short sources)"),
                        );
                    });
                }

                ui.add_space(8.0);
                ui.label(egui::RichText::new("App").strong());
                ui.checkbox(&mut self.cfg.tray, "Tray icon");
                ui.checkbox(&mut self.cfg.notify, "Notification when a clip is saved");

                ui.add_space(8.0);
                ui.label(egui::RichText::new("Hotkey").strong());
                ui.label("Add this to ~/.config/hypr/hyprland.conf:");
                ui.code("bind = ALT, F10, exec, rclip save");

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let dirty = self.dirty();
                    if ui
                        .add_enabled(dirty, egui::Button::new("Save & restart recorder"))
                        .clicked()
                        && self.save_config()
                    {
                        self.message = if self.status.is_some() {
                            match crate::send("restart") {
                                Ok(_) => "Saved. Recorder restarted with the new settings.".into(),
                                Err(e) => format!("Saved, but restart failed: {e:#}"),
                            }
                        } else {
                            "Saved.".into()
                        };
                    }
                    if ui.add_enabled(dirty, egui::Button::new("Revert")).clicked() {
                        self.cfg = self.saved_cfg.clone();
                    }
                    if dirty {
                        ui.small("unsaved changes");
                    }
                });

                if !self.message.is_empty() {
                    ui.add_space(6.0);
                    ui.label(&self.message);
                }
            });
        });
    }
}
