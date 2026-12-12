//! Tray icon (StatusNotifierItem): works with Waybar, Quickshell, KDE, and
//! GNOME with the AppIndicator extension.

use crate::daemon::{self, Shared};
use ksni::blocking::TrayMethods;
use std::sync::Arc;

pub struct RclipTray {
    shared: Arc<Shared>,
}

fn open_settings() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("settings").spawn();
    }
}

fn save_async(shared: &Arc<Shared>, secs: Option<u32>) {
    let shared = shared.clone();
    std::thread::spawn(move || {
        let _ = daemon::do_save(&shared, secs);
    });
}

impl ksni::Tray for RclipTray {
    fn id(&self) -> String {
        "rclip".into()
    }
    fn title(&self) -> String {
        "rclip".into()
    }
    fn icon_name(&self) -> String {
        "media-record".into()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "rclip".into(),
            description: daemon::status(&self.shared),
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        open_settings();
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let secs = self.shared.ring.lock().unwrap().keep.seconds();
        vec![
            StandardItem {
                label: format!("Save clip (last {secs}s)"),
                icon_name: "media-record".into(),
                activate: Box::new(|t: &mut Self| save_async(&t.shared, None)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Save last 10s".into(),
                activate: Box::new(|t: &mut Self| save_async(&t.shared, Some(10))),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open clips folder".into(),
                icon_name: "folder-videos".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = std::process::Command::new("xdg-open")
                        .arg(t.shared.cfg.output_dir())
                        .spawn();
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Settings…".into(),
                icon_name: "preferences-system".into(),
                activate: Box::new(|_| open_settings()),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit rclip".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| daemon::shutdown(&t.shared)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn spawn(shared: Arc<Shared>) -> Option<ksni::blocking::Handle<RclipTray>> {
    match (RclipTray { shared }).assume_sni_available(true).spawn() {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("rclip: no tray icon ({e})");
            None
        }
    }
}
