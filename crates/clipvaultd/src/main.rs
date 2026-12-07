//! `clipvaultd` — the detached background daemon.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod clipboard;
mod watcher;
mod winutil;

use std::path::PathBuf;
use std::process::ExitCode;

use clipvault_core::config::{parse_config, ClipVaultConfig};
use clipvault_core::logger::{LogLevel, RollingLogger};
use clipvault_core::storage::Paths;

fn wide_default_config(paths: &Paths) -> String {
    let library_path = paths.library_dir("default");
    let escaped = library_path.display().to_string().replace('\\', "\\\\");
    format!(
        r#"# ClipVault configuration (.cvconf)
#
# Edited files are hot-reloaded by the running daemon; invalid files are
# rejected with a line:column diagnostic and the previous settings stay active.

storage {{
    active_library = "default"
    max_item_size_mb = 25
    retention = 30d
    auto_cleanup = true
    libraries {{
        default = "{escaped}"
    }}
}}

daemon {{
    auto_start = false
    poll_retry_ms = 20ms
    log_level = "debug"
    max_log_files = 5
}}

hotkeys {{
    open_history = Ctrl+Shift+V
    pause_monitoring = Ctrl+Alt+P
}}

privacy {{
    paused = false
    excluded_apps = ["keepass.exe", "1password.exe", "bitwarden.exe"]
}}
"#
    )
}

fn parse_args() -> (Option<PathBuf>, bool) {
    let mut config: Option<PathBuf> = None;
    let mut foreground = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => config = args.next().map(PathBuf::from),
            "--foreground" | "-f" => foreground = true,
            "--daemon" => {}
            _ => {}
        }
    }
    (config, foreground)
}

fn main() -> ExitCode {
    let (config_arg, _foreground) = parse_args();

    let paths = Paths::from_env();
    if let Err(e) = paths.ensure_all() {
        eprintln!("clipvaultd: cannot prepare {}: {e}", paths.root().display());
        return ExitCode::FAILURE;
    }
    let config_path = config_arg.unwrap_or_else(|| paths.config_file());

    // Seed a documented default config on first run.
    if !config_path.exists() {
        if let Some(parent) = config_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&config_path, wide_default_config(&paths)) {
            eprintln!("clipvaultd: cannot write {}: {e}", config_path.display());
        }
    }

    let config_text = std::fs::read_to_string(&config_path).unwrap_or_default();
    let config = match parse_config(&config_text) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("{}", e.format_with_source(&config_text));
            eprintln!(
                "clipvaultd: refusing to start with an invalid configuration ({}).",
                config_path.display()
            );
            return ExitCode::FAILURE;
        }
    };

    let log = match RollingLogger::open(
        paths.log_file(),
        1024 * 1024,
        config.daemon.max_log_files,
        config.daemon.log_level,
    ) {
        Ok(log) => log,
        Err(e) => {
            eprintln!("clipvaultd: cannot open log file: {e}");
            return ExitCode::FAILURE;
        }
    };

    log.log(
        LogLevel::Info,
        "clipvaultd",
        &format!("starting (pid {})", std::process::id()),
    );

    // Single instance: a second launch exits quietly without touching state.
    let mutex_name = "Local\\ClipVault_Daemon_Mutex";
    let guard = match winutil::InstanceMutex::try_acquire(mutex_name) {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            log.log(LogLevel::Info, "clipvaultd", "another instance is already running");
            eprintln!("clipvaultd: another instance is already running.");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            log.log(LogLevel::Error, "clipvaultd", &format!("mutex error: {e}"));
            eprintln!("clipvaultd: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Keep auto-start registration in sync with the configuration file.
    if let Ok(exe) = winutil::current_exe() {
        if let Err(e) = winutil::set_autostart(&exe, config.daemon.auto_start) {
            log.log(LogLevel::Warn, "clipvaultd", &format!("auto-start update failed: {e}"));
        }
    }

    let result = app::run(paths.clone(), config_path.clone(), config, log);

    drop(guard);

    match result {
        Ok(outcome) => {
            println!(
                "clipvaultd: stopped ({} captures, {} duplicates, {} polls)",
                outcome.counters.captured,
                outcome.counters.duplicates,
                outcome.metrics.poll_iterations
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("clipvaultd: fatal error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Keep `ClipVaultConfig` referenced for documentation purposes.
const _: fn() -> ClipVaultConfig = ClipVaultConfig::default;
