//! Windows Named Pipe transport for ClipVault IPC.
//!
//! The server side is fully overlapped: every instance owns a manual-reset event
//! that the daemon registers in its custom event loop, so accepts and reads wake
//! the loop instead of blocking a thread. The client side is a plain blocking
//! pipe connection used by the CLI and the UI.

use std::io;

use windows::core::PWSTR;
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, BOOL, ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING,
    ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL,
    INVALID_HANDLE_VALUE,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, OpenProcessToken, ResetEvent, SetEvent,
    WaitForSingleObject,
};

use super::protocol::{take_frame, ProtocolError, Request, Response, MAX_FRAME_BYTES};

/// `\\.\pipe\ClipVault_IPC_<UserSID>` — one pipe namespace per logged-in user.
pub fn pipe_name_for_sid(sid: &str) -> String {
    format!(r"\\.\pipe\ClipVault_IPC_{sid}")
}

pub fn pipe_name() -> String {
    match current_user_sid() {
        Ok(sid) => pipe_name_for_sid(&sid),
        Err(_) => format!(r"\\.\pipe\ClipVault_IPC_{}", unsafe {
            GetCurrentProcessId()
        }),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error(context: &str) -> io::Error {
    let err = io::Error::last_os_error();
    io::Error::new(err.kind(), format!("{context}: {err}"))
}

fn win32_error(context: &str, code: windows::core::Error) -> io::Error {
    io::Error::new(io::ErrorKind::Other, format!("{context}: {code}"))
}

/// Normalise a `windows` error into a plain Win32 error code. The crate hands
/// back `HRESULT_FROM_WIN32` values (0x8007xxxx), which would never compare equal
/// to constants such as `ERROR_IO_PENDING` (997).
fn code_of(err: &windows::core::Error) -> u32 {
    let raw = err.code().0 as u32;
    if raw >> 16 == 0x8007 {
        raw & 0xffff
    } else {
        raw
    }
}

fn is_pending(err: &windows::core::Error) -> bool {
    code_of(err) == ERROR_IO_PENDING.0
}

fn is_not_connected(err: &windows::core::Error) -> bool {
    code_of(err) == ERROR_PIPE_CONNECTED.0
}

/// String form of the current user's SID, used for the pipe name and DACL.
pub fn current_user_sid() -> io::Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| win32_error("OpenProcessToken", e))?;

        let mut size = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        if size == 0 {
            let _ = CloseHandle(token);
            return Err(last_error("GetTokenInformation(size)"));
        }
        let mut buffer = vec![0u8; size as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut _),
            size,
            &mut size,
        );
        let _ = CloseHandle(token);
        ok.map_err(|e| win32_error("GetTokenInformation", e))?;

        let token_user = &*(buffer.as_ptr() as *const windows::Win32::Security::TOKEN_USER);
        let mut sid_string = PWSTR::null();
        ConvertSidToStringSidW(token_user.User.Sid, &mut sid_string)
            .map_err(|e| win32_error("ConvertSidToStringSidW", e))?;
        let text = sid_string.to_string().unwrap_or_default();
        let _ = LocalFree(HLOCAL(sid_string.0 as *mut _));
        if text.is_empty() {
            return Err(io::Error::new(io::ErrorKind::Other, "empty SID string"));
        }
        Ok(text)
    }
}

/// Per-user DACL: SYSTEM, Administrators and the owning user get full control.
/// `PIPE_REJECT_REMOTE_CLIENTS` additionally blocks network access.
struct SecurityDescriptor {
    inner: PSECURITY_DESCRIPTOR,
}

impl SecurityDescriptor {
    fn per_user() -> io::Result<Self> {
        let sid = current_user_sid()?;
        let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})");
        let sddl_w = wide(&sddl);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                windows::core::PCWSTR(sddl_w.as_ptr()),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
            .map_err(|e| win32_error("ConvertStringSecurityDescriptorToSecurityDescriptorW", e))?;
        }
        Ok(Self { inner: descriptor })
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.inner.0,
            bInheritHandle: BOOL::from(false),
        }
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        if !self.inner.0.is_null() {
            unsafe {
                let _ = LocalFree(HLOCAL(self.inner.0));
            }
        }
    }
}

fn create_instance(name_w: &[u16]) -> io::Result<HANDLE> {
    let sd = SecurityDescriptor::per_user()?;
    let attrs = sd.attributes();
    let handle = unsafe {
        CreateNamedPipeW(
            windows::core::PCWSTR(name_w.as_ptr()),
            // FILE_FLAG_OVERLAPPED is what makes ConnectNamedPipe/ReadFile use the
            // OVERLAPPED structures and signal our events.
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            Some(&attrs),
        )
    };
    if handle.is_invalid() || handle == INVALID_HANDLE_VALUE {
        return Err(last_error("CreateNamedPipeW"));
    }
    Ok(handle)
}

