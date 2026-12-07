pub mod sim;
pub mod timer;

#[cfg(windows)]
pub mod win32;

use std::collections::HashMap;
use std::time::Duration;

use timer::TimerHeap;
pub use timer::{TaskId, TimerEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollResult {
    /// One or more registered event sources became ready.
    SourcesReady(Vec<SourceId>),
    /// OS window/message queue had messages pumped.
    MessagesPumped(usize),
    /// Wait timed out (timer deadline reached).
    Timeout,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct LoopMetrics {
    pub poll_iterations: u64,
    pub events_dispatched: u64,
    pub timers_fired: u64,
    pub messages_pumped: u64,
}

/// Low-level OS polling primitive abstraction.
/// On Windows this is implemented directly over `MsgWaitForMultipleObjectsEx` + `PeekMessageW`.
pub trait PollBackend {
    type Handle: Copy;

    fn now_ns(&self) -> u64;
    fn wait(
        &mut self,
        sources: &[(SourceId, Self::Handle)],
        timeout_ms: Option<u32>,
    ) -> std::io::Result<PollResult>;
}

type Callback<H> = Box<dyn FnMut(&mut LoopControl<H>)>;

/// Context handed to source and timer callbacks so they can mutate loop state safely.
pub struct LoopControl<H: Copy> {
    pending_registers: Vec<(SourceId, H, Callback<H>)>,
    pending_unregisters: Vec<SourceId>,
    pending_timers: Vec<(TaskId, u64, Option<u64>, Callback<H>)>,
    pending_cancels: Vec<TaskId>,
    shutdown_requested: bool,
    now_ns: u64,
    next_source_id: u64,
    next_task_id: u64,
    metrics: LoopMetrics,
}

impl<H: Copy> LoopControl<H> {
    fn new(now_ns: u64, next_source_id: u64, next_task_id: u64, metrics: LoopMetrics) -> Self {
        Self {
            pending_registers: Vec::new(),
            pending_unregisters: Vec::new(),
            pending_timers: Vec::new(),
            pending_cancels: Vec::new(),
            shutdown_requested: false,
            now_ns,
            next_source_id,
            next_task_id,
            metrics,
        }
    }

    /// Live loop counters for diagnostics from inside a callback.
    pub fn metrics(&self) -> LoopMetrics {
        self.metrics
    }

    pub fn now_ns(&self) -> u64 {
        self.now_ns
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ns / 1_000_000
    }

    pub fn register_source<F>(&mut self, handle: H, callback: F) -> SourceId
    where
        F: FnMut(&mut LoopControl<H>) + 'static,
    {
        let id = SourceId(self.next_source_id);
        self.next_source_id += 1;
        self.pending_registers.push((id, handle, Box::new(callback)));
        id
    }

    pub fn unregister_source(&mut self, id: SourceId) {
        self.pending_unregisters.push(id);
    }

    pub fn schedule_once<F>(&mut self, delay: Duration, callback: F) -> TaskId
    where
        F: FnMut(&mut LoopControl<H>) + 'static,
    {
        let id = TaskId(self.next_task_id);
        self.next_task_id += 1;
        let deadline = self.now_ns.saturating_add(delay.as_nanos() as u64);
        self.pending_timers.push((id, deadline, None, Box::new(callback)));
        id
    }

    pub fn schedule_interval<F>(&mut self, interval: Duration, callback: F) -> TaskId
    where
        F: FnMut(&mut LoopControl<H>) + 'static,
    {
        let id = TaskId(self.next_task_id);
        self.next_task_id += 1;
        let interval_ns = (interval.as_nanos() as u64).max(1_000_000);
        let deadline = self.now_ns.saturating_add(interval_ns);
        self.pending_timers
            .push((id, deadline, Some(interval_ns), Box::new(callback)));
        id
    }

    pub fn cancel_timer(&mut self, id: TaskId) {
        self.pending_cancels.push(id);
    }

    pub fn request_shutdown(&mut self) {
        self.shutdown_requested = true;
    }

    pub fn shutdown_requested(&self) -> bool {
        self.shutdown_requested
    }
}

struct RegisteredSource<H: Copy> {
    handle: H,
    callback: Callback<H>,
}

pub struct EventLoop<B: PollBackend> {
    backend: B,
    sources: HashMap<SourceId, RegisteredSource<B::Handle>>,
    source_order: Vec<SourceId>,
    timers: TimerHeap,
    timer_callbacks: HashMap<TaskId, Callback<B::Handle>>,
    next_source_id: u64,
    next_task_id: u64,
    running: bool,
    metrics: LoopMetrics,
}

impl<B: PollBackend> EventLoop<B> {
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            sources: HashMap::new(),
            source_order: Vec::new(),
            timers: TimerHeap::new(),
            timer_callbacks: HashMap::new(),
            next_source_id: 1,
            next_task_id: 1,
            running: false,
            metrics: LoopMetrics::default(),
        }
    }

    pub fn register_source<F>(&mut self, handle: B::Handle, callback: F) -> SourceId
    where
        F: FnMut(&mut LoopControl<B::Handle>) + 'static,
    {
        let id = SourceId(self.next_source_id);
        self.next_source_id += 1;
        self.sources.insert(
            id,
            RegisteredSource {
                handle,
                callback: Box::new(callback),
            },
        );
        self.source_order.push(id);
        id
    }

    pub fn unregister_source(&mut self, id: SourceId) -> bool {
        if self.sources.remove(&id).is_some() {
            self.source_order.retain(|s| *s != id);
            true
        } else {
            false
        }
    }

    pub fn schedule_once<F>(&mut self, delay: Duration, callback: F) -> TaskId
    where
        F: FnMut(&mut LoopControl<B::Handle>) + 'static,
    {
        let now = self.backend.now_ns();
        let deadline = now.saturating_add(delay.as_nanos() as u64);
        let id = self.timers.schedule(deadline, None);
        self.next_task_id = self.next_task_id.max(id.0 + 1);
        self.timer_callbacks.insert(id, Box::new(callback));
        id
    }

    pub fn schedule_interval<F>(&mut self, interval: Duration, callback: F) -> TaskId
    where
        F: FnMut(&mut LoopControl<B::Handle>) + 'static,
    {
        let now = self.backend.now_ns();
        let interval_ns = (interval.as_nanos() as u64).max(1_000_000);
        let deadline = now.saturating_add(interval_ns);
        let id = self.timers.schedule(deadline, Some(interval_ns));
        self.next_task_id = self.next_task_id.max(id.0 + 1);
        self.timer_callbacks.insert(id, Box::new(callback));
        id
    }

    pub fn cancel_timer(&mut self, id: TaskId) {
        self.timers.cancel(id);
        self.timer_callbacks.remove(&id);
    }

    pub fn request_shutdown(&mut self) {
        self.running = false;
    }

    pub fn metrics(&self) -> LoopMetrics {
        self.metrics
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn source_count(&self) -> usize {
        self.source_order.len()
    }

    /// Run the custom polling loop until `request_shutdown()` is called or a
    /// shutdown source fires. Returns the loop metrics on a clean exit.
    pub fn run(&mut self) -> std::io::Result<LoopMetrics> {
        self.running = true;

        while self.running {
            let now = self.backend.now_ns();
            let timeout_ms = self.timers.next_timeout_ms(now);

            // Nothing to wait on and nothing scheduled: exit instead of blocking forever.
            if self.source_order.is_empty() && timeout_ms.is_none() {
                break;
            }

            let active_handles: Vec<(SourceId, B::Handle)> = self
                .source_order
                .iter()
                .filter_map(|id| self.sources.get(id).map(|s| (*id, s.handle)))
                .collect();

            self.metrics.poll_iterations += 1;
            let poll_res = self.backend.wait(&active_handles, timeout_ms)?;

            match poll_res {
                PollResult::SourcesReady(ready_ids) => {
                    for id in ready_ids {
                        if !self.running {
                            break;
                        }
                        self.dispatch_source(id);
                    }
                }
                PollResult::MessagesPumped(count) => {
                    self.metrics.messages_pumped += count as u64;
                }
                PollResult::Timeout => {}
            }

            self.fire_due_timers();
        }

        Ok(self.metrics)
    }

    fn dispatch_source(&mut self, id: SourceId) {
        let Some(mut src) = self.sources.remove(&id) else {
            return;
        };
        let now = self.backend.now_ns();
        let mut ctrl =
            LoopControl::new(now, self.next_source_id, self.next_task_id, self.metrics);
        (src.callback)(&mut ctrl);
        self.metrics.events_dispatched += 1;

        let unregistered_self = ctrl.pending_unregisters.contains(&id);
        if !unregistered_self {
            self.sources.insert(id, src);
        }
        self.apply_control(ctrl);
    }

    fn fire_due_timers(&mut self) {
        loop {
            if !self.running {
                break;
            }
            let now = self.backend.now_ns();
            let Some(entry) = self.timers.pop_due(now) else {
                break;
            };
            let Some(mut cb) = self.timer_callbacks.remove(&entry.id) else {
                continue;
            };

            let mut ctrl =
                LoopControl::new(now, self.next_source_id, self.next_task_id, self.metrics);
            (cb)(&mut ctrl);
            self.metrics.timers_fired += 1;

            let cancelled_self = ctrl.pending_cancels.contains(&entry.id);
            self.apply_control(ctrl);

            if let Some(interval_ns) = entry.interval_ns {
                if !cancelled_self && !self.timers.is_cancelled(entry.id) {
                    let next_deadline = self.backend.now_ns().saturating_add(interval_ns);
                    self.timers
                        .reschedule_existing(entry.id, next_deadline, Some(interval_ns));
                    self.timer_callbacks.insert(entry.id, cb);
                }
            }
        }
    }

    fn apply_control(&mut self, ctrl: LoopControl<B::Handle>) {
        self.next_source_id = self.next_source_id.max(ctrl.next_source_id);
        self.next_task_id = self.next_task_id.max(ctrl.next_task_id);

        if ctrl.shutdown_requested {
            self.running = false;
        }
        for id in ctrl.pending_unregisters {
            self.unregister_source(id);
        }
        for (id, handle, cb) in ctrl.pending_registers {
            if self.sources.insert(id, RegisteredSource { handle, callback: cb }).is_none() {
                self.source_order.push(id);
            }
        }
        for id in ctrl.pending_cancels {
            self.cancel_timer(id);
        }
        for (id, deadline, interval, cb) in ctrl.pending_timers {
            self.timers.reschedule_existing(id, deadline, interval);
            self.timer_callbacks.insert(id, cb);
        }
    }
}
