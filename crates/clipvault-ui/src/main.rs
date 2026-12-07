//! `clipvault-ui` — a minimal native Win32 + Direct2D list of copied entries.
//!
//! The window shows nothing but what was copied: text lines and image
//! thumbnails. Clicking or arrow keys only move the highlight; Enter or a
//! double-click puts the highlighted entry back on the clipboard, so a plain
//! Ctrl+V pastes it. Navigation never copies, so the list never re-sorts while
//! it is being browsed.
//!
//! The UI never touches the database: every read and mutation goes through the
//! daemon over the Named Pipe protocol.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod render;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use clipvault_core::config::{parse_config, KeyModifier};
use clipvault_core::image::{decode_png, Bitmap};
use clipvault_core::ipc::pipe::PipeClient;
use clipvault_core::ipc::{Request, Response};
use clipvault_core::storage::BlobStore;
use clipvault_core::storage::Paths;
use render::{Frame, Renderer, RowItem, Theme};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, UpdateWindow, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    MOD_WIN,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, IsWindowVisible, LoadCursorW, LoadIconW,
    PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer, ShowWindow, TrackPopupMenu,
    TranslateMessage, CS_DBLCLKS, IDC_ARROW, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG, SW_HIDE,
    SW_SHOW, TPM_RIGHTBUTTON, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DPICHANGED, WM_HOTKEY,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SIZE,
    WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const WM_TRAY: u32 = WM_APP + 1;
const TIMER_REFRESH: usize = 1;
const HOTKEY_ID: i32 = 1;
const MENU_SHOW: usize = 1;
const MENU_THEME: usize = 2;
const MENU_QUIT: usize = 3;
const REFRESH_MS: u32 = 1500;
const MAX_ITEMS: u32 = 1000;
const ROW_HEIGHT: f32 = 54.0;
/// Width of the decoded thumbnail cache, in pixels on the longest side.
const THUMB_PX: u32 = 96;

macro_rules! with_app {
    ($f:expr) => {
        with_app($f)
    };
}

#[derive(Debug, Clone)]
struct ItemView {
    id: i64,
    preview: String,
    blob_hash: Option<String>,
    is_image: bool,
}

struct App {
    renderer: Renderer,
    theme: Theme,
    items: Vec<ItemView>,
    selected: usize,
    scroll: usize,
    /// When true the next refresh scrolls the view back to the selected row.
    /// Wheel scrolling clears it so the view stays where the user put it.
    follow_selection: bool,
    /// Leftover wheel delta from precision touchpads, which report small steps.
    wheel_accum: i32,
    thumbs: Vec<(i64, Bitmap)>,
    library_dir: PathBuf,
    offline: bool,
}

/// Scale a decoded picture down to `max` pixels on its longest side so the list
/// keeps small bitmaps in memory instead of whole screenshots.
fn thumbnail(source: &Bitmap, max: u32) -> Bitmap {
    if source.width <= max && source.height <= max {
        return source.clone();
    }
    if source.width == 0 || source.height == 0 {
        return source.clone();
    }
    let scale = (max as f32 / source.width as f32).min(max as f32 / source.height as f32);
    let width = ((source.width as f32 * scale).round() as u32).max(1);
    let height = ((source.height as f32 * scale).round() as u32).max(1);
    let expected = (source.width as usize) * (source.height as usize) * 4;
    if source.rgba.len() < expected {
        return source.clone();
    }
    let mut rgba = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height {
        let sy = (y as u64 * source.height as u64 / height as u64) as u32;
        for x in 0..width {
            let sx = (x as u64 * source.width as u64 / width as u64) as u32;
            let from = ((sy as usize * source.width as usize) + sx as usize) * 4;
            let to = ((y as usize * width as usize) + x as usize) * 4;
            rgba[to..to + 4].copy_from_slice(&source.rgba[from..from + 4]);
        }
    }
    Bitmap {
        width,
        height,
        rgba,
    }
}

impl App {
    /// Rows that fit in the client area, at least one.
    fn visible_rows(&self) -> usize {
        let (_, height) = self.renderer.size();
        ((height / ROW_HEIGHT).floor() as usize).max(1)
    }

