use std::io;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, BOOL, HANDLE, HWND, WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MSG,
    MWMO_ALERTABLE, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
};

use super::{PollBackend, PollResult, SourceId};

/// Maximum kernel handles supported by `MsgWaitForMultipleObjectsEx`
/// (`MAXIMUM_WAIT_OBJECTS - 1`, reserving one slot for the message queue).
pub const MAX_WIN32_HANDLES: usize = 63;

/// Native Win32 polling backend built directly on `MsgWaitForMultipleObjectsEx`
/// and `PeekMessageW`: no async runtime, no I/O completion ports, zero idle CPU.
pub struct Win32Backend {
    qpc_freq: u64,
    start_ticks: u64,
}

impl Win32Backend {
    pub fn new() -> io::Result<Self> {
        let mut freq: i64 = 0;
        let mut start: i64 = 0;
        unsafe {
            QueryPerformanceFrequency(&mut freq).map_err(win32_err)?;
            QueryPerformanceCounter(&mut start).map_err(win32_err)?;
        }
        Ok(Self {
            qpc_freq: freq.max(1) as u64,
            start_ticks: start.max(0) as u64,
        })
    }

    /// Non-blocking drain of the thread's Win32 message queue.
    pub fn pump_messages() -> usize {
        let mut count = 0usize;
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                count += 1;
            }
        }
        count
    }
}

fn win32_err(e: windows::core::Error) -> io::Error {
    io::Error::new(io::ErrorKind::Other, e.to_string())
}

impl PollBackend for Win32Backend {
    type Handle = HANDLE;

    fn now_ns(&self) -> u64 {
        let mut now: i64 = 0;
        unsafe {
            let _ = QueryPerformanceCounter(&mut now);
        }
        let elapsed = (now.max(0) as u64).saturating_sub(self.start_ticks);
        ((elapsed as u128 * 1_000_000_000u128) / self.qpc_freq as u128) as u64
    }

    fn wait(
        &mut self,
        sources: &[(SourceId, Self::Handle)],
        timeout_ms: Option<u32>,
    ) -> io::Result<PollResult> {
        if sources.len() > MAX_WIN32_HANDLES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "registered handle count {} exceeds the Win32 limit ({})",
                    sources.len(),
                    MAX_WIN32_HANDLES
                ),
            ));
        }

        let handles: Vec<HANDLE> = sources.iter().map(|(_, h)| *h).collect();
        let wait_ms = timeout_ms.unwrap_or(INFINITE);

        let result = unsafe {
            let slice = if handles.is_empty() {
                None
            } else {
                Some(handles.as_slice())
            };
            MsgWaitForMultipleObjectsEx(
                slice,
                wait_ms,
                QS_ALLINPUT,
                MWMO_ALERTABLE | MWMO_INPUTAVAILABLE,
            )
        };

        if result == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }

        let base = WAIT_OBJECT_0.0;
        let count = handles.len() as u32;

        if result.0 >= base && result.0 < base + count {
            let idx = (result.0 - base) as usize;
            return Ok(PollResult::SourcesReady(vec![sources[idx].0]));
        }

        if result.0 == base + count {
            let pumped = Self::pump_messages();
            return Ok(PollResult::MessagesPumped(pumped));
        }

        // WAIT_TIMEOUT, WAIT_IO_COMPLETION or an abandoned mutex: non-fatal wakeups.
        let _ = WAIT_TIMEOUT;
        Ok(PollResult::Timeout)
    }
}

/// Safe RAII wrapper around a Win32 manual- or auto-reset event.
pub struct Win32Event {
    handle: HANDLE,
}

impl Win32Event {
    pub fn new(manual_reset: bool, initial_state: bool) -> io::Result<Self> {
        let handle = unsafe {
            CreateEventW(
                None,
                BOOL::from(manual_reset),
                BOOL::from(initial_state),
                PCWSTR::null(),
            )
            .map_err(win32_err)?
        };
        Ok(Self { handle })
    }

    pub fn handle(&self) -> HANDLE {
        self.handle
    }

    pub fn set(&self) -> io::Result<()> {
        unsafe { SetEvent(self.handle).map_err(win32_err) }
    }

    pub fn reset(&self) -> io::Result<()> {
        unsafe { ResetEvent(self.handle).map_err(win32_err) }
    }
}

impl Drop for Win32Event {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}
