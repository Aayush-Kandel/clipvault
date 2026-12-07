//! Thin, safe-ish wrappers over the Win32 clipboard.
//!
//! Every helper closes the clipboard again on every path (including errors) so
//! a failed capture can never leave the system clipboard locked.

#[cfg(windows)]
mod imp {
    use std::io;

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    pub const CF_DIB: u32 = 8;
    pub const CF_UNICODETEXT: u32 = 13;

    fn last_error(context: &str) -> io::Error {
        let err = io::Error::last_os_error();
        io::Error::new(err.kind(), format!("{context}: {err}"))
    }

    /// Current clipboard sequence number (cheap change detection).
    pub fn sequence_number() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    pub fn has_format(format: u32) -> bool {
        unsafe { IsClipboardFormatAvailable(format).is_ok() }
    }

    /// Open the clipboard, waiting briefly for other processes to release it.
    /// A clipboard viewer or a synchronous `SetClipboardData` in another app can
    /// hold the lock for a few milliseconds, which is not a capture failure.
    fn open() -> io::Result<()> {
        for attempt in 0..10 {
            match unsafe { OpenClipboard(HWND::default()) } {
                Ok(()) => return Ok(()),
                Err(_) => {
                    if attempt < 9 {
                        std::thread::sleep(std::time::Duration::from_millis(6));
                    }
                }
            }
        }
        Err(last_error("OpenClipboard"))
    }

    fn close() {
        unsafe {
            let _ = CloseClipboard();
        }
    }

    /// Read `CF_UNICODETEXT`. Returns `Err` only when the clipboard is locked by
    /// another process (the caller retries via its timer heap).
    pub fn read_text() -> Result<Option<String>, io::Error> {
        open()?;
        let result = (|| {
            if !has_format(CF_UNICODETEXT) {
                return Ok(None);
            }
            let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
            let handle = match handle {
                Ok(h) if !h.is_invalid() => h,
                _ => return Ok(None),
            };
            let global = HGLOBAL(handle.0);
            let ptr = unsafe { GlobalLock(global) };
            if ptr.is_null() {
                return Ok(None);
            }
            let mut len = 0usize;
            let mut text = String::new();
            unsafe {
                let wide = ptr as *const u16;
                while *wide.add(len) != 0 {
                    len += 1;
                    if len > 64 * 1024 * 1024 {
                        break;
                    }
                }
                if len > 0 {
                    let slice = std::slice::from_raw_parts(wide, len);
                    text = String::from_utf16_lossy(slice);
                }
                let _ = GlobalUnlock(global);
            }
            if text.is_empty() {
                Ok(None)
            } else {
                Ok(Some(text))
            }
        })();
        close();
        result
    }

    /// Read the raw `CF_DIB` payload (BITMAPINFOHEADER + pixels).
    pub fn read_dib() -> Result<Option<Vec<u8>>, io::Error> {
        open()?;
        let result = (|| {
            if !has_format(CF_DIB) {
                return Ok(None);
            }
            let handle = match unsafe { GetClipboardData(CF_DIB) } {
                Ok(h) if !h.is_invalid() => h,
                _ => return Ok(None),
            };
            let global = HGLOBAL(handle.0);
            let ptr = unsafe { GlobalLock(global) };
            if ptr.is_null() {
                return Ok(None);
            }
            let bytes = unsafe {
                let header = ptr as *const u8;
                let header_size = u32::from_le_bytes([
                    *header,
                    *header.add(1),
                    *header.add(2),
                    *header.add(3),
                ]) as usize;
                let width = i32::from_le_bytes([
                    *header.add(4),
                    *header.add(5),
                    *header.add(6),
                    *header.add(7),
                ]) as usize;
                let height = i32::from_le_bytes([
                    *header.add(8),
                    *header.add(9),
                    *header.add(10),
                    *header.add(11),
                ]) as usize;
                let bit_count =
                    u16::from_le_bytes([*header.add(14), *header.add(15)]) as usize;
                let stride = ((width * bit_count + 31) / 32) * 4;
                let total = header_size + stride * height;
                let slice = std::slice::from_raw_parts(header, total.min(256 * 1024 * 1024));
                let _ = GlobalUnlock(global);
                slice.to_vec()
            };
            if bytes.len() <= 40 {
                Ok(None)
            } else {
                Ok(Some(bytes))
            }
        })();
        close();
        result
    }

