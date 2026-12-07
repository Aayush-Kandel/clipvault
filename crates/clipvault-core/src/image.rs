//! Clipboard image handling with zero image dependencies.
//!
//! Windows hands clipboard images over as a `CF_DIB` (a `BITMAPINFOHEADER`
//! followed by pixel data). We convert that to RGBA and write a real PNG file so
//! the blob store only ever holds self-describing, lossless payloads.
//!
//! The PNG writer uses zlib "stored" (uncompressed) deflate blocks: valid,
//! byte-exact output with no compression library, and a decoder that only has to
//! understand what we produce.

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Bitmap {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageError(pub String);

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ImageError {}

fn err<T>(msg: impl Into<String>) -> Result<T, ImageError> {
    Err(ImageError(msg.into()))
}

fn read_u16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn read_u32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn read_u32_be(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Maximum accepted pixel count (~64 MPix) to bound memory on hostile payloads.
const MAX_PIXELS: u64 = 64_000_000;

/// Convert a `CF_DIB` payload (BITMAPINFOHEADER + pixels) into RGBA.
pub fn dib_to_rgba(dib: &[u8]) -> Result<Bitmap, ImageError> {
    if dib.len() < 40 {
        return err("DIB payload is shorter than a BITMAPINFOHEADER");
    }
    let header_size = read_u32(dib, 0) as usize;
    if header_size < 40 || header_size > dib.len() {
        return err(format!("unsupported DIB header size {header_size}"));
    }
    let width = read_u32(dib, 4) as i32;
    let height_raw = read_u32(dib, 8) as i32;
    let planes = read_u16(dib, 12);
    let bit_count = read_u16(dib, 14);
    let compression = read_u32(dib, 16);

    if planes != 1 {
        return err(format!("unexpected DIB plane count {planes}"));
    }
    if width <= 0 || height_raw == 0 {
        return err("DIB has a zero or negative dimension");
    }
    if !matches!(bit_count, 24 | 32) {
        return err(format!(
            "unsupported DIB bit depth {bit_count} (only 24- and 32-bit are captured)"
        ));
    }
    if !matches!(compression, 0 | 3) {
        return err(format!(
            "unsupported DIB compression {compression} (BI_RGB and BI_BITFIELDS only)"
        ));
    }

    let width_u = width as u32;
    let height = height_raw.unsigned_abs();
    let top_down = height_raw < 0;
    if width_u as u64 * height as u64 > MAX_PIXELS {
        return err(format!("DIB is too large: {width_u}x{height}"));
    }

    let bytes_per_pixel = (bit_count / 8) as usize;
    let stride = ((width_u as usize * bit_count as usize + 31) / 32) * 4;
    let pixels_len = stride * height as usize;

    // BITFIELDS appends three colour masks after a 40-byte header — but several
    // producers (including .NET's clipboard writer) set BI_BITFIELDS and omit
    // the masks, so only skip them when the payload actually carries them.
    let mut pixel_offset = header_size;
    if compression == 3 && header_size == 40 && dib.len() >= header_size + 12 + pixels_len {
        pixel_offset = header_size + 12;
    }

    let available = dib.len().saturating_sub(pixel_offset);
    let present_rows = available / stride;
    if present_rows == 0 {
        return err(format!(
            "DIB payload is truncated: need {} bytes of pixels, have {available}",
            stride
        ));
    }
    // Tolerate a clipped final row instead of rejecting the whole capture.
    let rows = present_rows.min(height as usize);

    let mut rgba = vec![0u8; width_u as usize * height as usize * 4];
    for row in 0..rows {
        let src_row = if top_down { row } else { height as usize - 1 - row };
        if src_row >= present_rows {
            continue;
        }
        let src = pixel_offset + src_row * stride;
        let dst = row * width_u as usize * 4;
        for col in 0..width_u as usize {
            let s = src + col * bytes_per_pixel;
            let d = dst + col * 4;
            let b = dib[s];
            let g = dib[s + 1];
            let r = dib[s + 2];
            // 32-bit DIBs use the high byte as alpha; many apps leave it at 0,
            // which would mean "fully transparent", so treat 0 as opaque.
            let a = if bit_count == 32 {
                let alpha = dib[s + 3];
                if alpha == 0 { 255 } else { alpha }
            } else {
                255
            };
            rgba[d] = r;
            rgba[d + 1] = g;
            rgba[d + 2] = b;
            rgba[d + 3] = a;
        }
    }

    Ok(Bitmap {
        width: width_u,
        height,
        rgba,
    })
}

// ------------------------------------------------------------- checksums ----

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

// ------------------------------------------------------------------ PNG -----

const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

/// Wrap raw bytes in a zlib stream built from stored deflate blocks.
fn zlib_store(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    out.push(0x78); // CMF: deflate, 32K window
    out.push(0x01); // FLG: no dict, fastest
    let mut offset = 0usize;
    if raw.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    }
    while offset < raw.len() {
        let chunk = (raw.len() - offset).min(65535);
        let last = offset + chunk == raw.len();
        out.push(if last { 0x01 } else { 0x00 });
        out.extend_from_slice(&(chunk as u16).to_le_bytes());
        out.extend_from_slice(&(!(chunk as u16)).to_le_bytes());
        out.extend_from_slice(&raw[offset..offset + chunk]);
        offset += chunk;
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// Inverse of `zlib_store`; rejects streams using actual compression.
fn zlib_unstore(data: &[u8]) -> Result<Vec<u8>, ImageError> {
    if data.len() < 6 {
        return err("zlib stream is too short");
    }
    if data[0] != 0x78 {
        return err(format!("unsupported zlib CMF 0x{:02x}", data[0]));
    }
    let mut out = Vec::new();
    let mut pos = 2usize;
    loop {
        if pos >= data.len() {
            return err("zlib stream ended before the final block");
        }
        let header = data[pos];
        pos += 1;
        let last = header & 1 != 0;
        let kind = (header >> 1) & 0b11;
        if kind != 0 {
            return err(format!(
                "compressed deflate blocks are not supported (block type {kind})"
            ));
        }
        if pos + 4 > data.len() {
            return err("truncated stored block header");
        }
        let len = read_u16(data, pos) as usize;
        let nlen = read_u16(data, pos + 2) as usize;
        if len != (!nlen & 0xffff) {
            return err("stored block length check failed");
        }
        pos += 4;
        if pos + len > data.len() {
            return err("truncated stored block payload");
        }
        out.extend_from_slice(&data[pos..pos + len]);
        pos += len;
        if last {
            break;
        }
    }
    Ok(out)
}

/// Encode a bitmap as a PNG (8-bit RGBA, no interlace, filter type 0).
pub fn encode_png(bitmap: &Bitmap) -> Vec<u8> {
    let expected = bitmap.width as usize * bitmap.height as usize * 4;
    assert_eq!(
        bitmap.rgba.len(),
        expected,
        "bitmap buffer must match its dimensions"
    );

    let mut raw = Vec::with_capacity(expected + bitmap.height as usize);
    for row in 0..bitmap.height as usize {
        raw.push(0); // filter: none
        let start = row * bitmap.width as usize * 4;
        raw.extend_from_slice(&bitmap.rgba[start..start + bitmap.width as usize * 4]);
    }

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&bitmap.width.to_be_bytes());
    ihdr.extend_from_slice(&bitmap.height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // colour type: RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace

    let mut out = Vec::with_capacity(raw.len() + 64);
    out.extend_from_slice(&PNG_SIGNATURE);
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &zlib_store(&raw));
    push_chunk(&mut out, b"IEND", &[]);
    out
}

/// Read the IHDR of a PNG without decoding pixel data.
pub fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || data[0..8] != PNG_SIGNATURE {
        return None;
    }
    if &data[12..16] != b"IHDR" {
        return None;
    }
    Some((read_u32_be(data, 16), read_u32_be(data, 20)))
}

/// Decode a PNG produced by `encode_png` (stored deflate + filter types 0-4).
pub fn decode_png(data: &[u8]) -> Result<Bitmap, ImageError> {
    if data.len() < 8 || data[0..8] != PNG_SIGNATURE {
        return err("not a PNG file");
    }
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut colour_type = 0u8;
    let mut bit_depth = 0u8;
    let mut idat = Vec::new();

    while pos + 8 <= data.len() {
        let len = read_u32_be(data, pos) as usize;
        let kind = &data[pos + 4..pos + 8];
        let body_start = pos + 8;
        let body_end = body_start + len;
        if body_end + 4 > data.len() {
            return err("truncated PNG chunk");
        }
        let body = &data[body_start..body_end];
        match kind {
            b"IHDR" => {
                if len < 13 {
                    return err("PNG IHDR is too short");
                }
                width = read_u32_be(body, 0);
                height = read_u32_be(body, 4);
                bit_depth = body[8];
                colour_type = body[9];
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        pos = body_end + 4;
    }

    if width == 0 || height == 0 {
        return err("PNG has no IHDR dimensions");
    }
    if bit_depth != 8 || colour_type != 6 {
        return err(format!(
            "unsupported PNG format (bit depth {bit_depth}, colour type {colour_type})"
        ));
    }
    let raw = zlib_unstore(&idat)?;
    let bpp = 4usize;
    let stride = width as usize * bpp;
    if raw.len() < height as usize * (stride + 1) {
        return err("PNG pixel data is shorter than its dimensions");
    }

    let mut out = vec![0u8; stride * height as usize];
    let mut prev_row = vec![0u8; stride];
    for row in 0..height as usize {
        let src = row * (stride + 1);
        let filter = raw[src];
        let scan = &raw[src + 1..src + 1 + stride];
        let mut cur = vec![0u8; stride];
        for i in 0..stride {
            let a = if i >= bpp { cur[i - bpp] } else { 0 } as i32;
            let b = prev_row[i] as i32;
            let c = if i >= bpp { prev_row[i - bpp] } else { 0 } as i32;
            let x = scan[i] as i32;
            let value = match filter {
                0 => x,
                1 => x + a,
                2 => x + b,
                3 => x + (a + b) / 2,
                4 => x + paeth(a, b, c),
                other => return err(format!("unsupported PNG filter type {other}")),
            };
            cur[i] = value as u8;
        }
        out[row * stride..(row + 1) * stride].copy_from_slice(&cur);
        prev_row = cur;
    }

    Ok(Bitmap {
        width,
        height,
        rgba: out,
    })
}

fn paeth(a: i32, b: i32, c: i32) -> i32 {
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Bitmap {
        Bitmap {
            width: 2,
            height: 2,
            rgba: vec![
                255, 0, 0, 255, // red
                0, 255, 0, 255, // green
                0, 0, 255, 255, // blue
                255, 255, 255, 255,
            ],
        }
    }

    #[test]
    fn png_round_trip_is_lossless() {
        let bmp = sample();
        let png = encode_png(&bmp);
        assert_eq!(png_dimensions(&png), Some((2, 2)));
        let decoded = decode_png(&png).expect("decode");
        assert_eq!(decoded, bmp);
    }

    #[test]
    fn crc32_matches_reference_value() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
    }

    #[test]
    fn adler32_matches_reference_value() {
        assert_eq!(adler32(b"hello"), 0x062c_0215);
    }

    #[test]
    fn dib_conversion_handles_bottom_up_rows() {
        // 2x2, 24bpp, bottom-up: bottom row is blue/white, top row red/green.
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&2i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        // row stride = 8 bytes
        dib.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]); // blue, white (bottom row in BGR)
        dib.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]); // red, green (top row)
        let bmp = dib_to_rgba(&dib).expect("dib");
        assert_eq!(bmp.width, 2);
        assert_eq!(bmp.height, 2);
        assert_eq!(&bmp.rgba[0..4], &[255, 0, 0, 255]); // top-left red
        assert_eq!(&bmp.rgba[4..8], &[0, 255, 0, 255]); // top-right green
        assert_eq!(&bmp.rgba[8..12], &[0, 0, 255, 255]); // bottom-left blue
        assert_eq!(&bmp.rgba[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn rejects_truncated_and_unsupported_dib() {
        assert!(dib_to_rgba(&[0u8; 8]).is_err());
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&4i32.to_le_bytes());
        dib[8..12].copy_from_slice(&4i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&8u16.to_le_bytes());
        assert!(dib_to_rgba(&dib).is_err());
    }
}
