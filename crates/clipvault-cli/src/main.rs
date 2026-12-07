//! `clipvault` — the command-line controller for the ClipVault daemon.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clipvault_core::ipc::pipe::{self, PipeClient};
use clipvault_core::ipc::{Request, Response};
use clipvault_core::storage::Paths;
use clipvault_core::transform::Transform;

fn usage() -> &'static str {
    "clipvault — clipboard history controller

USAGE
  clipvault <command> [options]

DAEMON
  start                 Launch clipvaultd detached and wait until it answers
  stop                  Ask the running daemon to shut down
  restart               stop + start
  status                Show daemon, storage and event-loop status
  logs [--tail N] [--follow]
                        Print the daemon log (default: last 40 lines)

HISTORY
  list [-n N] [--pinned]            Recent entries
  search <terms> [-n N]             Full-text search (FTS5)
  show <id>                         Show one entry in full
  copy <id>                         Copy a text or image entry to the clipboard
  pin <id> | unpin <id>             Toggle the pin flag
  delete <id>                       Delete one entry
  clear [--keep-pinned]             Delete history (pinned survives with flag)
  pause | resume                    Toggle clipboard monitoring
  transform <id> <operation>        Print a non-destructive transformation
  transforms                        List available transformations

LIBRARIES
  libraries                         List libraries and mark the active one
  use <name>                        Switch the active library
  backup <directory> [--force]      Back up the active library
  restore <directory> <name> [--force]
                                    Restore a backup into a new library

MISC
  autostart on|off|status           Manage HKCU Run registration
  path                              Print ClipVault data directory
  version                           Print CLI and daemon version"
}

fn daemon_exe() -> std::io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "no parent directory"))?;
    let candidate = dir.join("clipvaultd.exe");
    Ok(if candidate.exists() { candidate } else { exe })
}

fn spawn_daemon() -> std::io::Result<u32> {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = daemon_exe()?;
    let child = std::process::Command::new(exe)
        .arg("--daemon")
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(child.id())
}