    /// Hand `bytes` to the clipboard as `format`. Windows owns the HGLOBAL after
    /// a successful `SetClipboardData`, so it is only freed on failure.
    fn put_bytes(format: u32, bytes: &[u8]) -> io::Result<()> {
        if bytes.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to place an empty payload on the clipboard",
            ));
        }
        open()?;
        let result = (|| {
            unsafe {
                EmptyClipboard().map_err(|_| last_error("EmptyClipboard"))?;
            }
            let global = unsafe {
                GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|_| last_error("GlobalAlloc"))?
            };
            let ptr = unsafe { GlobalLock(global) };
            if ptr.is_null() {
                unsafe {
                    let _ = GlobalFree(global);
                }
                return Err(last_error("GlobalLock"));
            }
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
                let _ = GlobalUnlock(global);
            }
            match unsafe { SetClipboardData(format, HANDLE(global.0)) } {
                Ok(h) if !h.is_invalid() => Ok(()),
                _ => {
                    unsafe {
                        let _ = GlobalFree(global);
                    }
                    Err(last_error("SetClipboardData"))
                }
            }
        })();
        close();
        result
    }

    /// Build a 32-bit bottom-up `CF_DIB` from an RGBA bitmap so any application
    /// can paste the picture straight out of the clipboard.
    fn bitmap_to_dib(bitmap: &crate::image::Bitmap) -> Vec<u8> {
        let width = bitmap.width as usize;
        let height = bitmap.height as usize;
        let stride = width * 4;
        let pixels = stride * height;
        let mut out = vec![0u8; 40 + pixels];
        out[0..4].copy_from_slice(&40u32.to_le_bytes());
        out[4..8].copy_from_slice(&(width as i32).to_le_bytes());
        out[8..12].copy_from_slice(&(height as i32).to_le_bytes());
        out[12..14].copy_from_slice(&1u16.to_le_bytes());
        out[14..16].copy_from_slice(&32u16.to_le_bytes());
        out[20..24].copy_from_slice(&(pixels as u32).to_le_bytes());
        for row in 0..height {
            let src_row = height - 1 - row;
            let src = &bitmap.rgba[src_row * stride..src_row * stride + stride];
            let dst = 40 + row * stride;
            for col in 0..width {
                let s = col * 4;
                let d = dst + col * 4;
                out[d] = src[s + 2];
                out[d + 1] = src[s + 1];
                out[d + 2] = src[s];
                out[d + 3] = 255;
            }
        }
        out
    }

    /// Replace the clipboard with `bitmap` as a `CF_DIB` image.
    pub fn set_image(bitmap: &crate::image::Bitmap) -> io::Result<()> {
        if bitmap.width == 0 || bitmap.height == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "refusing to place a zero-sized image on the clipboard",
            ));
        }
        put_bytes(CF_DIB, &bitmap_to_dib(bitmap))
    }

    /// Replace the clipboard contents with `text`.
    pub fn set_text(text: &str) -> io::Result<()> {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        open()?;
        let result = (|| {
            unsafe {
                EmptyClipboard().map_err(|_| last_error("EmptyClipboard"))?;
            }
            let bytes = wide.len() * 2;
            let global = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|_| last_error("GlobalAlloc"))? };
            let ptr = unsafe { GlobalLock(global) };
            if ptr.is_null() {
                unsafe {
                    let _ = GlobalFree(global);
                }
                return Err(last_error("GlobalLock"));
            }
            unsafe {
                std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, bytes);
                let _ = GlobalUnlock(global);
            }
            let handle = unsafe { SetClipboardData(CF_UNICODETEXT, HANDLE(global.0)) };
            match handle {
                Ok(h) if !h.is_invalid() => Ok(()),
                _ => {
                    unsafe {
                        let _ = GlobalFree(global);
                    }
                    Err(last_error("SetClipboardData"))
                }
            }
        })();
        close();
        result
    }
}

#[cfg(windows)]
pub use imp::{
    has_format, read_dib, read_text, sequence_number, set_image, set_text, CF_DIB, CF_UNICODETEXT,
};

#[cfg(not(windows))]
pub fn sequence_number() -> u32 {
    0
}
