//! ClipVault's IPC wire format: `[u32 LE payload length][u16 opcode][fields…]`.
//!
//! The protocol is handwritten — no serde, no JSON — so both ends share exactly
//! one definition and a malformed frame is rejected instead of half-decoded.
//! Strings are `[u32 len][utf8]`; options are a 1-byte tag followed by a value.

use crate::storage::{ClipItem, ClipKind};

pub const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Ping,
    Status,
    Shutdown,
    List {
        search: Option<String>,
        limit: u32,
        pinned_only: bool,
    },
    Get {
        id: i64,
    },
    Delete {
        id: i64,
    },
    Pin {
        id: i64,
        pinned: bool,
    },
    Clear {
        keep_pinned: bool,
    },
    Transform {
        id: i64,
        op: String,
    },
    SetPaused {
        paused: bool,
    },
    Libraries,
    UseLibrary {
        name: String,
    },
    Backup {
        target: String,
        force: bool,
    },
    Restore {
        backup: String,
        name: String,
        force: bool,
    },
    Stats,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StatusReport {
    pub pid: u32,
    pub uptime_secs: u64,
    pub library: String,
    pub items: u64,
    pub images: u64,
    pub pinned: u64,
    pub paused: bool,
    pub clipboard_seq: u32,
    pub config_path: String,
    pub db_path: String,
    pub db_bytes: u64,
    pub blob_bytes: u64,
    pub poll_iterations: u64,
    pub events_dispatched: u64,
    pub timers_fired: u64,
    pub log_file: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    Pong {
        version: String,
        pid: u32,
    },
    Status(StatusReport),
    Ok(String),
    Items(Vec<ClipItem>),
    Item(Option<ClipItem>),
    Text(String),
    Libraries {
        active: String,
        all: Vec<String>,
    },
    Error(String),
}

impl Response {
    /// Short human-readable form used by the CLI.
    pub fn summary(&self) -> String {
        match self {
            Response::Pong { version, pid } => format!("clipvaultd {version} (pid {pid})"),
            Response::Status(s) => format!(
                "library: {}\nitems: {} ({} images, {} pinned)\ndatabase: {} ({})\nblobs: {}\nclipboard sequence: {}\nmonitoring: {}\nuptime: {}s\nloop: {} polls, {} events, {} timers\nconfig: {}\nlogs: {}",
                s.library,
                s.items,
                s.images,
                s.pinned,
                s.db_path,
                crate::storage::human_bytes(s.db_bytes),
                crate::storage::human_bytes(s.blob_bytes),
                s.clipboard_seq,
                if s.paused { "paused" } else { "active" },
                s.uptime_secs,
                s.poll_iterations,
                s.events_dispatched,
                s.timers_fired,
                s.config_path,
                s.log_file
            ),
            Response::Ok(msg) => msg.clone(),
            Response::Items(items) => {
                if items.is_empty() {
                    return "no items".to_string();
                }
                let mut out = String::new();
                for item in items {
                    out.push_str(&format!(
                        "{:>5}  {:<5} {}{}  {}\n",
                        item.id,
                        item.kind.as_str(),
                        if item.pinned { "* " } else { "  " },
                        item.preview,
                        item.source_app.as_deref().unwrap_or("-")
                    ));
                }
                out.trim_end().to_string()
            }
            Response::Item(Some(item)) => format!(
                "#{} [{}]{} {}\n{}",
                item.id,
                item.kind,
                if item.pinned { " pinned" } else { "" },
                item.preview,
                item.content.as_deref().unwrap_or("<binary payload>")
            ),
            Response::Item(None) => "not found".to_string(),
            Response::Text(text) => text.clone(),
            Response::Libraries { active, all } => {
                let mut out = String::from("libraries:\n");
                for name in all {
                    out.push_str(&format!(
                        "  {}{}\n",
                        if *name == *active { "* " } else { "  " },
                        name
                    ));
                }
                out.trim_end().to_string()
            }
            Response::Error(msg) => format!("error: {msg}"),
        }
    }
}

// ------------------------------------------------------------- encoding -----

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    fn new(opcode: u16) -> Self {
        let buf = vec![0u8; 4];
        let mut w = Self { buf };
        w.u16(opcode);
        w
    }

    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    fn bool(&mut self, v: bool) {
        self.buf.push(u8::from(v));
    }

    fn str(&mut self, v: &str) {
        self.u32(v.len() as u32);
        self.buf.extend_from_slice(v.as_bytes());
    }

    fn opt_str(&mut self, v: Option<&str>) {
        match v {
            Some(s) => {
                self.u8(1);
                self.str(s);
            }
            None => self.u8(0),
        }
    }

    fn finish(mut self) -> Vec<u8> {
        let len = (self.buf.len() - 4) as u32;
        self.buf[0..4].copy_from_slice(&len.to_le_bytes());
        self.buf
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError(pub String);

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "protocol error: {}", self.0)
    }
}