fn wait_for_daemon(timeout: Duration) -> bool {
    let name = pipe::pipe_name();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pipe::is_running(&name) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

fn call(request: Request) -> Result<Response, String> {
    PipeClient::call(request).map_err(|e| e.to_string())
}

/// Directory holding the active library's database and blobs.
fn active_library_dir(paths: &Paths) -> Result<PathBuf, String> {
    if let Ok(Response::Status(status)) = call(Request::Status) {
        return Ok(paths.library_dir(&status.library));
    }
    Ok(paths.library_dir("default"))
}

fn parse_number(arg: Option<&String>, fallback: usize) -> usize {
    arg.and_then(|v| v.parse::<usize>().ok()).unwrap_or(fallback)
}

fn print_logs(paths: &Paths, tail: usize, follow: bool) -> Result<(), String> {
    let path = paths.log_file();
    let mut file = std::fs::File::open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let read_from = len.saturating_sub(256 * 1024);
    file.seek(SeekFrom::Start(read_from)).map_err(|e| e.to_string())?;
    let mut content = String::new();
    file.read_to_string(&mut content)
        .map_err(|e| e.to_string())?;

    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(tail);
    for line in &lines[start..] {
        println!("{line}");
    }

    if follow {
        let mut position = len;
        loop {
            std::thread::sleep(Duration::from_millis(400));
            let mut file = match std::fs::File::open(&path) {
                Ok(f) => f,
                Err(_) => continue,
            };
            let current = file.metadata().map(|m| m.len()).unwrap_or(0);
            if current < position {
                position = 0; // rotated
            }
            if current > position {
                if file.seek(SeekFrom::Start(position)).is_ok() {
                    let mut chunk = String::new();
                    if file.read_to_string(&mut chunk).is_ok() {
                        print!("{chunk}");
                        use std::io::Write;
                        let _ = std::io::stdout().flush();
                    }
                }
                position = current;
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run_cli(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run_cli(args: Vec<String>) -> Result<(), String> {
    if args.is_empty() {
        println!("{}", usage());
        return Ok(());
    }

    let paths = Paths::from_env();
    let command = args[0].as_str();
    let rest = &args[1..];

    let result: Result<(), String> = match command {
        "help" | "--help" | "-h" => {
            println!("{}", usage());
            Ok(())
        }
        "version" | "--version" => {
            println!("clipvault {}", env!("CARGO_PKG_VERSION"));
            if let Ok(Response::Pong { version, pid }) = call(Request::Ping) {
                println!("daemon running: {version} (pid {pid})");
            } else {
                println!("daemon not running");
            }
            Ok(())
        }
        "path" => {
            println!("{}", paths.root().display());
            Ok(())
        }
        "start" => {
            if pipe::is_running(&pipe::pipe_name()) {
                println!("clipvaultd is already running");
                return Ok(());
            }
            let pid = spawn_daemon().map_err(|e| format!("cannot launch clipvaultd: {e}"))?;
            if wait_for_daemon(Duration::from_secs(8)) {
                println!("clipvaultd started (pid {pid})");
                Ok(())
            } else {
                Err(format!(
                    "clipvaultd (pid {pid}) did not become ready; see {}",
                    paths.log_file().display()
                ))
            }
        }
        "stop" => {
            if !pipe::is_running(&pipe::pipe_name()) {
                println!("clipvaultd is not running");
                return Ok(());
            }
            match call(Request::Shutdown) {
                Ok(_) => {
                    let deadline = Instant::now() + Duration::from_secs(8);
                    while Instant::now() < deadline {
                        if !pipe::is_running(&pipe::pipe_name()) {
                            println!("clipvaultd stopped");
                            return Ok(());
                        }
                        std::thread::sleep(Duration::from_millis(80));
                    }
                    Err("clipvaultd did not stop in time".to_string())
                }
                Err(e) => Err(e),
            }
        }
        "restart" => {
            if pipe::is_running(&pipe::pipe_name()) {
                let _ = call(Request::Shutdown);
                let deadline = Instant::now() + Duration::from_secs(8);
                while Instant::now() < deadline && pipe::is_running(&pipe::pipe_name()) {
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
            let pid = spawn_daemon().map_err(|e| format!("cannot launch clipvaultd: {e}"))?;
            if wait_for_daemon(Duration::from_secs(8)) {
                println!("clipvaultd restarted (pid {pid})");
                Ok(())
            } else {
                Err("clipvaultd did not become ready".to_string())
            }
        }
        "status" | "ping" => match call(Request::Status) {
            Ok(response) => {
                println!("{}", response.summary());
                Ok(())
            }
            Err(_) => {
                println!("clipvaultd is not running");
                println!("data directory: {}", paths.root().display());
                Ok(())
            }
        },
        "logs" => {
            let mut tail = 40usize;
            let mut follow = false;
            let mut iter = rest.iter();
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "--tail" | "-n" => tail = parse_number(iter.next(), 40),
                    "--follow" | "-f" => follow = true,
                    _ => {}
                }
            }
            print_logs(&paths, tail, follow)
        }
        "list" => {
            let mut limit = 20usize;
            let mut pinned = false;
            let mut iter = rest.iter();
            while let Some(flag) = iter.next() {
                match flag.as_str() {
                    "-n" | "--limit" => limit = parse_number(iter.next(), 20),
                    "--pinned" => pinned = true,
                    _ => {}
                }
            }
            call(Request::List {
                search: None,
                limit: limit as u32,
                pinned_only: pinned,
            })
            .map(|r| println!("{}", r.summary()))
        }
        "search" => {
            let mut terms: Vec<&str> = Vec::new();
            let mut limit = 20u32;
            let mut iter = rest.iter();
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "-n" | "--limit" => limit = parse_number(iter.next(), 20) as u32,
                    other => terms.push(other),
                }
            }
            if terms.is_empty() {
                return Err("search needs at least one term".to_string());
            }
            call(Request::List {
                search: Some(terms.join(" ")),
                limit,
                pinned_only: false,
            })
            .map(|r| println!("{}", r.summary()))
        }
        "show" => {
            let id = match rest.first().and_then(|s| s.parse::<i64>().ok()) {
                Some(id) => id,
                None => return Err("show needs an item id".to_string()),
            };
            call(Request::Get { id }).map(|r| println!("{}", r.summary()))
        }
        "copy" => {
            let id = match rest.first().and_then(|s| s.parse::<i64>().ok()) {
                Some(id) => id,
                None => return Err("copy needs an item id".to_string()),
            };
            match call(Request::Get { id }) {
                Ok(Response::Item(Some(item))) => match item.kind {
                    clipvault_core::storage::ClipKind::Image => {
                        let hash = item
                            .blob_hash
                            .ok_or_else(|| format!("item #{id} has no image payload"))?;
                        let dir = active_library_dir(&paths)?;
                        let store = clipvault_core::storage::BlobStore::new(&dir)
                            .map_err(|e| e.to_string())?;
                        let bytes = store.get(&hash).map_err(|e| e.to_string())?;
                        let bitmap = clipvault_core::image::decode_png(&bytes)
                            .map_err(|e| e.to_string())?;
                        clipvault_core::clip::set_image(&bitmap)
                            .map_err(|e| format!("cannot write clipboard: {e}"))?;
                        println!("copied image #{id} ({}×{})", bitmap.width, bitmap.height);
                        Ok(())
                    }
                    clipvault_core::storage::ClipKind::Text => match item.content {
                        Some(text) => {
                            clipvault_core::clip::set_text(&text)
                                .map_err(|e| format!("cannot write clipboard: {e}"))?;
                            println!("copied item #{id} ({} chars)", text.chars().count());
                            Ok(())
                        }
                        None => Err(format!("item #{id} has no text payload")),
                    },
                },
                Ok(Response::Item(None)) => Err(format!("item #{id} not found")),
                Ok(other) => Err(other.summary()),
                Err(e) => Err(e),
            }
        }
        "pin" | "unpin" => {
            let id = match rest.first().and_then(|s| s.parse::<i64>().ok()) {
                Some(id) => id,
                None => return Err("pin/unpin needs an item id".to_string()),
            };
            call(Request::Pin {
                id,
                pinned: command == "pin",
            })
            .map(|r| println!("{}", r.summary()))
        }
        "delete" => {
            let id = match rest.first().and_then(|s| s.parse::<i64>().ok()) {
                Some(id) => id,
                None => return Err("delete needs an item id".to_string()),
            };
            call(Request::Delete { id }).map(|r| println!("{}", r.summary()))
        }
        "clear" => {
            let keep_pinned = rest.iter().any(|a| a == "--keep-pinned");
            call(Request::Clear { keep_pinned }).map(|r| println!("{}", r.summary()))
        }
        "pause" => call(Request::SetPaused { paused: true }).map(|r| println!("{}", r.summary())),
        "resume" => call(Request::SetPaused { paused: false }).map(|r| println!("{}", r.summary())),
        "transform" => {
            if rest.len() < 2 {
                return Err("transform needs an item id and an operation (see `clipvault transforms`)".to_string());
            }
            let id = match rest[0].parse::<i64>() {
                Ok(id) => id,
                Err(_) => return Err("transform needs a numeric item id".to_string()),
            };
            let op = rest[1].clone();
            let copy = rest.iter().any(|a| a == "--copy");
            match call(Request::Transform { id, op }) {
                Ok(Response::Text(text)) => {
                    if copy {
                        clipvault_core::clip::set_text(&text)
                            .map_err(|e| format!("cannot write clipboard: {e}"))?;
                        println!("transformed item #{id} copied to the clipboard");
                    } else {
                        println!("{text}");
                    }
                    Ok(())
                }
                Ok(other) => Err(other.summary()),
                Err(e) => Err(e),
            }
        }
        "transforms" => {
            for op in Transform::ALL {
                println!("  {:<18} {}", op.id(), op.label());
            }
            Ok(())
        }
        "libraries" | "libs" => {
            call(Request::Libraries).map(|r| println!("{}", r.summary()))
        }
        "use" => {
            let name = match rest.first() {
                Some(name) => name.clone(),
                None => return Err("use needs a library name".to_string()),
            };
            call(Request::UseLibrary { name }).map(|r| println!("{}", r.summary()))
        }
        "backup" => {
            let target = match rest.first() {
                Some(t) => t.clone(),
                None => return Err("backup needs a target directory".to_string()),
            };
            let force = rest.iter().any(|a| a == "--force");
            call(Request::Backup { target, force }).map(|r| println!("{}", r.summary()))
        }
        "restore" => {
            if rest.len() < 2 {
                return Err("restore needs a backup directory and a library name".to_string());
            }
            let force = rest.iter().any(|a| a == "--force");
            call(Request::Restore {
                backup: rest[0].clone(),
                name: rest[1].clone(),
                force,
            })
            .map(|r| println!("{}", r.summary()))
        }
        "autostart" => match rest.first().map(String::as_str) {
            Some("on") | Some("off") => {
                let enabled = rest[0] == "on";
                let mut text = std::fs::read_to_string(paths.config_file()).unwrap_or_default();
                if !text.contains("auto_start") {
                    return Err(format!(
                        "{} has no daemon block; edit it directly",
                        paths.config_file().display()
                    ));
                }
                text = text.replace(
                    &format!(
                        "auto_start = {}",
                        if enabled { "false" } else { "true" }
                    ),
                    &format!("auto_start = {}", enabled),
                );
                std::fs::write(paths.config_file(), text)
                    .map_err(|e| format!("cannot write config: {e}"))?;
                // A restart applies it through the daemon's own registry sync.
                let _ = call(Request::Shutdown);
                std::thread::sleep(Duration::from_millis(300));
                let _ = spawn_daemon();
                wait_for_daemon(Duration::from_secs(8));
                println!("auto-start {}", if enabled { "enabled" } else { "disabled" });
                Ok(())
            }
            Some("status") | None => {
                if let Ok(Response::Status(status)) = call(Request::Status) {
                    println!("config: {}", status.config_path);
                }
                println!("{}", paths.config_file().display());
                Ok(())
            }
            Some(other) => Err(format!("unknown autostart argument '{other}' (on|off|status)")),
        },
        other => Err(format!("unknown command '{other}'\n\n{}", usage())),
    };

    result
}
