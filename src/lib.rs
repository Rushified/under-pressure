//! libunderpressure: reference v1 encoder/decoder for the Under Pressure (.upa) lossless tree audio format.
//! Licensed under the Apache License, Version 2.0. Pure Rust std, zero runtime dependencies.
pub mod bits;
pub mod entropy;
pub mod lpc;
pub mod frame;
pub mod wav;
pub mod json;
pub mod spatial;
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
pub const VERSION: &str = "0.1.0";
pub const PROFILE_LPC_RANS: u8 = 0x01;
