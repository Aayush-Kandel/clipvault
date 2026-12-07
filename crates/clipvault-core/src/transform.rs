//! Dependency-free text transformations applied non-destructively to a captured
//! item: the stored payload is never modified, only the text handed to the
//! clipboard / preview is.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transform {
    JsonPretty,
    JsonMinify,
    Base64Encode,
    Base64Decode,
    UrlEncode,
    UrlDecode,
    Upper,
    Lower,
    TitleCase,
    Trim,
    SortLines,
    SortLinesDesc,
    DedupeLines,
    RemoveEmptyLines,
    ReverseLines,
}

impl Transform {
    pub const ALL: [Transform; 15] = [
        Transform::JsonPretty,
        Transform::JsonMinify,
        Transform::Base64Encode,
        Transform::Base64Decode,
        Transform::UrlEncode,
        Transform::UrlDecode,
        Transform::Upper,
        Transform::Lower,
        Transform::TitleCase,
        Transform::Trim,
        Transform::SortLines,
        Transform::SortLinesDesc,
        Transform::DedupeLines,
        Transform::RemoveEmptyLines,
        Transform::ReverseLines,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Transform::JsonPretty => "json-pretty",
            Transform::JsonMinify => "json-minify",
            Transform::Base64Encode => "base64-encode",
            Transform::Base64Decode => "base64-decode",
            Transform::UrlEncode => "url-encode",
            Transform::UrlDecode => "url-decode",
            Transform::Upper => "upper",
            Transform::Lower => "lower",
            Transform::TitleCase => "title",
            Transform::Trim => "trim",
            Transform::SortLines => "sort-lines",
            Transform::SortLinesDesc => "sort-lines-desc",
            Transform::DedupeLines => "dedupe-lines",
            Transform::RemoveEmptyLines => "remove-empty-lines",
            Transform::ReverseLines => "reverse-lines",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Transform::JsonPretty => "Format JSON",
            Transform::JsonMinify => "Minify JSON",
            Transform::Base64Encode => "Base64 encode",
            Transform::Base64Decode => "Base64 decode",
            Transform::UrlEncode => "URL encode",
            Transform::UrlDecode => "URL decode",
            Transform::Upper => "UPPERCASE",
            Transform::Lower => "lowercase",
            Transform::TitleCase => "Title Case",
            Transform::Trim => "Trim whitespace",
            Transform::SortLines => "Sort lines A→Z",
            Transform::SortLinesDesc => "Sort lines Z→A",
            Transform::DedupeLines => "Remove duplicate lines",
            Transform::RemoveEmptyLines => "Remove empty lines",
            Transform::ReverseLines => "Reverse line order",
        }
    }

    pub fn parse(id: &str) -> Option<Transform> {
        Transform::ALL.into_iter().find(|t| t.id() == id)
    }
}

impl fmt::Display for Transform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransformError(pub String);

impl fmt::Display for TransformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TransformError {}

pub fn apply(transform: Transform, input: &str) -> Result<String, TransformError> {
    match transform {
        Transform::JsonPretty => pretty_json(input, true),
        Transform::JsonMinify => pretty_json(input, false),
        Transform::Base64Encode => Ok(base64_encode(input.as_bytes())),
        Transform::Base64Decode => {
            let bytes = base64_decode(input.trim())?;
            String::from_utf8(bytes)
                .map_err(|_| TransformError("decoded bytes are not valid UTF-8 text".into()))
        }
        Transform::UrlEncode => Ok(url_encode(input)),
        Transform::UrlDecode => url_decode(input),
        Transform::Upper => Ok(input.to_uppercase()),
        Transform::Lower => Ok(input.to_lowercase()),
        Transform::TitleCase => Ok(title_case(input)),
        Transform::Trim => Ok(input.trim().to_string()),
        Transform::SortLines => Ok(line_op(input, |lines| {
            lines.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
            lines
        })),
        Transform::SortLinesDesc => Ok(line_op(input, |lines| {
            lines.sort_by(|a, b| b.to_lowercase().cmp(&a.to_lowercase()));
            lines
        })),
        Transform::DedupeLines => Ok(line_op(input, |lines| {
            let mut seen = std::collections::HashSet::new();
            lines.retain(|line| seen.insert(line.clone()));
            lines
        })),
        Transform::RemoveEmptyLines => Ok(line_op(input, |lines| {
            lines.retain(|line| !line.trim().is_empty());
            lines
        })),
        Transform::ReverseLines => Ok(line_op(input, |lines| {
            lines.reverse();
            lines
        })),
    }
}