    fn max_scroll(&self) -> usize {
        self.items.len().saturating_sub(self.visible_rows())
    }

    fn clamp_scroll(&mut self) {
        if self.scroll > self.max_scroll() {
            self.scroll = self.max_scroll();
        }
    }

    /// Scroll the minimum amount that puts the selected row on screen.
    fn reveal_selected(&mut self) {
        let visible = self.visible_rows();
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + visible {
            self.scroll = self.selected + 1 - visible;
        }
        self.clamp_scroll();
    }

    /// Move the viewport without touching the selection or the clipboard.
    fn scroll_by(&mut self, rows: isize) {
        let max = self.max_scroll() as isize;
        self.scroll = (self.scroll as isize + rows).clamp(0, max) as usize;
    }

    /// One wheel notch scrolls three rows; touchpad deltas are accumulated so
    /// small movements still scroll.
    fn scroll_wheel(&mut self, delta: i16) {
        self.wheel_accum += delta as i32;
        let notches = self.wheel_accum / 120;
        if notches == 0 {
            return;
        }
        self.wheel_accum -= notches * 120;
        self.follow_selection = false;
        self.scroll_by(-(notches as isize) * 3);
    }

    fn refresh(&mut self) {
        // Copying an entry bumps it to the top of the daemon's history, so both
        // the selection and the top visible row follow their item ids instead
        // of a row index that the reorder would shift.
        let keep = self.items.get(self.selected).map(|item| item.id);
        let anchor = self.items.get(self.scroll).map(|item| item.id);
        match PipeClient::call(Request::List {
            search: None,
            limit: MAX_ITEMS,
            pinned_only: false,
        }) {
            Ok(Response::Items(items)) => {
                self.offline = false;
                self.items = items
                    .into_iter()
                    .map(|item| ItemView {
                        id: item.id,
                        preview: item.preview,
                        blob_hash: item.blob_hash,
                        is_image: item.kind == clipvault_core::storage::ClipKind::Image,
                    })
                    .collect();
                if let Some(index) = keep.and_then(|id| self.items.iter().position(|i| i.id == id)) {
                    self.selected = index;
                }
                if self.selected >= self.items.len() {
                    self.selected = self.items.len().saturating_sub(1);
                }
                if self.follow_selection {
                    self.reveal_selected();
                } else if let Some(index) = anchor
                    .and_then(|id| self.items.iter().position(|i| i.id == id))
                {
                    self.scroll = index;
                    self.clamp_scroll();
                } else {
                    self.clamp_scroll();
                }
                self.drop_stale_thumbs();
            }
            Ok(_) => {
                self.offline = false;
            }
            Err(_) => {
                self.offline = true;
                self.items.clear();
                self.thumbs.clear();
                self.selected = 0;
                self.scroll = 0;
                self.follow_selection = false;
                self.wheel_accum = 0;
            }
        }
    }

    fn drop_stale_thumbs(&mut self) {
        let live: Vec<i64> = self.items.iter().map(|item| item.id).collect();
        self.thumbs.retain(|(id, _)| live.contains(id));
    }

    /// Decode thumbnails for the image rows currently on screen.
    fn ensure_thumbs(&mut self, visible: usize) {
        let first = self.scroll.min(self.items.len());
        let end = (first + visible + 1).min(self.items.len());
        let wanted: Vec<(i64, Option<String>)> = self.items[first..end]
            .iter()
            .filter(|item| item.is_image)
            .map(|item| (item.id, item.blob_hash.clone()))
            .collect();
        self.thumbs.retain(|(id, _)| {
            self.items
                .iter()
                .any(|item| item.is_image && item.id == *id)
        });
        for (id, hash) in wanted {
            if self.thumbs.iter().any(|(cached, _)| *cached == id) {
                continue;
            }
            let Some(hash) = hash else { continue };
            let Some(bytes) = self.load_blob(&hash) else {
                continue;
            };
            if let Ok(bitmap) = decode_png(&bytes) {
                self.thumbs.push((id, thumbnail(&bitmap, THUMB_PX)));
            }
        }
    }

    fn load_blob(&self, hash: &str) -> Option<Vec<u8>> {
        let store = BlobStore::new(&self.library_dir).ok()?;
        store.get(hash).ok()
    }

