//! Windows native-messaging bridge and `HKCU` host registration for ObserverDL.
//!
//! The library is shared by the `observerdl-native-host` browser helper and by
//! the desktop app so both sides speak the exact same framing, schema, pipe
//! naming, and registry format.

pub mod autostart;
pub mod client;
pub mod pipe;
pub mod protocol;
pub mod registration;

pub use protocol::{
    generate_bypass_token, parse_request_json, validate_http_url, validate_request,
    BridgeRequest, BridgeResponse, FrameError, BYPASS_TTL_SECS, MAX_FRAME_BYTES,
};
