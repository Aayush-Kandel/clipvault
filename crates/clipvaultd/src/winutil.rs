//! Single-instance enforcement, auto-start registration, foreground-app
//! detection for privacy exclusions, and detached process launching.

use std::io;
use std::path::{Path, PathBuf};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE, WIN32_ERROR,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "ClipVault";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error(context: &str) -> io::Error {
    let err = io::Error::last_os_error();
    io::Error::new(err.kind(), format!("{context}: {err}"))
}

fn win32_status(context: &str, status: WIN32_ERROR) -> io::Error {
    let code = io::Error::from_raw_os_error(status.0 as i32);
    io::Error::new(io::ErrorKind::Other, format!("{context} failed: {code}"))
}

/// Owns the per-user daemon mutex. `try_acquire` returns `None` when another
/// daemon already holds it, which is how duplicate launches exit cleanly.
pub struct InstanceMutex {
    handle: HANDLE,
}

impl InstanceMutex {
    pub fn try_acquire(name: &str) -> io::Result<Option<Self>> {
        let name_w = wide(name);
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(name_w.as_ptr())) }
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("CreateMutexW: {e}")))?;
        if handle.is_invalid() {
            return Err(last_error("CreateMutexW"));
        }
        // A non-null handle plus ERROR_ALREADY_EXISTS means another daemon owns it.
        let already = WIN32_ERROR(unsafe { windows::Win32::Foundation::GetLastError().0 });
        if already == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for InstanceMutex {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_invalid() {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Add or remove `HKCU\...\Run` auto-start (no administrator rights required).
pub fn set_autostart(exe: &Path, enabled: bool) -> io::Result<()> {
    let key_w = wide(RUN_KEY);
    let mut key = HKEY::default();
    let access = if enabled { KEY_SET_VALUE | KEY_QUERY_VALUE } else { KEY_SET_VALUE };
    let status = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(key_w.as_ptr()), 0, access, &mut key)
    };
    if status != ERROR_SUCCESS {
        return Err(win32_status("RegOpenKeyExW", status));
    }

    let value_w = wide(RUN_VALUE);
    let result = if enabled {
        let command = format!("\"{}\" --daemon", exe.display());
        let data: Vec<u16> = command.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2)
        };
        let status = unsafe { RegSetValueExW(key, PCWSTR(value_w.as_ptr()), 0, REG_SZ, Some(bytes)) };
        if status == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(win32_status("RegSetValueExW", status))
        }
    } else {
        // Absent value is not an error for the caller.
        let _ = unsafe { RegDeleteValueW(key, PCWSTR(value_w.as_ptr())) };
        Ok(())
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

/// Executable file name (lowercase) of the current foreground window, if the
/// daemon is allowed to query it. Elevation boundaries yield `None` rather than
/// an error, because an unelevated daemon cannot inspect elevated apps.
pub fn foreground_app_name() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = [0u16; 1024];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buffer.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(process);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buffer[..size as usize]);
        PathBuf::from(path)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
    }
}

pub fn current_exe() -> io::Result<PathBuf> {
    std::env::current_exe()
}