fn new_event() -> io::Result<HANDLE> {
    unsafe {
        CreateEventW(
            None,
            BOOL::from(true),
            BOOL::from(false),
            windows::core::PCWSTR::null(),
        )
        .map_err(|e| win32_error("CreateEventW", e))
    }
}

fn is_gone_code(code: u32) -> bool {
    code == ERROR_BROKEN_PIPE.0
        || code == ERROR_PIPE_NOT_CONNECTED.0
        || code == ERROR_OPERATION_ABORTED.0
}

// --------------------------------------------------------------- server -----

struct Listener {
    handle: HANDLE,
    /// Borrowed from `PipeServer`: the same event is reused for every listening
    /// instance so the event loop can register one stable handle and keep it.
    event: HANDLE,
    ov: Box<OVERLAPPED>,
    /// `ConnectNamedPipe` already reported a client (synchronous completion or
    /// `ERROR_PIPE_CONNECTED`), so no overlapped result has to be reaped.
    connected: bool,
    /// Whether this listener still owns `handle`. Handing the pipe to a
    /// `Connection` clears it so `Drop` never disconnects a live client.
    owned: bool,
}

impl Listener {
    fn create(name_w: &[u16], event: HANDLE) -> io::Result<Self> {
        let handle = create_instance(name_w)?;
        let mut ov: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
        ov.hEvent = event;
        let mut listener = Self {
            handle,
            event,
            ov,
            connected: false,
            owned: true,
        };
        listener.begin_connect()?;
        Ok(listener)
    }

    fn begin_connect(&mut self) -> io::Result<()> {
        unsafe {
            let _ = ResetEvent(self.event);
        }
        self.connected = false;
        let result = unsafe { ConnectNamedPipe(self.handle, Some(&mut *self.ov as *mut OVERLAPPED)) };
        match result {
            Ok(()) => {
                // A client was already waiting: finish synchronously.
                self.connected = true;
                unsafe {
                    let _ = SetEvent(self.event);
                }
                Ok(())
            }
            Err(e) => {
                if is_pending(&e) {
                    Ok(())
                } else if is_not_connected(&e) {
                    self.connected = true;
                    unsafe {
                        let _ = SetEvent(self.event);
                    }
                    Ok(())
                } else {
                    Err(win32_error("ConnectNamedPipe", e))
                }
            }
        }
    }

    /// Reap the completed connect, returning the connected pipe handle.
    fn take_connected(&mut self) -> io::Result<Option<HANDLE>> {
        if !self.connected {
            let mut transferred = 0u32;
            let done = unsafe {
                GetOverlappedResult(self.handle, &*self.ov, &mut transferred, BOOL::from(false))
            };
            match done {
                Ok(()) => {}
                Err(e) if is_not_connected(&e) => {}
                // Not completed yet: keep waiting on the same instance.
                Err(e) if code_of(&e) == ERROR_IO_INCOMPLETE.0 => return Ok(None),
                Err(e) if is_gone_code(code_of(&e)) => return Ok(None),
                Err(e) => return Err(win32_error("GetOverlappedResult(accept)", e)),
            }
        }
        let handle = self.handle;
        self.owned = false; // ownership moves to the Connection
        self.connected = false;
        Ok(Some(handle))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        unsafe {
            if self.owned {
                let _ = DisconnectNamedPipe(self.handle);
                let _ = CloseHandle(self.handle);
            }
            // `event` is owned by PipeServer, never closed here.
        }
    }
}

/// One connected client pipe with overlapped read/write primitives.
pub struct Connection {
    pipe: HANDLE,
    read_event: HANDLE,
    write_event: HANDLE,
    read_ov: Box<OVERLAPPED>,
    write_ov: Box<OVERLAPPED>,
    read_buf: Box<[u8]>,
    partial: Vec<u8>,
    read_pending: bool,
}

impl Connection {
    fn new(pipe: HANDLE) -> io::Result<Self> {
        let read_event = new_event()?;
        let write_event = new_event()?;
        let mut read_ov: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
        read_ov.hEvent = read_event;
        let mut write_ov: Box<OVERLAPPED> = Box::new(unsafe { std::mem::zeroed() });
        write_ov.hEvent = write_event;
        let mut conn = Self {
            pipe,
            read_event,
            write_event,
            read_ov,
            write_ov,
            read_buf: vec![0u8; 64 * 1024].into_boxed_slice(),
            partial: Vec::new(),
            read_pending: false,
        };
        conn.begin_read()?;
        Ok(conn)
    }

    pub fn read_event(&self) -> HANDLE {
        self.read_event
    }

