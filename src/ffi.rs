//! C ABI (see include/underpressure.h).
use crate::container::*;
use std::cell::RefCell;
use std::ffi::{c_char, CStr, CString};
thread_local! { static LAST: RefCell<CString> = RefCell::new(CString::new("").unwrap()); }
fn set_err(m: &str) { LAST.with(|l| *l.borrow_mut() = CString::new(m.replace('\0', " ")).unwrap()); }
unsafe fn cs<'a>(p: *const c_char) -> Option<&'a str> { if p.is_null() { None } else { CStr::from_ptr(p).to_str().ok() } }
pub struct UpaReader { file: String, inner: UpaFile }

#[no_mangle] pub extern "C" fn upa_version() -> *const c_char { b"0.1.0\0".as_ptr() as *const c_char }
#[no_mangle] pub extern "C" fn upa_last_error() -> *const c_char { LAST.with(|l| l.borrow().as_ptr()) }
/// root_a/root_b < 0 selects the stereo downmix root; otherwise the pair of master channels is the root.
#[no_mangle] pub unsafe extern "C" fn upa_encode_file(in_wav: *const c_char, out_upa: *const c_char, spatial_json: *const c_char, frame_ms: f64, root_a: i32, root_b: i32) -> i32 {
    let r = std::panic::catch_unwind(|| {
        let (i, o) = match (cs(in_wav), cs(out_upa)) { (Some(i), Some(o)) => (i, o), _ => return Err("null path".to_string()) };
        let mut opt = EncodeOptions::default(); if frame_ms > 0.0 { opt.frame_ms = frame_ms; }
        opt.spatial_json = cs(spatial_json).map(|s| s.to_string());
        if root_a >= 0 && root_b >= 0 { opt.root = RootMode::Pair(root_a as u16, root_b as u16); }
        encode_file(i, o, &opt).map(|_| ()).map_err(|e| e.0)
    });
    match r { Ok(Ok(())) => 0, Ok(Err(e)) => { set_err(&e); -1 } Err(_) => { set_err("panic"); -2 } }
}
#[no_mangle] pub unsafe extern "C" fn upa_open(path: *const c_char) -> *mut UpaReader {
    let p = match cs(path) { Some(p) => p, None => { set_err("null path"); return std::ptr::null_mut(); } };
    match UpaFile::open(p) { Ok(u) => Box::into_raw(Box::new(UpaReader { file: p.to_string(), inner: u })), Err(e) => { set_err(&e.0); std::ptr::null_mut() } }
}
#[no_mangle] pub unsafe extern "C" fn upa_close(r: *mut UpaReader) { if !r.is_null() { drop(Box::from_raw(r)); } }
#[no_mangle] pub unsafe extern "C" fn upa_channels(r: *const UpaReader) -> u32 { (*r).inner.hdr.channels as u32 }
#[no_mangle] pub unsafe extern "C" fn upa_sample_rate(r: *const UpaReader) -> u32 { (*r).inner.hdr.sample_rate }
#[no_mangle] pub unsafe extern "C" fn upa_format(r: *const UpaReader) -> u32 { (*r).inner.hdr.format as u32 }
#[no_mangle] pub unsafe extern "C" fn upa_total_samples(r: *const UpaReader) -> u64 { (*r).inner.hdr.total_samples }
#[no_mangle] pub unsafe extern "C" fn upa_frame_size(r: *const UpaReader) -> u32 { (*r).inner.hdr.frame_size }
#[no_mangle] pub unsafe extern "C" fn upa_branch_count(r: *const UpaReader) -> u32 { (*r).inner.hdr.branches.len() as u32 }
/// channels[i] = -1 selects the Level 1 stereo root. Writes a WAV; *bytes_read receives bytes read from the .upa.
#[no_mangle] pub unsafe extern "C" fn upa_decode_to_wav(r: *mut UpaReader, out_wav: *const c_char, channels: *const i32, n: u32, bytes_read: *mut u64) -> i32 {
    if r.is_null() || channels.is_null() { set_err("null arg"); return -1; }
    let out = match cs(out_wav) { Some(o) => o.to_string(), None => { set_err("null path"); return -1; } };
    let sel: Vec<Sel> = std::slice::from_raw_parts(channels, n as usize).iter().map(|&c| if c < 0 { Sel::Root } else { Sel::Ch(c as u16) }).collect();
    let file = (*r).file.clone();
    match std::panic::catch_unwind(|| decode_to_file(&file, &out, &sel, false, crate::par::threads_default())) {
        Ok(Ok(st)) => { if !bytes_read.is_null() { *bytes_read = st.bytes_read; } 0 }
        Ok(Err(e)) => { set_err(&e.0); -1 } Err(_) => { set_err("panic"); -2 }
    }
}
