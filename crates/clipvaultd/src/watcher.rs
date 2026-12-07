//! Config hot-reload support: a change-notification handle the daemon registers
//! in its event loop, so editing `clipvault.cvconf` reloads settings without a
//! restart and without any polling thread.

use std::io;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::{
    FindFirstChangeNotificationW, FindNextChangeNotification, FILE_NOTIFY_CHANGE_FILE_NAME,
    FILE_NOTIFY_CHANGE_LAST_WRITE,
};

pub struct ConfigWatcher {
    handle: HANDLE,
}

impl ConfigWatcher {
    pub fn watch(dir: &Path) -> io::Result<Self> {
        let dir_w: Vec<u16> = dir
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let filter = FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME;
        let handle = unsafe { FindFirstChangeNotificationW(PCWSTR(dir_w.as_ptr()), false, filter) }
            .map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("FindFirstChangeNotificationW: {e}"))
            })?;
        Ok(Self { handle })
    }

    pub fn handle(&self) -> HANDLE {
        self.handle
    }

    /// Re-arm the notification after the loop observed a change.
    pub fn rearm(&self) -> io::Result<()> {
        unsafe { FindNextChangeNotification(self.handle) }
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("FindNextChangeNotification: {e}")))
    }
}

impl Drop for ConfigWatcher {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}
