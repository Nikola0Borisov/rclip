mod config;
mod daemon;
mod gui;
mod pipeline;
mod portal;
mod ring;
mod save;
mod tray;

use anyhow::{Context, Result, anyhow, bail};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const HELP: &str = "\
rclip - always-on replay buffer for Linux (Wayland/PipeWire)

USAGE:
  rclip start            Start the recorder in the background (no terminal needed)
  rclip settings         Open the settings window
  rclip save [SECONDS]   Save the buffer (or just the last SECONDS) to an .mp4
  rclip status           Show what the recorder is doing
  rclip restart          Restart the recorder (applies config changes)
  rclip quit             Stop the recorder
  rclip length SECONDS   Change the buffer length until restart
  rclip run [--test]     Run the recorder in this terminal (--test: test pattern)
  rclip reset-source     Forget the remembered screen, ask again next start
  rclip config           Print the config file path
  rclip log              Print the background log file path

Bind `rclip save` to a key in your compositor, e.g. in hyprland.conf:
  bind = ALT, F10, exec, rclip save
";

pub fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("rclip.sock")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("start");
    let result = match cmd {
        "run" | "daemon" => daemon::run(args.iter().any(|a| a == "--test")),
        "start" => start_background(),
        "settings" | "gui" => gui::run(),
        "save" | "clip" => client_print(&format!(
            "save {}",
            args.get(1).map(String::as_str).unwrap_or("")
        )),
        "length" => match args.get(1) {
            Some(n) => client_print(&format!("length {n}")),
            None => Err(anyhow!("usage: rclip length SECONDS")),
        },
        "status" => client_print("status"),
        "restart" => client_print("restart"),
        "quit" | "stop" => client_print("quit"),
        "reset-source" => {
            config::clear_restore_token();
            println!("Forgot the remembered screen. Restart rclip to pick again.");
            Ok(())
        }
        "config" => {
            println!("{}", config::config_path().display());
            Ok(())
        }
        "log" => {
            println!("{}", config::log_path().display());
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

/// Send one command to the running recorder and return its reply.
pub fn send(line: &str) -> Result<String> {
    let mut s = UnixStream::connect(socket_path())
        .context("rclip is not running (start it with `rclip start`)")?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(90)))?;
    writeln!(s, "{}", line.trim())?;
    let mut reply = String::new();
    BufReader::new(s).read_line(&mut reply)?;
    let reply = reply.trim();
    if let Some(err) = reply.strip_prefix("ERR ") {
        bail!("{err}");
    }
    Ok(reply.strip_prefix("OK ").unwrap_or(reply).to_string())
}

pub fn is_running() -> bool {
    UnixStream::connect(socket_path()).is_ok()
}

fn client_print(line: &str) -> Result<()> {
    println!("{}", send(line)?);
    Ok(())
}

/// Spawn `rclip run` detached from the terminal, logging to a file.
pub fn start_background() -> Result<()> {
    if is_running() {
        println!("rclip is already running. `rclip status` shows what it's doing.");
        return Ok(());
    }
    let log = config::log_path();
    if let Some(d) = log.parent() {
        std::fs::create_dir_all(d)?;
    }
    let out = std::fs::File::create(&log)?;
    let err = out.try_clone()?;
    let exe = std::env::current_exe()?;
    Command::new(exe)
        .arg("run")
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0)
        .spawn()
        .context("starting the recorder")?;
    // Give it a moment so `rclip status` works right after.
    for _ in 0..30 {
        if is_running() {
            println!(
                "rclip is recording in the background. Log: {}",
                log.display()
            );
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!(
        "rclip is starting in the background (a screen picker may be open). Log: {}",
        log.display()
    );
    Ok(())
}
