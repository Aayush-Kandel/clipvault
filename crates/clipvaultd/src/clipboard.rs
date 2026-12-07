//! Hidden `HWND_MESSAGE` window that receives `WM_CLIPBOARDUPDATE` and session
//! end notifications, plus the clipboard capture path used by the daemon.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use clipvault_core::event_loop::win32::Win32Event;
use clipvault_core::image::{Bitmap, ImageError};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::DataExchange::AddClipboardFormatListener;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, RegisterClassW, HMENU,
    WINDOW_EX_STYLE, WM_CLIPBOARDUPDATE,
    WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW, WS_OVERLAPPED,
};

const CLASS_NAME: &str = "ClipVaultMessageWindow";

static WAKE_EVENT: AtomicIsize = AtomicIsize::new(0);
static SESSION_ENDING: AtomicBool = AtomicBool::new(false);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLIPBOARDUPDATE => {
            let handle = WAKE_EVENT.load(Ordering::Acquire);
            if handle != 0 {
                let _ = windows::Win32::System::Threading::SetEvent(HANDLE(handle as *mut _));
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => {
            SESSION_ENDING.store(true, Ordering::Release);
            LRESULT(1)
        }
        WM_ENDSESSION => {
            SESSION_ENDING.store(true, Ordering::Release);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct ClipboardListener {
    hwnd: HWND,
    event: Win32Event,
}

impl ClipboardListener {
    pub fn create() -> io::Result<Self> {
        let event = Win32Event::new(true, false)?;
        WAKE_EVENT.store(event.handle().0 as isize, Ordering::Release);

        let class_w = wide(CLASS_NAME);
        let instance = unsafe { GetModuleHandleW(PCWSTR::null()) }
            .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("GetModuleHandleW: {e}")))?;

        let hinstance = HINSTANCE(instance.0);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        unsafe {
            RegisterClassW(&wc);
        }

        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_w.as_ptr()),
                PCWSTR(class_w.as_ptr()),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                HMENU::default(),
                hinstance,
                None,
            )
        }
        .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("CreateWindowExW: {e}")))?;

        unsafe {
            AddClipboardFormatListener(hwnd).map_err(|e| {
                io::Error::new(io::ErrorKind::Other, format!("AddClipboardFormatListener: {e}"))
            })?;
        }

        Ok(Self { hwnd, event })
    }

    pub fn event_handle(&self) -> HANDLE {
        self.event.handle()
    }

    pub fn reset(&self) {
        let _ = self.event.reset();
    }


}

impl Drop for ClipboardListener {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
        WAKE_EVENT.store(0, Ordering::Release);
    }
}

/// What a clipboard read produced.
pub enum Captured {
    Text(String),
    Image(Bitmap),
    Empty,
}

pub enum CaptureError {
    /// Another process holds the clipboard open; retry on the timer heap.
    Busy,
    Failed(String),
}

/// Read the clipboard, preferring text and falling back to an image.
pub fn capture() -> Result<Captured, CaptureError> {
    match clipvault_core::clip::read_text() {
        Ok(Some(text)) => {
            if text.trim().is_empty() {
                return Ok(Captured::Empty);
            }
            return Ok(Captured::Text(text));
        }
        Ok(None) => {}
        Err(e) if is_busy(&e) => return Err(CaptureError::Busy),
        Err(e) => return Err(CaptureError::Failed(e.to_string())),
    }

    match clipvault_core::clip::read_dib() {
        Ok(Some(dib)) => match clipvault_core::image::dib_to_rgba(&dib) {
            Ok(bitmap) => Ok(Captured::Image(bitmap)),
            Err(ImageError(msg)) => Err(CaptureError::Failed(format!("DIB conversion failed: {msg}"))),
        },
        Ok(None) => Ok(Captured::Empty),
        Err(e) if is_busy(&e) => Err(CaptureError::Busy),
        Err(e) => Err(CaptureError::Failed(e.to_string())),
    }
}

fn is_busy(err: &io::Error) -> bool {
    // ERROR_ACCESS_DENIED (5) when another app has the clipboard open.
    err.raw_os_error() == Some(5)
}