    /// Put one stored entry back on the clipboard, as text or as a picture, so a
    /// plain Ctrl+V in another application pastes it.
    fn copy_to_clipboard(&self, id: i64) -> Result<(), String> {
        match PipeClient::call(Request::Get { id }) {
            Ok(Response::Item(Some(item))) => match item.kind {
                clipvault_core::storage::ClipKind::Image => {
                    let hash = item
                        .blob_hash
                        .ok_or_else(|| format!("item #{id} has no image payload"))?;
                    let bytes = self
                        .load_blob(&hash)
                        .ok_or_else(|| format!("item #{id} image blob is missing"))?;
                    let bitmap = decode_png(&bytes).map_err(|e| e.to_string())?;
                    clipvault_core::clip::set_image(&bitmap).map_err(|e| e.to_string())
                }
                clipvault_core::storage::ClipKind::Text => match item.content {
                    Some(text) => clipvault_core::clip::set_text(&text).map_err(|e| e.to_string()),
                    None => Err(format!("item #{id} has no text payload")),
                },
            },
            Ok(Response::Item(None)) => Err(format!("item #{id} vanished")),
            Ok(other) => Err(other.summary()),
            Err(e) => Err(e.to_string()),
        }
    }

    fn copy_selected(&mut self) {
        let Some(id) = self.items.get(self.selected).map(|item| item.id) else {
            return;
        };
        self.follow_selection = true;
        let _ = self.copy_to_clipboard(id);
        self.refresh();
    }

    /// Move the highlight to `index` and scroll it into view. Navigation never
    /// touches the clipboard: copying an entry bumps it to the top of the
    /// daemon's history, which would re-sort the list under the arrow keys.
    fn select_index(&mut self, index: usize) {
        if index >= self.items.len() {
            return;
        }
        self.selected = index;
        self.follow_selection = true;
        self.reveal_selected();
    }

    fn move_selection(&mut self, delta: isize) {
        if self.items.is_empty() {
            return;
        }
        let max = self.items.len() as isize - 1;
        let next = (self.selected as isize + delta).clamp(0, max) as usize;
        if next == self.selected {
            return;
        }
        self.selected = next;
        self.follow_selection = true;
        self.reveal_selected();
    }

    fn delete_selected(&mut self) {
        let Some(id) = self.items.get(self.selected).map(|item| item.id) else {
            return;
        };
        let _ = PipeClient::call(Request::Delete { id });
        self.refresh();
    }

    fn toggle_theme(&mut self) {
        self.theme = self.theme.other();
        apply_titlebar_theme(self.renderer.hwnd(), self.theme);
    }

    fn row_items(&self) -> Vec<RowItem> {
        self.items
            .iter()
            .map(|item| RowItem {
                id: item.id,
                preview: item.preview.clone(),
                is_image: item.is_image,
            })
            .collect()
    }
}

