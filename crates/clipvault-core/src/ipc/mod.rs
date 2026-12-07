pub mod protocol;

#[cfg(windows)]
pub mod pipe;

pub use protocol::{
    take_frame, ProtocolError, Request, Response, StatusReport, MAX_FRAME_BYTES, PROTOCOL_VERSION,
};
