//! C ABI for the Under Pressure SDK (see sdk/c/include/underpressure_sdk.h).
//! Linking libunderpressure_sdk also provides the complete v0.1 ABI of libunderpressure (underpressure.h).
#![allow(clippy::missing_safety_doc)]
use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr, CString};
use underpressure_sdk::{BranchKind, FileSource, RangeSource, Selection, UpaStream as Inner};

// Force the v0.1 C ABI of libunderpressure into this library.
pub use underpressure::ffi::*;

thread_local! { static LAST: RefCell<CString> = RefCell::new(CString::new("").unwrap()); }
fn set_err(m: &str) { LAST.with(|l| *l.borrow_mut() = CString::new(m.replace('\0', " ")).unwrap()); }

#[repr(C)]
pub struct UpaStreamIO { pub opaque: *mut c_void, pub size: u64, pub read_at: Option<unsafe extern "C" fn(*mut c_void, u64, *mut c_void, usize) -> i32>, pub path: *const c_char }
struct CIo { opaque: *mut c_void, size: u64, f: unsafe extern "C" fn(*mut c_void, u64, *mut c_void, usize) -> i32 }
unsafe impl Send for CIo {}
impl RangeSource for CIo {
    fn size(&self) -> u64 { self.size }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> std::io::Result<()> {
        if unsafe { (self.f)(self.opaque, off, buf.as_mut_ptr() as *mut c_void, buf.len()) } == 0 { Ok(()) } else { Err(std::io::Error::other("read_at callback failed")) }
    }
}
pub struct UpaStream { s: Inner<Box<dyn RangeSource + Send>>, spatial: Option<CString>, scratch: Vec<u8> }

#[repr(C)]
pub struct UpaStreamInfo {
    pub sample_rate: u32, pub channels: u32, pub format: u32, pub bits_per_sample: u32,
    pub total_samples: u64, pub segments: u32, pub segment_samples: u32, pub frame_size: u32, pub branches: u32,
    pub file_size: u64, pub header_index_bytes: u64, pub has_spatial: i32, pub root_a: i32, pub root_b: i32,
}

fn guard<T>(f: impl FnOnce() -> Result<T, String>, fail: T) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) { Ok(Ok(v)) => v, Ok(Err(e)) => { set_err(&e); fail } Err(_) => { set_err("panic"); fail } }
}
fn wrap(src: Box<dyn RangeSource + Send>) -> *mut UpaStream {
    guard(|| Inner::new(src).map(|s| Box::into_raw(Box::new(UpaStream { s, spatial: None, scratch: vec![] }))).map_err(|e| e.0), std::ptr::null_mut())
}
unsafe fn sel(ch: *const i32, n: u32) -> Result<Selection, String> {
    if ch.is_null() || n == 0 { return Err("empty channel selection".into()); }
    Ok(Selection::Raw(std::slice::from_raw_parts(ch, n as usize).to_vec()))
}

