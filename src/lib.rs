//! libunderpressure: reference v1 encoder/decoder for the Under Pressure (.upa) lossless tree audio format.
//! Licensed under the Apache License, Version 2.0. Pure Rust std, zero runtime dependencies.
pub mod bits;
pub mod entropy;
pub mod lpc;
pub mod frame;
pub mod lms;
pub mod sparse;
pub mod wav;
pub mod json;
pub mod spatial;
pub mod adm;
pub mod container;
#[cfg(not(target_arch = "wasm32"))]
pub mod ffi; // native C ABI; the wasm32 build exports its own API from wasm/lib.rs
pub mod par;
pub use container::*;

#[derive(Debug, Clone)]
pub struct UpaError(pub String);
impl std::fmt::Display for UpaError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for UpaError {}
impl From<std::io::Error> for UpaError { fn from(e: std::io::Error) -> Self { UpaError(format!("io: {}", e)) } }
pub type Result<T> = std::result::Result<T, UpaError>;
pub fn err<T>(m: impl Into<String>) -> Result<T> { Err(UpaError(m.into())) }
pub const VERSION: &str = "2.4.0-dev";
pub const PROFILE_LPC_RANS: u8 = 0x01;
/// v1.1 bitstream: adds frame modes 3 (packed LPC coefs) and 4 (packed coefs + adaptive-scale rANS). v1.1 decoders read both profiles.
pub const PROFILE_LPC_RANS_V11: u8 = 0x02;
/// v1.2 bitstream: adds int frame mode 10 (wasted-LSB shift), sample format 3 (16-bit PCM) and root mode 2 (mono root).
pub const PROFILE_V12: u8 = 0x03;
/// v2.3.1 bitstream: adds the stereo-root wasted-LSB pre-shift (root mode byte = stereo mode | k << 3) and mode-9 float
/// chains inside float stereo roots. 2.3.1 decoders read profiles 0x01-0x04; older decoders reject 0x04 files cleanly.
pub const PROFILE_V2: u8 = 0x04;
/// v2.4 bitstream: adds root-solved Level 2 channels (header solve table, SPEC 9.1). 2.4 decoders read 0x01-0x05.
pub const PROFILE_V24: u8 = 0x05;
