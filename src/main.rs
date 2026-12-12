mod config;
mod pipeline;
mod portal;
mod ring;
mod save;

use anyhow::{Context, Result, anyhow, bail};
use config::Config;
use gst::prelude::*;
use ring::Ring;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const HELP: &str = "\
rclip - always-on replay buffer for Linux (Wayland/PipeWire)

USAGE:
  rclip [run]            Start recording into the rolling buffer (foreground)
  rclip run --test       Same, but with a test pattern instead of the screen
  rclip save [SECONDS]   Save the buffer (or just the last SECONDS) to an .mp4
  rclip length SECONDS   Change the buffer length while running
  rclip status           Show what the recorder is doing
  rclip quit             Stop the recorder
  rclip reset-source     Forget the remembered screen, ask again next start
  rclip config           Print the config file path

Bind `rclip save` to a key in your compositor, e.g. in hyprland.conf:
  bind = ALT, F10, exec, rclip save
";

fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("rclip.sock")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("run");
    let result = match cmd {
        "run" | "daemon" => run(args.iter().any(|a| a == "--test")),
        "save" | "clip" => client(&format!("save {}", args.get(1).map(String::as_str).unwrap_or(""))),
        "length" => match args.get(1) {
            Some(n) => client(&format!("length {n}")),
            None => Err(anyhow!("usage: rclip length SECONDS")),
        },
        "status" => client("status"),
        "quit" | "stop" => client("quit"),
        "reset-source" => {
            config::clear_restore_token();
            println!("Forgot the remembered screen. Restart rclip to pick again.");
            Ok(())
        }
        "config" => {
            println!("{}", config::config_path().display());
            Ok(())
        }
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            Ok(())
        }
        other => Err(anyhow!("unknown command '{other}'\n\n{HELP}")),
    };
    if let Err(e) = result {
        eprintln!("rclip: {e:#}");
        std::process::exit(1);
    }
}

fn client(line: &str) -> Result<()> {
    let mut s = UnixStream::connect(socket_path())
        .context("rclip is not running (start it with `rclip` or `systemctl --user start rclip`)")?;
    writeln!(s, "{}", line.trim())?;
    let mut reply = String::new();
    BufReader::new(s).read_line(&mut reply)?;
    let reply = reply.trim();
    if let Some(err) = reply.strip_prefix("ERR ") {
        bail!("{err}");
    }
    println!("{}", reply.strip_prefix("OK ").unwrap_or(reply));
    Ok(())
}

fn notify(cfg: &Config, title: &str, body: &str) {
    if !cfg.notify {
        return;
    }
    let _ = std::process::Command::new("notify-send")
        .args(["-a", "rclip", "-i", "media-record", "-t", "3000", title, body])
        .spawn();
}

struct Shared {
    cfg: Config,
    ring: Arc<Mutex<Ring>>,
    encoder: String,
    has_audio: bool,
    saving: Mutex<()>,
}

fn run(test: bool) -> Result<()> {
    let cfg = Config::load()?;
    gst::init()?;

    let sock = socket_path();
    if UnixStream::connect(&sock).is_ok() {
        bail!("rclip is already running");
    }
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).with_context(|| format!("binding {}", sock.display()))?;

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
    let built = pipeline::build(&cfg, source, ring.clone())?;
    eprintln!(
        "rclip: recording, {}s buffer, {} fps, {} kbps, encoder {}, audio {}",
        cfg.clip_seconds,
        cfg.fps,
        cfg.bitrate_kbps,
        built.encoder,
        if built.has_audio { "on" } else { "off" }
    );

    let shared = Arc::new(Shared {
        cfg: cfg.clone(),
        ring,
        encoder: built.encoder.clone(),
        has_audio: built.has_audio,
        saving: Mutex::new(()),
    });

    let pipeline = built.pipeline;
    pipeline
        .set_state(gst::State::Playing)
        .context("could not start the capture pipeline")?;

    // Control socket.
    {
        let shared = shared.clone();
        let pipeline = pipeline.clone();
        std::thread::Builder::new().name("ipc".into()).spawn(move || {
            for conn in listener.incoming().flatten() {
                let shared = shared.clone();
                let pipeline = pipeline.clone();
                std::thread::spawn(move || handle(conn, &shared, &pipeline));
            }
        })?;
    }

    notify(&cfg, "rclip is recording", &format!("Last {}s are kept. Run `rclip save` to clip.", cfg.clip_seconds));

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

fn handle(conn: UnixStream, shared: &Shared, pipeline: &gst::Pipeline) {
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
                Err(e) => {
                    notify(&shared.cfg, "rclip: clip failed", &format!("{e:#}"));
                    format!("ERR {e:#}")
                }
            }
        }
        "length" => match parts.next().and_then(|s| s.parse::<u32>().ok()) {
            Some(n) if (5..=600).contains(&n) => {
                shared.ring.lock().unwrap().set_seconds(n);
                format!("OK buffer length set to {n}s (until restart; edit the config to keep it)")
            }
            _ => "ERR length must be 5..600 seconds".into(),
        },
        "status" => {
            let r = shared.ring.lock().unwrap();
            format!(
                "OK recording | encoder {} | audio {} | buffer {:.1}s of {}s | {} MB in RAM",
                shared.encoder,
                if shared.has_audio { "on" } else { "off" },
                r.duration().mseconds() as f64 / 1000.0,
                r.keep.seconds(),
                (r.video.bytes() + r.audio.bytes()) / 1_000_000
            )
        }
        "quit" => {
            let _ = (&conn).write_all(b"OK stopping\n");
            pipeline.send_event(gst::event::Eos::new());
            // pipewiresrc may not forward EOS promptly; make sure we exit.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(2));
                let _ = std::fs::remove_file(socket_path());
                std::process::exit(0);
            });
            return;
        }
        other => format!("ERR unknown command '{other}'"),
    };
    let _ = (&conn).write_all(format!("{reply}\n").as_bytes());
}

fn do_save(shared: &Shared, secs: Option<u32>) -> Result<String> {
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