    fn begin_read(&mut self) -> io::Result<()> {
        unsafe {
            let _ = ResetEvent(self.read_event);
        }
        let result = unsafe {
            ReadFile(
                self.pipe,
                Some(&mut self.read_buf[..]),
                None,
                Some(&mut *self.read_ov as *mut OVERLAPPED),
            )
        };
        match result {
            Ok(()) => {
                self.read_pending = true;
                unsafe {
                    let _ = SetEvent(self.read_event);
                }
                Ok(())
            }
            Err(e) if is_pending(&e) => {
                self.read_pending = true;
                Ok(())
            }
            Err(e) if is_gone_code(code_of(&e)) => Ok(()),
            Err(e) => Err(win32_error("ReadFile", e)),
        }
    }

    /// Complete a pending read, returning decoded requests and a closed flag.
    pub fn complete_read(&mut self) -> io::Result<(Vec<Request>, bool)> {
        if !self.read_pending {
            self.begin_read()?;
            return Ok((Vec::new(), false));
        }
        self.read_pending = false;

        let mut transferred = 0u32;
        if let Err(e) = unsafe {
            GetOverlappedResult(self.pipe, &*self.read_ov, &mut transferred, BOOL::from(false))
        } {
            if is_gone_code(code_of(&e)) {
                return Ok((Vec::new(), true));
            }
            return Err(win32_error("GetOverlappedResult(read)", e));
        }

        if transferred == 0 {
            return Ok((Vec::new(), true));
        }

        self.partial
            .extend_from_slice(&self.read_buf[..transferred as usize]);
        if self.partial.len() > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "client exceeded the maximum buffered frame size",
            ));
        }

        let mut requests = Vec::new();
        loop {
            match take_frame(&self.partial) {
                Ok(Some((frame, consumed))) => {
                    let request = Request::decode(frame).map_err(|e: ProtocolError| {
                        io::Error::new(io::ErrorKind::InvalidData, e.to_string())
                    })?;
                    requests.push(request);
                    self.partial.drain(..consumed);
                }
                Ok(None) => break,
                Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
            }
        }

        self.begin_read()?;
        Ok((requests, false))
    }

    /// Write one encoded response frame (small, local, bounded wait).
    pub fn write_frame(&mut self, payload: &[u8]) -> io::Result<()> {
        unsafe {
            let _ = ResetEvent(self.write_event);
        }
        let result = unsafe {
            WriteFile(
                self.pipe,
                Some(payload),
                None,
                Some(&mut *self.write_ov as *mut OVERLAPPED),
            )
        };
        match result {
            Ok(()) => Ok(()),
            Err(e) if is_pending(&e) => {
                let mut transferred = 0u32;
                unsafe {
                    let _ = WaitForSingleObject(self.write_event, 5_000);
                    GetOverlappedResult(self.pipe, &*self.write_ov, &mut transferred, BOOL::from(true))
                        .map_err(|e| win32_error("GetOverlappedResult(write)", e))?;
                }
                let _ = transferred;
                Ok(())
            }
            Err(e) => Err(win32_error("WriteFile", e)),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe {
            if !self.pipe.is_invalid() {
                let _ = DisconnectNamedPipe(self.pipe);
                let _ = CloseHandle(self.pipe);
            }
            if !self.read_event.is_invalid() {
                let _ = CloseHandle(self.read_event);
            }
            if !self.write_event.is_invalid() {
                let _ = CloseHandle(self.write_event);
            }
        }
    }
}

/// Overlapped Named Pipe server driven by the daemon's event loop.
pub struct PipeServer {
    name_w: Vec<u16>,
    accept_event: HANDLE,
    listener: Option<Listener>,
    clients: Vec<Option<Connection>>,
}

impl PipeServer {
    pub fn new(name: &str) -> io::Result<Self> {
        let name_w = wide(name);
        let accept_event = new_event()?;
        let listener = Listener::create(&name_w, accept_event)?;
        Ok(Self {
            name_w,
            accept_event,
            listener: Some(listener),
            clients: Vec::new(),
        })
    }

    /// Stable accept handle: identical for every listening instance, so the
    /// event loop registers it exactly once for the server's whole lifetime.
    pub fn listener_event(&self) -> Option<HANDLE> {
        Some(self.accept_event)
    }