#[no_mangle] pub extern "C" fn upa_sdk_version() -> *const c_char { b"1.2.1\0".as_ptr() as *const c_char }
#[no_mangle] pub extern "C" fn upa_stream_last_error() -> *const c_char { LAST.with(|l| l.borrow().as_ptr()) }
#[no_mangle] pub unsafe extern "C" fn upa_stream_open(path: *const c_char) -> *mut UpaStream {
    if path.is_null() { set_err("null path"); return std::ptr::null_mut(); }
    let p = CStr::from_ptr(path).to_string_lossy().into_owned();
    match FileSource::open(&p) { Ok(f) => wrap(Box::new(f)), Err(e) => { set_err(&format!("{}: {}", p, e)); std::ptr::null_mut() } }
}
#[no_mangle] pub unsafe extern "C" fn upa_stream_open_io(io: *const UpaStreamIO) -> *mut UpaStream {
    if io.is_null() { set_err("null io"); return std::ptr::null_mut(); }
    let io = &*io;
    match io.read_at { Some(f) => wrap(Box::new(CIo { opaque: io.opaque, size: io.size, f })),
        None if !io.path.is_null() => upa_stream_open(io.path), None => { set_err("io.read_at is NULL"); std::ptr::null_mut() } }
}
#[no_mangle] pub unsafe extern "C" fn upa_stream_close(s: *mut UpaStream) { if !s.is_null() { drop(Box::from_raw(s)); } }
#[no_mangle] pub unsafe extern "C" fn upa_stream_info(s: *const UpaStream, out: *mut UpaStreamInfo) -> i32 {
    if s.is_null() || out.is_null() { set_err("null arg"); return -1; }
    let i = (*s).s.info(); let (ra, rb) = i.root_pair.map(|(a, b)| (a as i32, b as i32)).unwrap_or((-1, -1));
    *out = UpaStreamInfo { sample_rate: i.sample_rate, channels: i.channels as u32, format: if i.float { 2 } else { 1 }, bits_per_sample: i.bits_per_sample as u32,
        total_samples: i.total_samples, segments: i.segments, segment_samples: i.segment_samples, frame_size: i.frame_size, branches: i.branches.len() as u32,
        file_size: i.file_size, header_index_bytes: i.header_index_bytes, has_spatial: i.spatial as i32, root_a: ra, root_b: rb };
    0
}
/// kind: 0 root, 1 channel, 2 spatial.  channel = -1 for the root.  name is NUL-terminated into name_buf.
#[no_mangle] pub unsafe extern "C" fn upa_stream_branch(s: *const UpaStream, i: u32, kind: *mut u32, level: *mut u32, channel: *mut i32, bytes: *mut u64, name_buf: *mut c_char, name_cap: usize) -> i32 {
    if s.is_null() { set_err("null arg"); return -1; }
    let info = (*s).s.info(); let Some(b) = info.branches.get(i as usize) else { set_err("branch out of range"); return -1 };
    if !kind.is_null() { *kind = match b.kind { BranchKind::Root => 0, BranchKind::Channel => 1, BranchKind::Spatial => 2 }; }
    if !level.is_null() { *level = b.level as u32; }
    if !channel.is_null() { *channel = b.channel.map(|c| c as i32).unwrap_or(-1); }
    if !bytes.is_null() { *bytes = b.bytes; }
    if !name_buf.is_null() && name_cap > 0 { let n = b.name.len().min(name_cap - 1); std::ptr::copy_nonoverlapping(b.name.as_ptr(), name_buf as *mut u8, n); *name_buf.add(n) = 0; }
    0
}
/// n = 0: all cores (the default).
#[no_mangle] pub unsafe extern "C" fn upa_stream_set_threads(s: *mut UpaStream, n: u32) { if !s.is_null() { (*s).s.set_threads(n as usize); } }
#[no_mangle] pub unsafe extern "C" fn upa_stream_bytes_read(s: *const UpaStream) -> u64 { if s.is_null() { 0 } else { (*s).s.bytes_read() } }
#[no_mangle] pub unsafe extern "C" fn upa_stream_output_channels(s: *const UpaStream, ch: *const i32, n: u32) -> u32 {
    if s.is_null() { return 0; } match sel(ch, n).and_then(|x| (*s).s.output_channels(&x).map_err(|e| e.0)) { Ok(v) => v as u32, Err(e) => { set_err(&e); 0 } }
}
#[no_mangle] pub unsafe extern "C" fn upa_stream_segment_ranges(s: *const UpaStream, seg: u32, ch: *const i32, n: u32, ranges: *mut u64, cap_pairs: u32, n_pairs: *mut u32) -> i32 {
    if s.is_null() { set_err("null arg"); return -1; }
    guard(|| { let r = (*s).s.segment_ranges(seg, &sel(ch, n)?).map_err(|e| e.0)?;
        if !n_pairs.is_null() { *n_pairs = r.len() as u32; }
        if !ranges.is_null() { for (i, (a, z)) in r.iter().take(cap_pairs as usize).enumerate() { *ranges.add(2 * i) = *a; *ranges.add(2 * i + 1) = *z; } }
        Ok(0) }, -1)
}
/// Packed little-endian PCM exactly as in a WAV data chunk (3 bytes int24, 4 bytes float32), interleaved.
#[no_mangle] pub unsafe extern "C" fn upa_stream_decode_segment(s: *mut UpaStream, seg: u32, ch: *const i32, n: u32, out: *mut u8, out_cap: usize, out_samples: *mut u64) -> i32 {
    if s.is_null() || out.is_null() { set_err("null arg"); return -1; }
    let st = &mut *s;
    guard(|| { let sg = st.s.decode_segment(seg, &sel(ch, n)?).map_err(|e| e.0)?;
        st.scratch.clear(); sg.interleave_le(&mut st.scratch);
        if st.scratch.len() > out_cap { return Err(format!("output buffer too small ({} > {})", st.scratch.len(), out_cap)); }
        std::ptr::copy_nonoverlapping(st.scratch.as_ptr(), out, st.scratch.len());
        if !out_samples.is_null() { *out_samples = sg.samples as u64; } Ok(0) }, -1)
}
/// Interleaved float32 (int24 scaled by 1/2^23). out_cap is in floats.
#[no_mangle] pub unsafe extern "C" fn upa_stream_decode_segment_f32(s: *mut UpaStream, seg: u32, ch: *const i32, n: u32, out: *mut f32, out_cap: usize, out_samples: *mut u64) -> i32 {
    if s.is_null() || out.is_null() { set_err("null arg"); return -1; }
    let st = &mut *s;
    guard(|| { let sg = st.s.decode_segment(seg, &sel(ch, n)?).map_err(|e| e.0)?;
        let nc = sg.channels(); if sg.samples * nc > out_cap { return Err(format!("output buffer too small ({} > {} floats)", sg.samples * nc, out_cap)); }
        let o = std::slice::from_raw_parts_mut(out, sg.samples * nc);
        for (c, p) in sg.planes.iter().enumerate() { for t in 0..sg.samples { o[t * nc + c] = p.f32_at(t); } }
        if !out_samples.is_null() { *out_samples = sg.samples as u64; } Ok(0) }, -1)
}
/// Tree-level stepped start: decodes the Level 1 root of seg (interleaved L/R float32) and calls on_root(user, lr, samples)
/// so playback can begin immediately, then decodes the full selection (reusing that root) into out like
/// upa_stream_decode_segment_f32. on_root may be NULL. root_scratch receives the root (cap in floats, >= 2*segment_samples).
#[no_mangle] pub unsafe extern "C" fn upa_stream_decode_segment_root_first_f32(s: *mut UpaStream, seg: u32, ch: *const i32, n: u32,
    root_scratch: *mut f32, root_cap: usize, on_root: Option<unsafe extern "C" fn(*mut c_void, *const f32, u64)>, user: *mut c_void,
    out: *mut f32, out_cap: usize, out_samples: *mut u64) -> i32 {
    if s.is_null() || out.is_null() || root_scratch.is_null() { set_err("null arg"); return -1; }
    let root_sel = [-1i32]; let mut rs = 0u64;
    if upa_stream_decode_segment_f32(s, seg, root_sel.as_ptr(), 1, root_scratch, root_cap, &mut rs) != 0 { return -1; }
    if let Some(cb) = on_root { cb(user, root_scratch, rs); }
    upa_stream_decode_segment_f32(s, seg, ch, n, out, out_cap, out_samples)
}
/// Level 3 spatial JSON rebuilt byte-for-byte (NULL + empty error when the file has none). Owned by the stream.
#[no_mangle] pub unsafe extern "C" fn upa_stream_spatial_json(s: *mut UpaStream, len: *mut usize) -> *const c_char {
    if s.is_null() { set_err("null arg"); return std::ptr::null(); }
    let st = &mut *s;
    if st.spatial.is_none() {
        match st.s.spatial_json() { Ok(Some(j)) => st.spatial = Some(CString::new(j).unwrap_or_default()), Ok(None) => { set_err(""); return std::ptr::null(); } Err(e) => { set_err(&e.0); return std::ptr::null(); } }
    }
    let c = st.spatial.as_ref().unwrap(); if !len.is_null() { *len = c.as_bytes().len(); } c.as_ptr()
}
