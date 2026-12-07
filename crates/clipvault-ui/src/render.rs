//! Minimal Direct2D + DirectWrite renderer: one flat list of copied entries.
//!
//! No header, no footer, no labels — every pixel belongs to clipboard content.
//! The render target carries the monitor DPI, so the layout is written in DIPs.

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1RenderTarget,
    ID2D1SolidColorBrush, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_PROPERTIES,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub background: D2D1_COLOR_F,
    pub text: D2D1_COLOR_F,
    pub muted: D2D1_COLOR_F,
    pub selection: D2D1_COLOR_F,
}

const fn rgb(r: f32, g: f32, b: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a: 1.0 }
}

impl Theme {
    pub fn palette(self) -> Palette {
        match self {
            Theme::Dark => Palette {
                background: rgb(0.067, 0.067, 0.071),
                text: rgb(0.910, 0.910, 0.918),
                muted: rgb(0.400, 0.400, 0.420),
                selection: rgb(0.137, 0.137, 0.145),
            },
            Theme::Light => Palette {
                background: rgb(0.984, 0.984, 0.984),
                text: rgb(0.090, 0.090, 0.098),
                muted: rgb(0.560, 0.560, 0.580),
                selection: rgb(0.914, 0.918, 0.925),
            },
        }
    }

