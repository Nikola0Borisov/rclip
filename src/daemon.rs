//! The recorder process: portal → pipeline → ring buffer, plus the control
//! socket and tray icon.

use crate::config::{self, Config};
use crate::ring::Ring;
use crate::{pipeline, portal, save, socket_path};
use anyhow::{Context, Result, anyhow, bail};
use gst::prelude::*;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Shared {
    pub cfg: Config,
    pub ring: Arc<Mutex<Ring>>,
    pub encoder: String,
    pub has_audio: bool,
    pub gpu: bool,
    pub pipeline: gst::Pipeline,
    saving: Mutex<()>,
}

pub fn notify(cfg: &Config, title: &str, body: &str) {
    if !cfg.notify {
        return;
    }
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "rclip", "-i", "media-record", "-t", "3000", title, body])
        .spawn();
}

/// Wait until the first encoded video frame lands in the ring, or fail.
fn wait_first_frame(p: &gst::Pipeline, ring: &Mutex<Ring>, timeout: Duration) -> Result<()> {
    let bus = p.bus().unwrap();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !ring.lock().unwrap().video.pkts.is_empty() {
            return Ok(());
        }
        if let Some(msg) = bus.timed_pop_filtered(
            gst::ClockTime::from_mseconds(100),
            &[gst::MessageType::Error],
        ) && let gst::MessageView::Error(e) = msg.view()
        {
            bail!("{} ({})", e.error(), e.debug().map(|d| d.to_string()).unwrap_or_default());
        }
    }
    bail!("no video frames after {}s", timeout.as_secs())
}

fn start_pipeline(
    cfg: &Config,
    source: pipeline::VideoSource,
    ring: &Arc<Mutex<Ring>>,
) -> Result<pipeline::Built> {
    let want_gpu = cfg.capture != "cpu";
    let built = pipeline::build(cfg, source, ring.clone(), want_gpu)?;
    if !built.gpu {
        built.pipeline.set_state(gst::State::Playing).context("could not start capture")?;
        return Ok(built);
    }
    let gpu_try = built
        .pipeline
        .set_state(gst::State::Playing)
        .map_err(|e| anyhow!("{e}"))
        .and_then(|_| wait_first_frame(&built.pipeline, ring, Duration::from_secs(8)));
    match gpu_try {
        Ok(()) => Ok(built),
        Err(e) => {
            let _ = built.pipeline.set_state(gst::State::Null);
            if cfg.capture == "gpu" {
                bail!("GPU capture failed: {e:#}");
            }
            eprintln!("rclip: zero-copy GPU capture didn't work ({e:#}); using CPU copy path");
            {
                let mut r = ring.lock().unwrap();
                r.video.pkts.clear();
                r.audio.pkts.clear();
            }
            let built = pipeline::build(cfg, source, ring.clone(), false)?;
            built.pipeline.set_state(gst::State::Playing).context("could not start capture")?;
            Ok(built)
        }
    }
}

pub fn run(test: bool) -> Result<()> {
    let cfg = Config::load()?;
    gst::init()?;

    let sock = socket_path();
    if UnixStream::connect(&sock).is_ok() {
        bail!("rclip is already running");
    }
    let _ = std::fs::remove_file(&sock);
    let listener =
        UnixListener::bind(&sock).with_context(|| format!("binding {}", sock.display()))?;

    std::fs::create_dir_all(cfg.output_dir())
        .with_context(|| format!("creating {}", cfg.output_dir().display()))?;

    // Keep the portal fd alive for the whole run.
    let (source, _capture) = if test {
        (pipeline::VideoSource::Test, None)
    } else {
        eprintln!("rclip: asking the desktop portal for screen access...");
        let cap = portal::open(config::load_restore_token(), cfg.show_cursor)?;
        eprintln!(
            "rclip: got PipeWire node {} {}",
            cap.node_id,
            cap.size.map(|(w, h)| format!("({w}x{h})")).unwrap_or_default()
        );
        (
            pipeline::VideoSource::Portal {
                fd: cap.fd.as_raw_fd(),
                node_id: cap.node_id,
            },
            Some(cap),
        )
    };

    let ring = Arc::new(Mutex::new(Ring::new(cfg.clip_seconds)));
    let built = start_pipeline(&cfg, source, &ring)?;
    eprintln!(
        "rclip: recording, {}s buffer, {} fps, {} kbps, encoder {}, capture {}, audio {}",
        cfg.clip_seconds,
        cfg.fps,
        cfg.bitrate_kbps,
        built.encoder,
        if built.gpu { "gpu zero-copy" } else { "cpu copy" },
        if built.has_audio { "on" } else { "off" }
    );

    let shared = Arc::new(Shared {
        cfg: cfg.clone(),
        ring,
        encoder: built.encoder.clone(),
        has_audio: built.has_audio,
        gpu: built.gpu,
        pipeline: built.pipeline.clone(),
        saving: Mutex::new(()),
    });

    // Control socket.
    {
        let shared = shared.clone();
        std::thread::Builder::new().name("ipc".into()).spawn(move || {
            for conn in listener.incoming().flatten() {
                let shared = shared.clone();
                std::thread::spawn(move || handle(conn, &shared));
            }
        })?;
    }

    let _tray = if cfg.tray {
        crate::tray::spawn(shared.clone())
    } else {
        None
    };

    notify(
        &cfg,
        "rclip is recording",
        &format!("The last {}s are kept. Press your clip key to save.", cfg.clip_seconds),
    );

    let pipeline = built.pipeline;
    let bus = pipeline.bus().unwrap();
    let mut result = Ok(());
    for msg in bus.iter_timed(gst::ClockTime::NONE) {
        match msg.view() {
            gst::MessageView::Eos(_) => break,
            gst::MessageView::Error(e) => {
                result = Err(anyhow!(
                    "pipeline error from {}: {} ({})",
                    msg.src().map(|s| s.path_string().to_string()).unwrap_or_default(),
                    e.error(),
                    e.debug().map(|d| d.to_string()).unwrap_or_default()
                ));
                break;
            }
            gst::MessageView::Warning(w) => {
                eprintln!("rclip: warning: {} ({:?})", w.error(), w.debug());
            }
            _ => {}
        }
    }
    let _ = pipeline.set_state(gst::State::Null);
    let _ = std::fs::remove_file(&sock);
    result
}

