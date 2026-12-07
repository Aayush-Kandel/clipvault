use std::collections::HashSet;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::{PollBackend, PollResult, SourceId};

/// Handle identifier for the cross-platform test/simulation backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimHandle(pub u64);

struct SimState {
    signaled: HashSet<SimHandle>,
}

/// Thread-safe handle signaler used to wake `SimBackend` from another thread.
#[derive(Clone)]
pub struct SimSignaler {
    inner: Arc<(Mutex<SimState>, Condvar)>,
}

impl SimSignaler {
    pub fn signal(&self, handle: SimHandle) {
        let (lock, cvar) = &*self.inner;
        let mut guard = lock.lock().unwrap();
        guard.signaled.insert(handle);
        cvar.notify_all();
    }

    pub fn reset(&self, handle: SimHandle) {
        let (lock, _) = &*self.inner;
        let mut guard = lock.lock().unwrap();
        guard.signaled.remove(&handle);
    }
}

/// Cross-platform `Condvar::wait_timeout` backend used to test the custom event
/// loop on non-Windows hosts (and to drive loop tests without real OS handles).
pub struct SimBackend {
    epoch: Instant,
    inner: Arc<(Mutex<SimState>, Condvar)>,
}

impl SimBackend {
    pub fn new() -> (Self, SimSignaler) {
        let inner = Arc::new((
            Mutex::new(SimState {
                signaled: HashSet::new(),
            }),
            Condvar::new(),
        ));
        let signaler = SimSignaler {
            inner: Arc::clone(&inner),
        };
        (
            Self {
                epoch: Instant::now(),
                inner,
            },
            signaler,
        )
    }
}

impl PollBackend for SimBackend {
    type Handle = SimHandle;

    fn now_ns(&self) -> u64 {
        self.epoch.elapsed().as_nanos() as u64
    }

    fn wait(
        &mut self,
        sources: &[(SourceId, Self::Handle)],
        timeout_ms: Option<u32>,
    ) -> std::io::Result<PollResult> {
        let (lock, cvar) = &*self.inner;
        let mut guard = lock.lock().unwrap();

        let deadline = timeout_ms.map(|ms| Instant::now() + Duration::from_millis(ms as u64));

        loop {
            let mut ready = Vec::new();
            for (src_id, handle) in sources {
                if guard.signaled.remove(handle) {
                    ready.push(*src_id);
                }
            }
            if !ready.is_empty() {
                return Ok(PollResult::SourcesReady(ready));
            }

            match deadline {
                Some(dl) => {
                    let now = Instant::now();
                    if now >= dl {
                        return Ok(PollResult::Timeout);
                    }
                    let (new_guard, wait_res) = cvar.wait_timeout(guard, dl - now).unwrap();
                    guard = new_guard;
                    if wait_res.timed_out() {
                        // Re-check once: a signal may have raced the timeout.
                        let mut late_ready = Vec::new();
                        for (src_id, handle) in sources {
                            if guard.signaled.remove(handle) {
                                late_ready.push(*src_id);
                            }
                        }
                        if !late_ready.is_empty() {
                            return Ok(PollResult::SourcesReady(late_ready));
                        }
                        return Ok(PollResult::Timeout);
                    }
                }
                None => {
                    guard = cvar.wait(guard).unwrap();
                }
            }
        }
    }
}