impl std::error::Error for ProtocolError {}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.pos + n > self.buf.len() {
            return Err(ProtocolError(format!(
                "frame truncated: needed {n} more bytes at offset {}",
                self.pos
            )));
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ProtocolError> {
        let b = self.take(8)?;
        let mut arr = [0u8; 8];
        arr.copy_from_slice(b);
        Ok(u64::from_le_bytes(arr))
    }

    fn i64(&mut self) -> Result<i64, ProtocolError> {
        Ok(self.u64()? as i64)
    }

    fn bool(&mut self) -> Result<bool, ProtocolError> {
        Ok(self.u8()? != 0)
    }

    fn str(&mut self) -> Result<String, ProtocolError> {
        let len = self.u32()? as usize;
        if len > MAX_FRAME_BYTES {
            return Err(ProtocolError(format!("string length {len} exceeds limit")));
        }
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| ProtocolError("string field is not valid UTF-8".into()))
    }

    fn opt_str(&mut self) -> Result<Option<String>, ProtocolError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(self.str()?)),
            tag => Err(ProtocolError(format!("bad option tag {tag}"))),
        }
    }
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Request::Ping => Writer::new(1).finish(),
            Request::Status => Writer::new(2).finish(),
            Request::Shutdown => Writer::new(3).finish(),
            Request::List {
                search,
                limit,
                pinned_only,
            } => {
                let mut w = Writer::new(4);
                w.opt_str(search.as_deref());
                w.u32(*limit);
                w.bool(*pinned_only);
                w.finish()
            }
            Request::Get { id } => {
                let mut w = Writer::new(5);
                w.i64(*id);
                w.finish()
            }
            Request::Delete { id } => {
                let mut w = Writer::new(6);
                w.i64(*id);
                w.finish()
            }
            Request::Pin { id, pinned } => {
                let mut w = Writer::new(7);
                w.i64(*id);
                w.bool(*pinned);
                w.finish()
            }
            Request::Clear { keep_pinned } => {
                let mut w = Writer::new(8);
                w.bool(*keep_pinned);
                w.finish()
            }
            Request::Transform { id, op } => {
                let mut w = Writer::new(9);
                w.i64(*id);
                w.str(op);
                w.finish()
            }
            Request::SetPaused { paused } => {
                let mut w = Writer::new(10);
                w.bool(*paused);
                w.finish()
            }
            Request::Libraries => Writer::new(11).finish(),
            Request::UseLibrary { name } => {
                let mut w = Writer::new(12);
                w.str(name);
                w.finish()
            }
            Request::Backup { target, force } => {
                let mut w = Writer::new(13);
                w.str(target);
                w.bool(*force);
                w.finish()
            }
            Request::Restore { backup, name, force } => {
                let mut w = Writer::new(14);
                w.str(backup);
                w.str(name);
                w.bool(*force);
                w.finish()
            }
            Request::Stats => Writer::new(15).finish(),
        }
    }

    /// Decode a frame whose length prefix has already been stripped.
    pub fn decode(frame: &[u8]) -> Result<Request, ProtocolError> {
        let mut r = Reader::new(frame);
        let op = r.u16()?;
        let request = match op {
            1 => Request::Ping,
            2 => Request::Status,
            3 => Request::Shutdown,
            4 => Request::List {
                search: r.opt_str()?,
                limit: r.u32()?,
                pinned_only: r.bool()?,
            },
            5 => Request::Get { id: r.i64()? },
            6 => Request::Delete { id: r.i64()? },
            7 => Request::Pin {
                id: r.i64()?,
                pinned: r.bool()?,
            },
            8 => Request::Clear {
                keep_pinned: r.bool()?,
            },
            9 => Request::Transform {
                id: r.i64()?,
                op: r.str()?,
            },
            10 => Request::SetPaused { paused: r.bool()? },
            11 => Request::Libraries,
            12 => Request::UseLibrary { name: r.str()? },
            13 => Request::Backup {
                target: r.str()?,
                force: r.bool()?,
            },
            14 => Request::Restore {
                backup: r.str()?,
                name: r.str()?,
                force: r.bool()?,
            },
            15 => Request::Stats,
            other => return Err(ProtocolError(format!("unknown request opcode {other}"))),
        };
        Ok(request)
    }
}