    /// Reap a completed accept, returning the new client id if one arrived.
    pub fn try_accept(&mut self) -> io::Result<Option<usize>> {
        let Some(listener) = self.listener.as_mut() else {
            return Ok(None);
        };
        let handle = match listener.take_connected() {
            Ok(Some(h)) => h,
            // Not ready yet: the pending connect keeps running, nothing to redo.
            Ok(None) => return Ok(None),
            Err(_) => {
                listener.begin_connect()?;
                return Ok(None);
            }
        };

        // Retire the consumed instance (its OVERLAPPED, not the pipe or the
        // shared accept event) and immediately listen for the next client.
        self.listener = None;
        self.listener = Some(Listener::create(&self.name_w, self.accept_event)?);

        let conn = Connection::new(handle)?;
        self.clients.push(Some(conn));
        Ok(Some(self.clients.len() - 1))
    }

    pub fn client_event(&self, id: usize) -> Option<HANDLE> {
        self.clients
            .get(id)
            .and_then(|c| c.as_ref())
            .map(|c| c.read_event())
    }

    pub fn client_ids(&self) -> Vec<usize> {
        self.clients
            .iter()
            .enumerate()
            .filter(|(_, c)| c.is_some())
            .map(|(i, _)| i)
            .collect()
    }

    pub fn read(&mut self, id: usize) -> io::Result<(Vec<Request>, bool)> {
        match self.clients.get_mut(id).and_then(|c| c.as_mut()) {
            Some(conn) => conn.complete_read(),
            None => Ok((Vec::new(), true)),
        }
    }

    pub fn write(&mut self, id: usize, response: &Response) -> io::Result<()> {
        let payload = response.encode();
        match self.clients.get_mut(id).and_then(|c| c.as_mut()) {
            Some(conn) => conn.write_frame(&payload),
            None => Ok(()),
        }
    }

    pub fn disconnect(&mut self, id: usize) {
        if let Some(slot) = self.clients.get_mut(id) {
            *slot = None;
        }
    }

    pub fn client_count(&self) -> usize {
        self.clients.iter().filter(|c| c.is_some()).count()
    }
}

impl Drop for PipeServer {
    fn drop(&mut self) {
        unsafe {
            if !self.accept_event.is_invalid() {
                let _ = CloseHandle(self.accept_event);
            }
        }
    }
}

// --------------------------------------------------------------- client -----

/// Blocking IPC client used by the CLI and the UI.
pub struct PipeClient {
    handle: HANDLE,
}

impl PipeClient {
    /// Connect to the daemon, retrying for up to `timeout_ms`.
    pub fn connect(name: &str, timeout_ms: u32) -> io::Result<Self> {
        let name_w = wide(name);
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms as u64);
        loop {
            let handle = unsafe {
                CreateFileW(
                    windows::core::PCWSTR(name_w.as_ptr()),
                    FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            match handle {
                Ok(h) if !h.is_invalid() => return Ok(Self { handle: h }),
                _ => {
                    if std::time::Instant::now() >= deadline {
                        return Err(last_error("ClipVault daemon is not running"));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
            }
        }
    }

    fn write_all(&self, data: &[u8]) -> io::Result<()> {
        let mut written = 0usize;
        while written < data.len() {
            let mut chunk = 0u32;
            unsafe {
                WriteFile(
                    self.handle,
                    Some(&data[written..]),
                    Some(&mut chunk),
                    None,
                )
                .map_err(|e| win32_error("WriteFile(pipe)", e))?;
            }
            if chunk == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "pipe write made no progress"));
            }
            written += chunk as usize;
        }
        Ok(())
    }

    fn read_exact(&self, buf: &mut [u8]) -> io::Result<()> {
        let mut read = 0usize;
        while read < buf.len() {
            let mut chunk = 0u32;
            let ok = unsafe {
                ReadFile(
                    self.handle,
                    Some(&mut buf[read..]),
                    Some(&mut chunk),
                    None,
                )
            };
            if let Err(e) = ok {
                if is_gone_code(code_of(&e)) {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "ClipVault daemon closed the connection",
                    ));
                }
                return Err(win32_error("ReadFile(pipe)", e));
            }
            if chunk == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "ClipVault daemon closed the connection",
                ));
            }
            read += chunk as usize;
        }
        Ok(())
    }

    pub fn request(&mut self, request: &Request) -> io::Result<Response> {
        let payload = request.encode();
        self.write_all(&payload)?;

        let mut len_buf = [0u8; 4];
        self.read_exact(&mut len_buf)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("daemon announced an oversized frame ({len} bytes)"),
            ));
        }
        let mut frame = vec![0u8; len];
        self.read_exact(&mut frame)?;
        Response::decode(&frame).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }

    /// One-shot convenience for CLI commands.
    pub fn call(request: Request) -> io::Result<Response> {
        let mut client = PipeClient::connect(&pipe_name(), 1_500)?;
        client.request(&request)
    }
}

impl Drop for PipeClient {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_invalid() {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// True when a daemon instance is accepting connections.
pub fn is_running(name: &str) -> bool {
    PipeClient::connect(name, 0).is_ok()
}
