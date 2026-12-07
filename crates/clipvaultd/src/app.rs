//! The daemon's wiring: clipboard capture, config hot-reload, Named Pipe IPC and
//! the custom polling event loop that multiplexes all of them.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use clipvault_core::config::{parse_config, ClipVaultConfig};
use clipvault_core::event_loop::win32::{Win32Backend, Win32Event};
use clipvault_core::event_loop::{EventLoop, LoopControl, LoopMetrics, SourceId, TaskId};
use clipvault_core::ipc::pipe::PipeServer;
use clipvault_core::ipc::{Request, Response, StatusReport};
use clipvault_core::logger::{LogLevel, RollingLogger};
use clipvault_core::storage::{
    list_libraries, restore_library, ClipKind, InsertOutcome, Library, ListQuery, Paths,
};
use clipvault_core::transform::{self, Transform};
use windows::Win32::Foundation::{HANDLE, HWND};

use crate::clipboard::{self, CaptureError, Captured, ClipboardListener};
use crate::watcher::ConfigWatcher;
use crate::winutil;

type Ctrl = LoopControl<HANDLE>;
type Shared = Rc<RefCell<Daemon>>;

#[derive(Debug, Default, Clone, Copy)]
pub struct Counters {
    pub captured: u64,
    pub duplicates: u64,
    pub skipped_excluded: u64,
    pub skipped_paused: u64,
    pub busy_retries: u64,
    pub errors: u64,
}

pub struct Daemon {
    paths: Paths,
    config: ClipVaultConfig,
    config_path: PathBuf,
    library: Library,
    paused: bool,
    log: RollingLogger,
    started: Instant,
    last_sequence: u32,
    counters: Counters,
    clipboard: ClipboardListener,
    watcher: ConfigWatcher,
    pipe_name: String,
    clients: Vec<(usize, SourceId)>,
    retry_task: Option<TaskId>,
    shutdown_event: Win32Event,
}

