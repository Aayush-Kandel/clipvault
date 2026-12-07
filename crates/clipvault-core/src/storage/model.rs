use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

/// Milliseconds since the Unix epoch, the single time unit used by the store.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipKind {
    Text,
    Image,
}

impl ClipKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ClipKind::Text => "text",
            ClipKind::Image => "image",
        }
    }

    pub fn from_str(raw: &str) -> Self {
        match raw {
            "image" => ClipKind::Image,
            _ => ClipKind::Text,
        }
    }
}

impl fmt::Display for ClipKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One stored clipboard entry. Text payloads live in SQLite; image payloads live
/// in the content-addressed blob store and are referenced by `blob_hash`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipItem {
    pub id: i64,
    pub kind: ClipKind,
    pub content: Option<String>,
    pub blob_hash: Option<String>,
    pub byte_len: i64,
    pub preview: String,
    pub source_app: Option<String>,
    pub created_at: i64,
    pub pinned: bool,
}

impl ClipItem {
    pub fn is_image(&self) -> bool {
        self.kind == ClipKind::Image
    }
}

/// Result of a capture: either a fresh row or a deduplicated one that was bumped
/// back to the top of the history.
#[derive(Debug, Clone, PartialEq)]
pub enum InsertOutcome {
    Inserted(ClipItem),
    Duplicate(ClipItem),
}

impl InsertOutcome {
    pub fn item(&self) -> &ClipItem {
        match self {
            InsertOutcome::Inserted(i) | InsertOutcome::Duplicate(i) => i,
        }
    }

    pub fn was_new(&self) -> bool {
        matches!(self, InsertOutcome::Inserted(_))
    }
}

/// Build a single-line, length-capped preview used by the list UI and CLI.
pub fn make_preview(text: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars.min(text.len()));
    let mut last_was_space = false;
    for ch in text.chars() {
        let mapped = if ch.is_control() || ch == '\n' || ch == '\r' || ch == '\t' {
            ' '
        } else {
            ch
        };
        if mapped == ' ' {
            if last_was_space || out.is_empty() {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        out.push(mapped);
        if out.chars().count() >= max_chars {
            out.push('…');
            break;
        }
    }
    out.trim_end().to_string()
}

pub fn image_preview(width: u32, height: u32, bytes: usize) -> String {
    format!("Image {width}×{height} · {}", human_bytes(bytes as u64))
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