    pub fn other(self) -> Theme {
        match self {
            Theme::Dark => Theme::Light,
            Theme::Light => Theme::Dark,
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct Renderer {
    factory: ID2D1Factory,
    hwnd_target: Option<ID2D1HwndRenderTarget>,
    rt: Option<ID2D1RenderTarget>,
    hwnd: HWND,
    dwrite: IDWriteFactory,
    body: Option<IDWriteTextFormat>,
    brush: Option<ID2D1SolidColorBrush>,
    image_cache: Vec<(i64, ID2D1Bitmap)>,
    dpi: f32,
    pub scale: f32,
}

impl Renderer {
    pub fn new(hwnd: HWND, dpi: f32) -> windows::core::Result<Self> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        let dwrite: IDWriteFactory = unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)? };
        let mut renderer = Self {
            factory,
            hwnd_target: None,
            rt: None,
            hwnd,
            dwrite,
            body: None,
            brush: None,
            image_cache: Vec::new(),
            dpi: dpi.max(96.0),
            scale: (dpi / 96.0).max(1.0),
        };
        renderer.create_device_resources()?;
        Ok(renderer)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn client_size(&self) -> (u32, u32) {
        let mut rect = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rect);
        }
        (
            (rect.right - rect.left).max(1) as u32,
            (rect.bottom - rect.top).max(1) as u32,
        )
    }

    /// Client size in DIPs.
    pub fn size(&self) -> (f32, f32) {
        match &self.rt {
            Some(rt) => {
                let size = unsafe { rt.GetSize() };
                let factor = 96.0 / self.dpi;
                (size.width * factor, size.height * factor)
            }
            None => (0.0, 0.0),
        }
    }

    fn rebuild_formats(&mut self) {
        let family = wide("Segoe UI");
        let locale = wide("en-us");
        if let Ok(format) = unsafe {
            self.dwrite.CreateTextFormat(
                PCWSTR(family.as_ptr()),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0,
                PCWSTR(locale.as_ptr()),
            )
        } {
            unsafe {
                let _ = format.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
                let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            }
            self.body = Some(format);
        }
    }

    fn create_device_resources(&mut self) -> windows::core::Result<()> {
        let hwnd_target = unsafe {
            self.factory.CreateHwndRenderTarget(
                &D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: self.dpi,
                    dpiY: self.dpi,
                    usage: Default::default(),
                    minLevel: Default::default(),
                },
                &D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: self.hwnd,
                    pixelSize: {
                        let (width, height) = self.client_size();
                        D2D_SIZE_U { width, height }
                    },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                },
            )?
        };
        let rt: ID2D1RenderTarget = hwnd_target.cast()?;
        let brush = unsafe { rt.CreateSolidColorBrush(&rgb(1.0, 1.0, 1.0), None)? };
        self.image_cache.clear();
        self.hwnd_target = Some(hwnd_target);
        self.rt = Some(rt);
        self.brush = Some(brush);
        self.rebuild_formats();
        Ok(())
    }

    pub fn set_scale(&mut self, dpi: f32) {
        let new_scale = (dpi / 96.0).max(1.0);
        if (new_scale - self.scale).abs() < 0.01 {
            return;
        }
        self.dpi = dpi.max(96.0);
        self.scale = new_scale;
        self.rt = None;
        self.hwnd_target = None;
        self.brush = None;
        self.rebuild_formats();
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let Some(target) = &self.hwnd_target else {
            return;
        };
        let width = width.max(1);
        let height = height.max(1);
        let current = match &self.rt {
            Some(rt) => unsafe { rt.GetSize() },
            None => return,
        };
        if current.width as u32 == width && current.height as u32 == height {
            return;
        }
        unsafe {
            let _ = target.Resize(&D2D_SIZE_U { width, height });
        }
    }

    /// Match the render target to the window's client area; the first WM_SIZE
    /// arrives before the app exists, so the size comes from the window itself.
    pub fn sync_size(&mut self) {
        if self.rt.is_none() {
            return;
        }
        let (width, height) = self.client_size();
        self.resize(width, height);
    }

    pub fn begin(&mut self) -> bool {
        if self.rt.is_none() && self.create_device_resources().is_err() {
            return false;
        }
        self.sync_size();
        if let Some(rt) = &self.rt {
            unsafe { rt.BeginDraw() };
            return true;
        }
        false
    }

    pub fn end(&mut self) {
        let Some(rt) = &self.rt else { return };
        if unsafe { rt.EndDraw(None, None) }.is_err() {
            self.rt = None;
            self.hwnd_target = None;
            self.brush = None;
            self.image_cache.clear();
        }
    }

    /// Draw `bitmap` scaled to fit inside the given DIP rectangle, centred.
    fn draw_image(
        &mut self,
        id: i64,
        bitmap: &clipvault_core::image::Bitmap,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    ) {
        if bitmap.width == 0 || bitmap.height == 0 || right <= left || bottom <= top {
            return;
        }
        if !self.image_cache.iter().any(|(cached, _)| *cached == id) {
            if self.image_cache.len() >= 64 {
                self.image_cache.clear();
            }
            if let Some(rt) = &self.rt {
                let properties = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_R8G8B8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_IGNORE,
                    },
                    dpiX: 96.0,
                    dpiY: 96.0,
                };
                let created = unsafe {
                    rt.CreateBitmap(
                        D2D_SIZE_U {
                            width: bitmap.width,
                            height: bitmap.height,
                        },
                        Some(bitmap.rgba.as_ptr() as *const _),
                        bitmap.width * 4,
                        &properties as *const _,
                    )
                };
                if let Ok(created) = created {
                    self.image_cache.push((id, created));
                }
            }
        }
        let (Some(rt), Some((_, image))) = (
            &self.rt,
            self.image_cache.iter().find(|(cached, _)| *cached == id),
        ) else {
            return;
        };
        let available_w = right - left;
        let available_h = bottom - top;
        let scale = (available_w / bitmap.width as f32).min(available_h / bitmap.height as f32);
        let width = bitmap.width as f32 * scale;
        let height = bitmap.height as f32 * scale;
        let x = left + (available_w - width) / 2.0;
        let y = top + (available_h - height) / 2.0;
        unsafe {
            rt.DrawBitmap(
                image,
                Some(&D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + width,
                    bottom: y + height,
                }),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
    }

    fn fill(&mut self, color: D2D1_COLOR_F, rect: D2D_RECT_F) {
        let (Some(rt), Some(brush)) = (&self.rt, &self.brush) else {
            return;
        };
        unsafe {
            let _ = brush.SetColor(&color);
            rt.FillRectangle(&rect, brush);
        }
    }

    fn text(
        &mut self,
        color: D2D1_COLOR_F,
        text: &str,
        left: f32,
        top: f32,
        right: f32,
        bottom: f32,
    ) {
        let (Some(rt), Some(brush), Some(format)) = (&self.rt, &self.brush, &self.body) else {
            return;
        };
        let text: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let _ = brush.SetColor(&color);
            rt.DrawText(
                &text,
                format,
                &D2D_RECT_F {
                    left,
                    top,
                    right,
                    bottom,
                },
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Paint one whole frame: just the entries, nothing else.
    pub fn draw(&mut self, frame: &Frame<'_>) {
        let p = frame.palette;
        self.clear(p.background);

        let row_height = frame.row_height;
        let first = frame.scroll.min(frame.items.len());
        for (offset, item) in frame.items[first..].iter().enumerate() {
            let index = first + offset;
            let y = offset as f32 * row_height;
            if y >= frame.height {
                break;
            }
            if index == frame.selected {
                self.fill(
                    p.selection,
                    D2D_RECT_F {
                        left: 0.0,
                        top: y,
                        right: frame.width,
                        bottom: (y + row_height).min(frame.height),
                    },
                );
            }
            if item.is_image {
                let thumb = frame
                    .thumbs
                    .iter()
                    .find(|(id, _)| *id == item.id)
                    .map(|(_, bitmap)| bitmap);
                if let Some(bitmap) = thumb {
                    let left = 16.0;
                    let inset = 8.0;
                    self.draw_image(
                        item.id,
                        bitmap,
                        left,
                        y + inset,
                        left + row_height - inset * 2.0,
                        y + row_height - inset,
                    );
                }
            } else {
                self.text(
                    p.text,
                    &item.preview,
                    16.0,
                    y + row_height / 2.0 - 9.0,
                    frame.width - 16.0,
                    y + row_height / 2.0 + 9.0,
                );
            }
        }

        if frame.items.is_empty() {
            self.text(
                p.muted,
                frame.empty_message,
                16.0,
                20.0,
                frame.width - 16.0,
                48.0,
            );
        }
    }

    fn clear(&mut self, color: D2D1_COLOR_F) {
        if let Some(rt) = &self.rt {
            unsafe { rt.Clear(Some(&color)) };
        }
    }
}

pub struct RowItem {
    pub id: i64,
    pub preview: String,
    pub is_image: bool,
}

pub struct Frame<'a> {
    pub width: f32,
    pub height: f32,
    pub palette: Palette,
    pub items: &'a [RowItem],
    /// Downscaled pictures for image entries, keyed by item id.
    pub thumbs: &'a [(i64, clipvault_core::image::Bitmap)],
    pub selected: usize,
    pub scroll: usize,
    pub empty_message: &'a str,
    pub row_height: f32,
}