fn line_op(input: &str, f: impl FnOnce(&mut Vec<String>) -> &mut Vec<String>) -> String {
    let mut lines: Vec<String> = input.lines().map(str::to_string).collect();
    f(&mut lines);
    let mut out = lines.join("\n");
    if input.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn title_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut at_word_start = true;
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            if at_word_start {
                out.extend(ch.to_uppercase());
            } else {
                out.extend(ch.to_lowercase());
            }
            at_word_start = false;
        } else {
            out.push(ch);
            at_word_start = true;
        }
    }
    out
}

// ---------------------------------------------------------------- JSON -------

/// Pretty-print or minify JSON. This is a token-driven rewriter: it validates
/// structural balance and string escaping, then re-emits with indentation (or
/// without any). Scalars are copied verbatim so numbers keep full precision.
pub fn pretty_json(input: &str, pretty: bool) -> Result<String, TransformError> {
    let mut out = String::with_capacity(input.len() * 2);
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut pending_indent = false;

    fn indent(out: &mut String, depth: usize) {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    }

    for ch in input.chars() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            c if c.is_whitespace() => {
                // Source layout is discarded and regenerated.
            }
            '"' => {
                if pretty && pending_indent {
                    indent(&mut out, depth);
                    pending_indent = false;
                }
                in_string = true;
                out.push('"');
            }
            open @ ('{' | '[') => {
                if pretty && pending_indent {
                    indent(&mut out, depth);
                }
                depth += 1;
                out.push(open);
                pending_indent = true;
            }
            close @ ('}' | ']') => {
                if depth == 0 {
                    return Err(TransformError(format!("unbalanced '{close}' in JSON")));
                }
                depth -= 1;
                let empty = out.ends_with('{') || out.ends_with('[');
                if pretty && !empty {
                    indent(&mut out, depth);
                }
                out.push(close);
                pending_indent = false;
            }
            ',' => {
                out.push(',');
                pending_indent = true;
            }
            ':' => {
                out.push(':');
                if pretty {
                    out.push(' ');
                }
                pending_indent = false;
            }
            other => {
                if pretty && pending_indent {
                    indent(&mut out, depth);
                    pending_indent = false;
                }
                out.push(other);
            }
        }
    }

    if in_string {
        return Err(TransformError("unterminated string in JSON".into()));
    }
    if depth != 0 {
        return Err(TransformError("unbalanced brackets in JSON".into()));
    }
    if out.trim().is_empty() {
        return Err(TransformError("input is empty".into()));
    }
    Ok(out.trim().to_string())
}

// -------------------------------------------------------------- Base64 ------

const B64_CHARS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_CHARS[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_CHARS[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_CHARS[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_CHARS[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, TransformError> {
    let mut cleaned = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_whitespace() {
            continue;
        }
        cleaned.push(ch);
    }
    if cleaned.len() % 4 != 0 {
        return Err(TransformError(
            "invalid base64 length (expected a multiple of 4)".into(),
        ));
    }
    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3);
    let bytes = cleaned.as_bytes();
    for quad in bytes.chunks(4) {
        let mut values = [0u32; 4];
        let mut padding = 0;
        for (i, &byte) in quad.iter().enumerate() {
            values[i] = match byte {
                b'=' => {
                    padding += 1;
                    0
                }
                b'A'..=b'Z' => (byte - b'A') as u32,
                b'a'..=b'z' => (byte - b'a' + 26) as u32,
                b'0'..=b'9' => (byte - b'0' + 52) as u32,
                b'+' => 62,
                b'/' => 63,
                other => {
                    return Err(TransformError(format!(
                        "invalid base64 character '{}'",
                        other as char
                    )));
                }
            };
        }
        let n = (values[0] << 18) | (values[1] << 12) | (values[2] << 6) | values[3];
        out.push(((n >> 16) & 0xff) as u8);
        if padding < 2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if padding < 1 {
            out.push((n & 0xff) as u8);
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------- URL ------

pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn url_decode(input: &str) -> Result<String, TransformError> {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(TransformError("truncated percent escape".into()));
                }
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .map_err(|_| TransformError("invalid percent escape".into()))?;
                let value = u8::from_str_radix(hex, 16)
                    .map_err(|_| TransformError(format!("invalid percent escape '%{hex}'")))?;
                out.push(value);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            other => {
                out.push(other);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| TransformError("decoded bytes are not valid UTF-8".into()))
}