impl Daemon {
    pub fn new(paths: Paths, config_path: PathBuf, config: ClipVaultConfig, log: RollingLogger) -> std::io::Result<Self> {
        let library = Library::open(&paths.libraries_dir(), &config.storage.active_library)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        let clipboard = ClipboardListener::create()?;
        let watcher = ConfigWatcher::watch(config_path.parent().unwrap_or(Path::new(".")))?;
        let shutdown_event = Win32Event::new(true, false)?;
        let pipe_name = clipvault_core::ipc::pipe::pipe_name();

        Ok(Self {
            paths,
            paused: config.privacy.paused,
            config,
            config_path,
            library,
            log,
            started: Instant::now(),
            last_sequence: 0,
            counters: Counters::default(),
            clipboard,
            watcher,
            pipe_name,
            clients: Vec::new(),
            retry_task: None,
            shutdown_event,
        })
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    fn info(&self, msg: &str) {
        self.log.log(LogLevel::Info, "clipvaultd", msg);
    }

    fn warn(&self, msg: &str) {
        self.log.log(LogLevel::Warn, "clipvaultd", msg);
    }

    fn error(&self, msg: &str) {
        self.log.log(LogLevel::Error, "clipvaultd", msg);
    }

    fn debug(&self, msg: &str) {
        self.log.log(LogLevel::Debug, "clipvaultd", msg);
    }

    // ------------------------------------------------------------ capture ----

    fn on_clipboard_event(&mut self, ctrl: &mut Ctrl) {
        sync_metrics(ctrl);
        self.clipboard.reset();
        self.attempt_capture(ctrl, 0);
    }

    fn attempt_capture(&mut self, ctrl: &mut Ctrl, attempt: u32) {
        if self.paused {
            self.counters.skipped_paused += 1;
            return;
        }
        let sequence = clipvault_core::clip::sequence_number();
        if sequence != 0 && sequence == self.last_sequence {
            return;
        }

        if let Some(app) = winutil::foreground_app_name() {
            if self
                .config
                .privacy
                .excluded_apps
                .iter()
                .any(|excluded| excluded.eq_ignore_ascii_case(&app))
            {
                self.counters.skipped_excluded += 1;
                self.debug(&format!("skipped capture from excluded app '{app}'"));
                self.last_sequence = sequence;
                return;
            }
        }

        match clipboard::capture() {
            Ok(Captured::Text(text)) => {
                let limit = self.config.storage.max_item_size_mb as usize * 1024 * 1024;
                if text.len() > limit {
                    self.warn(&format!(
                        "text capture of {} bytes exceeds max_item_size_mb",
                        text.len()
                    ));
                    self.counters.errors += 1;
                    return;
                }
                self.store_text(&text);
                self.last_sequence = sequence;
            }
            Ok(Captured::Image(bitmap)) => {
                let png = clipvault_core::image::encode_png(&bitmap);
                let limit = self.config.storage.max_item_size_mb as usize * 1024 * 1024;
                if png.len() > limit {
                    self.warn(&format!(
                        "image capture of {} bytes exceeds max_item_size_mb",
                        png.len()
                    ));
                    self.counters.errors += 1;
                    return;
                }
                match self
                    .library
                    .storage()
                    .insert_image(&png, bitmap.width, bitmap.height, None)
                {
                    Ok(outcome) => self.record_outcome(outcome),
                    Err(e) => {
                        self.error(&format!("image insert failed: {e}"));
                        self.counters.errors += 1;
                    }
                }
                self.last_sequence = sequence;
            }
            Ok(Captured::Empty) => {
                self.last_sequence = sequence;
            }
            Err(CaptureError::Busy) => {
                self.counters.busy_retries += 1;
                if attempt < 4 {
                    // 15ms, 30ms, 60ms, 120ms — retries live on the timer heap,
                    // never on a blocking Sleep().
                    let delay = 15u64 << attempt.min(3);
                    self.debug(&format!("clipboard busy, retrying in {delay}ms"));
                    let shared = CURRENT.with(|c| c.borrow().clone());
                    if let Some(shared) = shared {
                        self.retry_task = Some(ctrl.schedule_once(
                            Duration::from_millis(delay),
                            move |ctrl| {
                                let mut daemon = shared.borrow_mut();
                                daemon.retry_task = None;
                                daemon.attempt_capture(ctrl, attempt + 1);
                            },
                        ));
                    }
                } else {
                    self.warn("clipboard stayed locked by another process; giving up on this capture");
                    self.counters.errors += 1;
                }
            }
            Err(CaptureError::Failed(msg)) => {
                self.error(&format!("clipboard capture failed: {msg}"));
                self.counters.errors += 1;
            }
        }
    }

    fn store_text(&mut self, text: &str) {
        let source = winutil::foreground_app_name();
        match self
            .library
            .storage()
            .insert_text(text, source.as_deref())
        {
            Ok(outcome) => self.record_outcome(outcome),
            Err(e) => {
                self.error(&format!("text insert failed: {e}"));
                self.counters.errors += 1;
            }
        }
    }

    fn record_outcome(&mut self, outcome: InsertOutcome) {
        match outcome {
            InsertOutcome::Inserted(item) => {
                self.counters.captured += 1;
                self.debug(&format!("captured item #{} ({} bytes)", item.id, item.byte_len));
            }
            InsertOutcome::Duplicate(item) => {
                self.counters.duplicates += 1;
                self.debug(&format!("duplicate payload bumped item #{}", item.id));
            }
        }
    }

    // -------------------------------------------------------------- config ----

    fn on_config_changed(&mut self) {
        let _ = self.watcher.rearm();
        let text = match std::fs::read_to_string(&self.config_path) {
            Ok(t) => t,
            Err(e) => {
                self.warn(&format!("config reload failed to read file: {e}"));
                return;
            }
        };
        match parse_config(&text) {
            Ok(config) => {
                let previous_library = self.config.storage.active_library.clone();
                self.paused = config.privacy.paused;
                self.config = config;
                self.info("configuration reloaded");
                if previous_library != self.config.storage.active_library {
                    let name = self.config.storage.active_library.clone();
                    if let Err(e) = self.switch_library(&name) {
                        self.error(&format!("switch to library '{name}' failed: {e}"));
                    }
                }
            }
            Err(e) => {
                // Keep running on the previous configuration, but say exactly why.
                self.error(&format!(
                    "config reload rejected: {}",
                    e.format_with_source(&text).replace('\n', " | ")
                ));
            }
        }
    }

    fn switch_library(&mut self, name: &str) -> Result<(), String> {
        if name == self.library.name() {
            return Ok(());
        }
        let new_lib = Library::open(&self.paths.libraries_dir(), name).map_err(|e| e.to_string())?;
        self.library = new_lib;
        self.info(&format!("active library is now '{name}'"));
        Ok(())
    }

    // --------------------------------------------------------------- timers ----

    fn on_maintenance(&mut self) {
        if self.config.storage.auto_cleanup {
            let cutoff = clipvault_core::storage::now_ms()
                - self.config.storage.retention_ms.min(i64::MAX as u64) as i64;
            match self.library.storage().prune_before(cutoff) {
                Ok(0) => {}
                Ok(removed) => self.info(&format!("retention cleanup removed {removed} item(s)")),
                Err(e) => self.error(&format!("retention cleanup failed: {e}")),
            }
        }
    }

    fn on_checkpoint(&mut self) {
        if let Err(e) = self.library.storage().checkpoint() {
            self.error(&format!("WAL checkpoint failed: {e}"));
        }
        if let Ok(live) = self.library.storage().live_blob_hashes() {
            if let Ok(removed) = self.library.storage().blob_store().gc(&live) {
                if removed > 0 {
                    self.info(&format!("blob garbage collection removed {removed} file(s)"));
                }
            }
        }
    }

    // ------------------------------------------------------------------ IPC ----

    fn on_pipe_accept(&mut self, ctrl: &mut Ctrl, server: &mut PipeServer) {
        sync_metrics(ctrl);
        match server.try_accept() {
            Ok(Some(client_id)) => {
                self.info(&format!("ipc client {client_id} accepted"));
                if let Some(handle) = server.client_event(client_id) {
                    let shared = CURRENT.with(|c| c.borrow().clone());
                    if let Some(shared) = shared {
                        let source = ctrl.register_source(handle, move |ctrl| {
                            let mut daemon = shared.borrow_mut();
                            daemon.on_client_readable(ctrl, client_id);
                        });
                        self.clients.push((client_id, source));
                        self.debug(&format!("ipc client {client_id} connected"));
                    }
                }
            }
            Ok(None) => {}
            Err(e) => self.error(&format!("pipe accept failed: {e}")),
        }
    }

    fn on_client_readable(&mut self, ctrl: &mut Ctrl, client_id: usize) {
        sync_metrics(ctrl);
        self.debug(&format!("ipc client {client_id} readable"));
        let server = CURRENT_SERVER.with(|s| s.borrow().clone());
        let Some(server) = server else {
            return;
        };
        let (requests, closed) = {
            let mut guard = server.borrow_mut();
            match guard.read(client_id) {
                Ok(result) => result,
                Err(e) => {
                    self.warn(&format!("ipc client {client_id} read error: {e}"));
                    (Vec::new(), true)
                }
            }
        };

        if closed {
            self.drop_client(ctrl, client_id);
            return;
        }

        for request in requests {
            let shutdown = matches!(request, Request::Shutdown);
            let response = self.dispatch(request);
            if let Ok(mut guard) = server.try_borrow_mut() {
                if let Err(e) = guard.write(client_id, &response) {
                    self.warn(&format!("ipc client {client_id} write failed: {e}"));
                    drop(guard);
                    self.drop_client(ctrl, client_id);
                    return;
                }
            }
            if shutdown {
                self.info("shutdown requested over IPC");
                self.shutdown_event.set().ok();
                ctrl.request_shutdown();
                return;
            }
        }
    }

    fn drop_client(&mut self, ctrl: &mut Ctrl, client_id: usize) {
        if let Some(pos) = self.clients.iter().position(|(id, _)| *id == client_id) {
            let (_, source) = self.clients.remove(pos);
            ctrl.unregister_source(source);
        }
        if let Some(server) = CURRENT_SERVER.with(|s| s.borrow().clone()) {
            if let Ok(mut guard) = server.try_borrow_mut() {
                guard.disconnect(client_id);
            }
        }
        self.debug(&format!("ipc client {client_id} disconnected"));
    }

    fn dispatch(&mut self, request: Request) -> Response {
        match request {
            Request::Ping => Response::Pong {
                version: env!("CARGO_PKG_VERSION").to_string(),
                pid: std::process::id(),
            },
            Request::Status | Request::Stats => Response::Status(self.status_report()),
            Request::Shutdown => Response::Ok("shutting down".to_string()),
            Request::List {
                search,
                limit,
                pinned_only,
            } => {
                let query = ListQuery {
                    search,
                    limit: limit as usize,
                    offset: 0,
                    pinned_only,
                };
                match self.library.storage().list(&query) {
                    Ok(items) => Response::Items(items),
                    Err(e) => Response::Error(e.to_string()),
                }
            }
            Request::Get { id } => match self.library.storage().get(id) {
                Ok(item) => Response::Item(item),
                Err(e) => Response::Error(e.to_string()),
            },
            Request::Delete { id } => match self.library.storage().delete(id) {
                Ok(()) => Response::Ok(format!("deleted item #{id}")),
                Err(e) => Response::Error(e.to_string()),
            },
            Request::Pin { id, pinned } => match self.library.storage().set_pinned(id, pinned) {
                Ok(()) => Response::Ok(format!(
                    "item #{id} {}",
                    if pinned { "pinned" } else { "unpinned" }
                )),
                Err(e) => Response::Error(e.to_string()),
            },
            Request::Clear { keep_pinned } => match self.library.storage().clear(keep_pinned) {
                Ok(removed) => Response::Ok(format!("cleared {removed} item(s)")),
                Err(e) => Response::Error(e.to_string()),
            },
            Request::Transform { id, op } => self.apply_transform(id, &op),
            Request::SetPaused { paused } => {
                self.paused = paused;
                self.info(if paused {
                    "monitoring paused"
                } else {
                    "monitoring resumed"
                });
                Response::Ok(if paused {
                    "monitoring paused".to_string()
                } else {
                    "monitoring resumed".to_string()
                })
            }
            Request::Libraries => Response::Libraries {
                active: self.library.name().to_string(),
                all: list_libraries(&self.paths.libraries_dir()),
            },
            Request::UseLibrary { name } => match self.switch_library(&name) {
                Ok(()) => Response::Ok(format!("active library is now '{name}'")),
                Err(e) => Response::Error(e),
            },
            Request::Backup { target, force } => {
                let target = PathBuf::from(target);
                match self.library.backup(&target, force) {
                    Ok(report) => Response::Ok(format!(
                        "backed up {} item(s) and {} blob(s) ({} bytes) to {}",
                        report.items,
                        report.blobs,
                        report.bytes,
                        report.target.display()
                    )),
                    Err(e) => Response::Error(e.to_string()),
                }
            }
            Request::Restore {
                backup,
                name,
                force,
            } => {
                let source = PathBuf::from(backup);
                match restore_library(&self.paths.libraries_dir(), &source, &name, force) {
                    Ok((items, blobs)) => {
                        Response::Ok(format!(
                            "restored library '{name}' with {items} item(s) and {blobs} blob(s)"
                        ))
                    }
                    Err(e) => Response::Error(e.to_string()),
                }
            }
        }
    }

    fn apply_transform(&self, id: i64, op: &str) -> Response {
        let Some(transform) = Transform::parse(op) else {
            return Response::Error(format!("unknown transformation '{op}'"));
        };
        let item = match self.library.storage().get(id) {
            Ok(Some(item)) => item,
            Ok(None) => return Response::Error(format!("item #{id} not found")),
            Err(e) => return Response::Error(e.to_string()),
        };
        if item.kind != ClipKind::Text {
            return Response::Error("transformations only apply to text items".to_string());
        }
        let content = item.content.unwrap_or_default();
        match transform::apply(transform, &content) {
            Ok(result) => Response::Text(result),
            Err(e) => Response::Error(e.to_string()),
        }
    }

    fn status_report(&self) -> StatusReport {
        let storage = self.library.storage();
        let stats = storage.export_stats().unwrap_or_default();
        let db_path = storage.db_path().unwrap_or_default();
        let db_bytes = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
        let metrics = CURRENT_METRICS.with(|m| *m.borrow());
        StatusReport {
            pid: std::process::id(),
            uptime_secs: self.started.elapsed().as_secs(),
            library: self.library.name().to_string(),
            items: stats.get("items").copied().unwrap_or(0) as u64,
            images: stats.get("images").copied().unwrap_or(0) as u64,
            pinned: stats.get("pinned").copied().unwrap_or(0) as u64,
            paused: self.paused,
            clipboard_seq: clipvault_core::clip::sequence_number(),
            config_path: self.config_path.display().to_string(),
            db_path,
            db_bytes,
            blob_bytes: storage.blob_bytes(),
            poll_iterations: metrics.poll_iterations,
            events_dispatched: metrics.events_dispatched,
            timers_fired: metrics.timers_fired,
            log_file: self.paths.log_file().display().to_string(),
        }
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }
}

// The event loop callbacks are `'static`, so the shared pieces live in
// thread-local slots owned by this single-threaded daemon.
thread_local! {
    static CURRENT: RefCell<Option<Shared>> = const { RefCell::new(None) };
    static CURRENT_SERVER: RefCell<Option<Rc<RefCell<PipeServer>>>> = const { RefCell::new(None) };
    static CURRENT_METRICS: RefCell<LoopMetrics> = RefCell::new(LoopMetrics::default());
}

fn sync_metrics(ctrl: &Ctrl) {
    CURRENT_METRICS.with(|m| *m.borrow_mut() = ctrl.metrics());
}

pub struct RunOutcome {
    pub metrics: LoopMetrics,
    pub counters: Counters,
}

/// Build and run the daemon until shutdown.
pub fn run(
    paths: Paths,
    config_path: PathBuf,
    config: ClipVaultConfig,
    log: RollingLogger,
) -> std::io::Result<RunOutcome> {
    let daemon = Rc::new(RefCell::new(Daemon::new(
        paths,
        config_path,
        config,
        log,
    )?));
    let pipe_name = daemon.borrow().pipe_name().to_string();

    let server = Rc::new(RefCell::new(PipeServer::new(&pipe_name)?));
    CURRENT_SERVER.with(|s| *s.borrow_mut() = Some(Rc::clone(&server)));
    CURRENT.with(|c| *c.borrow_mut() = Some(Rc::clone(&daemon)));

    let backend = Win32Backend::new()?;
    let mut event_loop = EventLoop::new(backend);

    // Clipboard updates (posted by the hidden message window).
    {
        let handle = daemon.borrow().clipboard.event_handle();
        let shared = Rc::clone(&daemon);
        event_loop.register_source(handle, move |ctrl| {
            shared.borrow_mut().on_clipboard_event(ctrl);
        });
    }

    // Config file changes.
    {
        let handle = daemon.borrow().watcher.handle();
        let shared = Rc::clone(&daemon);
        event_loop.register_source(handle, move |_ctrl| {
            shared.borrow_mut().on_config_changed();
        });
    }

    // Named Pipe listener (overlapped accept).
    {
        let listener_event = server
            .borrow()
            .listener_event()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "pipe listener missing"))?;
        let shared = Rc::clone(&daemon);
        let server_ref = Rc::clone(&server);
        event_loop.register_source(listener_event, move |ctrl| {
            let mut daemon = shared.borrow_mut();
            if let Ok(mut server) = server_ref.try_borrow_mut() {
                daemon.on_pipe_accept(ctrl, &mut server);
            }
        });
    }

    // Shutdown event (also usable from other processes / the CLI).
    {
        let handle = daemon.borrow().shutdown_event.handle();
        event_loop.register_source(handle, |ctrl| ctrl.request_shutdown());
    }

    // Retention cleanup every five minutes.
    event_loop.schedule_interval(Duration::from_secs(300), {
        let shared = Rc::clone(&daemon);
        move |ctrl| {
            CURRENT_METRICS.with(|m| *m.borrow_mut() = ctrl.metrics());
            shared.borrow_mut().on_maintenance();
        }
    });

    // WAL checkpoint + blob GC every minute.
    event_loop.schedule_interval(Duration::from_secs(60), {
        let shared = Rc::clone(&daemon);
        move |ctrl| {
            CURRENT_METRICS.with(|m| *m.borrow_mut() = ctrl.metrics());
            shared.borrow_mut().on_checkpoint();
        }
    });

    // One-off maintenance shortly after start so a restart tidies up promptly.
    event_loop.schedule_once(Duration::from_secs(5), {
        let shared = Rc::clone(&daemon);
        move |_| shared.borrow_mut().on_maintenance()
    });

    // Periodic loop metrics at debug level (never payload data).
    event_loop.schedule_interval(Duration::from_secs(30), {
        let shared = Rc::clone(&daemon);
        move |ctrl| {
            let metrics = ctrl.metrics();
            CURRENT_METRICS.with(|m| *m.borrow_mut() = metrics);
            let daemon = shared.borrow();
            daemon.debug(&format!(
                "loop metrics: polls={} events={} timers={} messages={}",
                metrics.poll_iterations,
                metrics.events_dispatched,
                metrics.timers_fired,
                metrics.messages_pumped
            ));
        }
    });

    daemon
        .borrow()
        .info(&format!("event loop started (pipe {pipe_name})"));

    daemon.borrow().info(&format!(
        "registered {} event source(s)",
        event_loop.source_count()
    ));

    let metrics = event_loop.run()?;
    CURRENT_METRICS.with(|m| *m.borrow_mut() = metrics);

    let counters = daemon.borrow().counters();
    let log = &daemon.borrow().log;
    log.log(
        LogLevel::Info,
        "clipvaultd",
        &format!(
            "shutdown after {} polls, {} events, {} timers ({} captured, {} duplicates, {} errors)",
            metrics.poll_iterations,
            metrics.events_dispatched,
            metrics.timers_fired,
            counters.captured,
            counters.duplicates,
            counters.errors
        ),
    );

    // Flush the WAL so the next start sees a clean database.
    if let Err(e) = daemon.borrow().library.storage().checkpoint() {
        log.log(LogLevel::Warn, "clipvaultd", &format!("final checkpoint failed: {e}"));
    }

    Ok(RunOutcome { metrics, counters })
}

/// Keep the `BGRA`-annotated helper type used by the message-only window.
const _: Option<HWND> = None;