/// Launch the daemon next to this executable when nothing answers on the pipe.
fn ensure_daemon() {
    if PipeClient::call(Request::Ping).is_ok() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let daemon = dir.join("clipvaultd.exe");
    if !daemon.exists() {
        return;
    }
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new(daemon)
        .arg("--daemon")
        .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    for _ in 0..40 {
        if PipeClient::call(Request::Ping).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn apply_titlebar_theme(hwnd: HWND, theme: Theme) {
    let dark: i32 = if theme == Theme::Dark { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

thread_local! {
    static APP: RefCell<Option<Rc<RefCell<App>>>> = const { RefCell::new(None) };
}

fn with_app(f: impl FnOnce(&mut App)) {
    APP.with(|slot| {
        if let Some(app) = slot.borrow().clone() {
            if let Ok(mut app) = app.try_borrow_mut() {
                f(&mut app);
            }
        }
    });
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hit_row(app: &App, px: f32, py: f32) -> Option<usize> {
    let (width, height) = app.renderer.size();
    let x = px / app.renderer.scale;
    let y = py / app.renderer.scale;
    if !(0.0..=height).contains(&y) || !(0.0..=width).contains(&x) {
        return None;
    }
    let index = app.scroll + (y / ROW_HEIGHT).floor() as usize;
    if index < app.items.len() {
        Some(index)
    } else {
        None
    }
}

fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    unsafe {
        let _ = BeginPaint(hwnd, &mut ps);
    }
    if let Some(shared) = APP.with(|s| s.borrow().clone()) {
        if let Ok(mut app) = shared.try_borrow_mut() {
            app.renderer.sync_size();
            let (width, height) = app.renderer.size();
            let visible = app.visible_rows();
            app.clamp_scroll();
            app.ensure_thumbs(visible);
            let rows = app.row_items();
            let empty = if app.offline {
                "ClipVault is not running"
            } else {
                "Nothing copied yet"
            };
            // Moved out of the app while the renderer borrows it mutably.
            let thumbs = std::mem::take(&mut app.thumbs);
            let frame = Frame {
                width,
                height,
                palette: app.theme.palette(),
                items: &rows,
                thumbs: &thumbs,
                selected: app.selected,
                scroll: app.scroll,
                empty_message: empty,
                row_height: ROW_HEIGHT,
            };
            if app.renderer.begin() {
                app.renderer.draw(&frame);
                app.renderer.end();
            }
            app.thumbs = thumbs;
        }
    }
    unsafe {
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xFFFF) as u32;
            let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
            with_app!(|app| app.renderer.resize(width, height));
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as f32;
            with_app!(|app| app.renderer.set_scale(dpi));
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let r = *suggested;
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    Default::default(),
                );
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == TIMER_REFRESH => {
            if IsWindowVisible(hwnd).as_bool() {
                with_app!(|app| app.refresh());
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wparam.0 as u32;
            let ctrl = unsafe { GetKeyState(0x11) } < 0;
            match key {
                0x26 => with_app!(|app| app.move_selection(-1)),
                0x28 => with_app!(|app| app.move_selection(1)),
                0x21 => with_app!(|app| app.move_selection(-8)),
                0x22 => with_app!(|app| app.move_selection(8)),
                0x0D => {
                    // Enter picks the highlighted entry and hides the window, so
                    // a plain Ctrl+V in the previous app pastes it.
                    with_app!(|app| app.copy_selected());
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                0x2E => with_app!(|app| app.delete_selected()),
                0x44 if ctrl => with_app!(|app| app.toggle_theme()),
                0x74 => with_app!(|app| app.refresh()),
                0x1B => {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                _ => {}
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            // Mouse coordinates are physical pixels; the layout is in DIPs.
            let px = (lparam.0 & 0xFFFF) as i16 as f32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            with_app!(|app| {
                if let Some(index) = hit_row(app, px, py) {
                    app.select_index(index);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let px = (lparam.0 & 0xFFFF) as i16 as f32;
            let py = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut picked = false;
            with_app!(|app| {
                if let Some(index) = hit_row(app, px, py) {
                    app.select_index(index);
                    app.copy_selected();
                    picked = true;
                }
            });
            // Hide the window so the user lands back in the app they were using
            // and a plain Ctrl+V pastes the entry they just picked.
            if picked {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16;
            with_app!(|app| app.scroll_wheel(delta));
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_HOTKEY if wparam.0 == HOTKEY_ID as usize => {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                with_app!(|app| app.refresh());
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match wparam.0 & 0xFFFF {
                MENU_SHOW => {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(hwnd);
                }
                MENU_THEME => with_app!(|app| app.toggle_theme()),
                MENU_QUIT => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_TRAY => {
            if lparam.0 as u32 == WM_RBUTTONUP {
                unsafe {
                    if let Ok(menu) = CreatePopupMenu() {
                        let _ = AppendMenuW(menu, MF_STRING, MENU_SHOW, w!("Show ClipVault"));
                        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                        let _ = AppendMenuW(menu, MF_STRING, MENU_THEME, w!("Toggle theme"));
                        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));
                        let mut point = POINT::default();
                        let _ = GetCursorPos(&mut point);
                        let _ = SetForegroundWindow(hwnd);
                        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, point.x, point.y, 0, hwnd, None);
                        let _ = DestroyMenu(menu);
                    }
                }
            } else if lparam.0 as u32 == 0x0203 {
                // WM_LBUTTONDBLCLK on the tray icon.
                let visible = IsWindowVisible(hwnd).as_bool();
                let _ = ShowWindow(hwnd, if visible { SW_HIDE } else { SW_SHOW });
                if !visible {
                    let _ = SetForegroundWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn system_prefers_dark() -> bool {
    let key_path = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        ) != windows::Win32::Foundation::ERROR_SUCCESS
        {
            return true;
        }
        let name = wide("AppsUseLightTheme");
        let mut value = 1u32;
        let mut size = 4u32;
        let status = RegQueryValueExW(
            key,
            PCWSTR(name.as_ptr()),
            None,
            None,
            Some(&mut value as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(key);
        status == windows::Win32::Foundation::ERROR_SUCCESS && value == 0
    }
}

fn main() -> windows::core::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        let instance = GetModuleHandleW(PCWSTR::null())?;
        let class_name = wide("ClipVaultMainWindow");
        let wc = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: HINSTANCE(instance.0),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let title = wide("ClipVault");
        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            140,
            100,
            460,
            660,
            None,
            None,
            HINSTANCE(instance.0),
            None,
        )?;

        let dpi = GetDpiForWindow(hwnd) as f32;
        let theme = if system_prefers_dark() {
            Theme::Dark
        } else {
            Theme::Light
        };

        let paths = Paths::from_env();
        let config = std::fs::read_to_string(paths.config_file())
            .ok()
            .and_then(|text| parse_config(&text).ok());

        // Blobs are content-addressed files inside the active library; the config
        // may point a library at a custom directory.
        let library_dir = match &config {
            Some(cfg) => match cfg.storage.libraries.get(&cfg.storage.active_library) {
                Some(dir) => PathBuf::from(dir),
                None => paths.library_dir(&cfg.storage.active_library),
            },
            None => paths.library_dir("default"),
        };

        let renderer = Renderer::new(hwnd, dpi)?;
        let mut app = App {
            renderer,
            theme,
            items: Vec::new(),
            selected: 0,
            scroll: 0,
            follow_selection: false,
            wheel_accum: 0,
            thumbs: Vec::new(),
            library_dir,
            offline: false,
        };
        apply_titlebar_theme(hwnd, theme);
        ensure_daemon();
        app.refresh();

        let shared = Rc::new(RefCell::new(app));
        APP.with(|slot| *slot.borrow_mut() = Some(Rc::clone(&shared)));

        // Global hotkey from the shared config (defaults to Ctrl+Shift+V).
        let mut modifiers = MOD_NOREPEAT;
        let mut vk = 'V' as u32;
        if let Some(cfg) = &config {
            for modifier in &cfg.hotkeys.open_history.modifiers {
                modifiers |= match modifier {
                    KeyModifier::Ctrl => MOD_CONTROL,
                    KeyModifier::Alt => MOD_ALT,
                    KeyModifier::Shift => MOD_SHIFT,
                    KeyModifier::Win => MOD_WIN,
                };
            }
            if let Some(ch) = cfg.hotkeys.open_history.key.chars().next() {
                vk = ch.to_ascii_uppercase() as u32;
            }
        } else {
            modifiers |= MOD_CONTROL | MOD_SHIFT;
        }
        let hotkey_ok = RegisterHotKey(hwnd, HOTKEY_ID, modifiers, vk).is_ok();
        if !hotkey_ok {
            let _ = RegisterHotKey(
                hwnd,
                HOTKEY_ID,
                MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                'V' as u32,
            );
        }

        add_tray_icon(hwnd);
        SetTimer(hwnd, TIMER_REFRESH, REFRESH_MS, None);
        let _ = UpdateWindow(hwnd);

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }

        remove_tray_icon(hwnd);
        if hotkey_ok {
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        }
    }
    Ok(())
}

fn add_tray_icon(hwnd: HWND) {
    unsafe {
        let Ok(icon) = LoadIconW(None, IDI_APPLICATION) else {
            return;
        };
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        let tip: Vec<u16> = "ClipVault — Ctrl+Shift+V".encode_utf16().collect();
        data.szTip[..tip.len()].copy_from_slice(&tip);
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    unsafe {
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    }
}