impl Response {
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Response::Pong { version, pid } => {
                let mut w = Writer::new(101);
                w.str(version);
                w.u32(*pid);
                w.finish()
            }
            Response::Status(s) => {
                let mut w = Writer::new(102);
                w.u32(s.pid);
                w.u64(s.uptime_secs);
                w.str(&s.library);
                w.u64(s.items);
                w.u64(s.images);
                w.u64(s.pinned);
                w.bool(s.paused);
                w.u32(s.clipboard_seq);
                w.str(&s.config_path);
                w.str(&s.db_path);
                w.u64(s.db_bytes);
                w.u64(s.blob_bytes);
                w.u64(s.poll_iterations);
                w.u64(s.events_dispatched);
                w.u64(s.timers_fired);
                w.str(&s.log_file);
                w.finish()
            }
            Response::Ok(msg) => {
                let mut w = Writer::new(103);
                w.str(msg);
                w.finish()
            }
            Response::Items(items) => {
                let mut w = Writer::new(104);
                w.u32(items.len() as u32);
                for item in items {
                    w.i64(item.id);
                    w.u8(match item.kind {
                        ClipKind::Text => 0,
                        ClipKind::Image => 1,
                    });
                    w.opt_str(item.content.as_deref());
                    w.opt_str(item.blob_hash.as_deref());
                    w.i64(item.byte_len);
                    w.str(&item.preview);
                    w.opt_str(item.source_app.as_deref());
                    w.i64(item.created_at);
                    w.bool(item.pinned);
                }
                w.finish()
            }
            Response::Item(item) => {
                let mut w = Writer::new(105);
                match item {
                    Some(item) => {
                        w.u8(1);
                        w.i64(item.id);
                        w.u8(match item.kind {
                            ClipKind::Text => 0,
                            ClipKind::Image => 1,
                        });
                        w.opt_str(item.content.as_deref());
                        w.opt_str(item.blob_hash.as_deref());
                        w.i64(item.byte_len);
                        w.str(&item.preview);
                        w.opt_str(item.source_app.as_deref());
                        w.i64(item.created_at);
                        w.bool(item.pinned);
                    }
                    None => w.u8(0),
                }
                w.finish()
            }
            Response::Text(text) => {
                let mut w = Writer::new(106);
                w.str(text);
                w.finish()
            }
            Response::Libraries { active, all } => {
                let mut w = Writer::new(107);
                w.str(active);
                w.u32(all.len() as u32);
                for name in all {
                    w.str(name);
                }
                w.finish()
            }
            Response::Error(msg) => {
                let mut w = Writer::new(108);
                w.str(msg);
                w.finish()
            }
        }
    }

    pub fn decode(frame: &[u8]) -> Result<Response, ProtocolError> {
        let mut r = Reader::new(frame);
        let op = r.u16()?;
        let response = match op {
            101 => Response::Pong {
                version: r.str()?,
                pid: r.u32()?,
            },
            102 => Response::Status(StatusReport {
                pid: r.u32()?,
                uptime_secs: r.u64()?,
                library: r.str()?,
                items: r.u64()?,
                images: r.u64()?,
                pinned: r.u64()?,
                paused: r.bool()?,
                clipboard_seq: r.u32()?,
                config_path: r.str()?,
                db_path: r.str()?,
                db_bytes: r.u64()?,
                blob_bytes: r.u64()?,
                poll_iterations: r.u64()?,
                events_dispatched: r.u64()?,
                timers_fired: r.u64()?,
                log_file: r.str()?,
            }),
            103 => Response::Ok(r.str()?),
            104 => {
                let count = r.u32()? as usize;
                if count > 100_000 {
                    return Err(ProtocolError(format!("item count {count} is implausible")));
                }
                let mut items = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    items.push(decode_item(&mut r)?);
                }
                Response::Items(items)
            }
            105 => {
                let present = r.u8()?;
                if present == 0 {
                    Response::Item(None)
                } else {
                    Response::Item(Some(decode_item(&mut r)?))
                }
            }
            106 => Response::Text(r.str()?),
            107 => {
                let active = r.str()?;
                let count = r.u32()? as usize;
                if count > 10_000 {
                    return Err(ProtocolError(format!("library count {count} is implausible")));
                }
                let mut all = Vec::with_capacity(count);
                for _ in 0..count {
                    all.push(r.str()?);
                }
                Response::Libraries { active, all }
            }
            108 => Response::Error(r.str()?),
            other => return Err(ProtocolError(format!("unknown response opcode {other}"))),
        };
        Ok(response)
    }
}

fn decode_item(r: &mut Reader<'_>) -> Result<ClipItem, ProtocolError> {
    Ok(ClipItem {
        id: r.i64()?,
        kind: match r.u8()? {
            0 => ClipKind::Text,
            1 => ClipKind::Image,
            other => return Err(ProtocolError(format!("unknown clip kind {other}"))),
        },
        content: r.opt_str()?,
        blob_hash: r.opt_str()?,
        byte_len: r.i64()?,
        preview: r.str()?,
        source_app: r.opt_str()?,
        created_at: r.i64()?,
        pinned: r.bool()?,
    })
}

/// Split the next complete frame off `buffer`, returning `(frame, consumed)`,
/// or `None` when the buffer does not yet hold a full frame.
pub fn take_frame(buffer: &[u8]) -> Result<Option<(&[u8], usize)>, ProtocolError> {
    if buffer.len() < 4 {
        return Ok(None);
    }
    let len = u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError(format!(
            "advertised frame length {len} exceeds {MAX_FRAME_BYTES}"
        )));
    }
    if buffer.len() < 4 + len {
        return Ok(None);
    }
    Ok(Some((&buffer[4..4 + len], 4 + len)))
}

/// Prepend the 4-byte length prefix to an already-encoded frame payload.
pub fn with_length_prefix(payload: Vec<u8>) -> Vec<u8> {
    payload
}