pub fn status(shared: &Shared) -> String {
    let r = shared.ring.lock().unwrap();
    format!(
        "recording | encoder {} | capture {} | audio {} | buffer {:.1}s of {}s | {} MB in RAM",
        shared.encoder,
        if shared.gpu { "gpu" } else { "cpu" },
        if shared.has_audio { "on" } else { "off" },
        r.duration().mseconds() as f64 / 1000.0,
        r.keep.seconds(),
        (r.video.bytes() + r.audio.bytes()) / 1_000_000
    )
}

pub fn shutdown(shared: &Shared) -> ! {
    let _ = shared.pipeline.set_state(gst::State::Null);
    let _ = std::fs::remove_file(socket_path());
    std::process::exit(0)
}

/// Replace this process with a fresh `rclip run` (same PID, so systemd is
/// happy). Picks up config changes; the saved restore token skips the picker.
pub fn restart(shared: &Shared) -> ! {
    let _ = shared.pipeline.set_state(gst::State::Null);
    let _ = std::fs::remove_file(socket_path());
    let exe = std::env::current_exe().unwrap_or_else(|_| "rclip".into());
    let args: Vec<String> = std::env::args().skip(1).collect();
    let err = std::process::Command::new(exe).args(args).exec();
    eprintln!("rclip: restart failed: {err}");
    std::process::exit(1)
}

fn handle(conn: UnixStream, shared: &Arc<Shared>) {
    let mut line = String::new();
    let mut reader = BufReader::new(&conn);
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let reply = match parts.next().unwrap_or("") {
        "save" => {
            let secs = parts.next().and_then(|s| s.parse::<u32>().ok());
            match do_save(shared, secs) {
                Ok(msg) => format!("OK {msg}"),
                Err(e) => format!("ERR {e:#}"),
            }
        }
        "length" => match parts.next().and_then(|s| s.parse::<u32>().ok()) {
            Some(n) if (5..=600).contains(&n) => {
                shared.ring.lock().unwrap().set_seconds(n);
                format!("OK buffer length set to {n}s")
            }
            _ => "ERR length must be 5..600 seconds".into(),
        },
        "status" => format!("OK {}", status(shared)),
        "quit" | "restart" => {
            let restart = line.trim() == "restart";
            let _ = (&conn).write_all(if restart { b"OK restarting\n" } else { b"OK stopping\n" });
            drop(conn);
            if restart {
                self::restart(shared)
            } else {
                shutdown(shared)
            }
        }
        other => format!("ERR unknown command '{other}'"),
    };
    let _ = (&conn).write_all(format!("{reply}\n").as_bytes());
}

pub fn do_save(shared: &Shared, secs: Option<u32>) -> Result<String> {
    let res = save_inner(shared, secs);
    if let Err(e) = &res {
        notify(&shared.cfg, "rclip: clip failed", &format!("{e:#}"));
    }
    res
}

fn save_inner(shared: &Shared, secs: Option<u32>) -> Result<String> {
    // One save at a time; recording keeps going meanwhile.
    let _guard = shared.saving.lock().unwrap();
    let snap = shared.ring.lock().unwrap().snapshot(secs);
    let stem = chrono::Local::now().format("clip_%Y-%m-%d_%H-%M-%S").to_string();
    let dir = shared.cfg.output_dir();
    std::fs::create_dir_all(&dir)?;
    let mut path = dir.join(format!("{stem}.mp4"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}_{n}.mp4"));
        n += 1;
    }
    let dur = save::write_mp4(snap, &path)?;
    let msg = format!(
        "saved {:.1}s to {}",
        dur.mseconds() as f64 / 1000.0,
        path.display()
    );
    eprintln!("rclip: {msg}");
    notify(&shared.cfg, "Clip saved", &path.display().to_string());
    Ok(msg)
}
