//! C ABI (see include/underpressure.h).
use crate::container::*;
use std::cell::RefCell;
use std::ffi::{c_char, c_void, CStr, CString};
thread_local! { static LAST: RefCell<CString> = RefCell::new(CString::new("").unwrap()); }
fn set_err(m: &str) { LAST.with(|l| *l.borrow_mut() = CString::new(m.replace('\0', " ")).unwrap()); }
unsafe fn cs<'a>(p: *const c_char) -> Option<&'a str> { if p.is_null() { None } else { CStr::from_ptr(p).to_str().ok() } }
/// file = Some(path) for upa_open(); None for upa_open_io() readers (decoded through their callback I/O).
pub struct UpaReader { file: Option<String>, inner: UpaFile, scratch: Vec<u8> }

fn root_arg(a: i32, b: i32) -> RootMode { if a >= 0 && b >= 0 { RootMode::Pair(a.min(u16::MAX as i32) as u16, b.min(u16::MAX as i32) as u16) } else if a == -2 || b == -2 { RootMode::Downmix } else { RootMode::Auto } }
#[no_mangle] pub extern "C" fn upa_version() -> *const c_char { b"2.4.0\0".as_ptr() as *const c_char }
#[no_mangle] pub extern "C" fn upa_last_error() -> *const c_char { LAST.with(|l| l.borrow().as_ptr()) }
/// root_a/root_b: both >= 0 = that pair of master channels is the root; -1 = auto (stereo input -> pair 0,1, mono/multichannel -> downmix);
/// -2 = force the stereo downmix root.
#[no_mangle] pub unsafe extern "C" fn upa_encode_file(in_wav: *const c_char, out_upa: *const c_char, spatial_json: *const c_char, frame_ms: f64, root_a: i32, root_b: i32) -> i32 {
    let r = std::panic::catch_unwind(|| {
        let (i, o) = match (cs(in_wav), cs(out_upa)) { (Some(i), Some(o)) => (i, o), _ => return Err("null path".to_string()) };
        let mut opt = EncodeOptions::default(); if frame_ms > 0.0 { opt.frame_ms = frame_ms; }
        opt.spatial_json = cs(spatial_json).map(|s| s.to_string());
        opt.root = root_arg(root_a, root_b);
        encode_file(i, o, &opt).map(|_| ()).map_err(|e| e.0)
    });
    match r { Ok(Ok(())) => 0, Ok(Err(e)) => { set_err(&e); -1 } Err(_) => { set_err("panic"); -2 } }
}
/// level: 0 = fast (LMS presets 1-5), 1 = default (1-6), 2 = max (1-8 + long frames). UPA_ST_PRESETS still overrides.
#[no_mangle] pub unsafe extern "C" fn upa_encode_file_level(in_wav: *const c_char, out_upa: *const c_char, spatial_json: *const c_char, level: i32, root_a: i32, root_b: i32) -> i32 {
    let lv = match level { 0 => Level::Fast, 1 => Level::Default, 2 => Level::Max, 3 => Level::Ultra, _ => { set_err("level must be 0 (fast), 1 (default), 2 (max) or 3 (ultra)"); return -1; } };
    let r = std::panic::catch_unwind(|| {
        let (i, o) = match (cs(in_wav), cs(out_upa)) { (Some(i), Some(o)) => (i, o), _ => return Err("null path".to_string()) };
        let mut opt = EncodeOptions::with_level(lv);
        opt.spatial_json = cs(spatial_json).map(|s| s.to_string());
        opt.root = root_arg(root_a, root_b);
        encode_file(i, o, &opt).map(|_| ()).map_err(|e| e.0)
    });
    match r { Ok(Ok(())) => 0, Ok(Err(e)) => { set_err(&e); -1 } Err(_) => { set_err("panic"); -2 } }
}
#[no_mangle] pub unsafe extern "C" fn upa_open(path: *const c_char) -> *mut UpaReader {
    let p = match cs(path) { Some(p) => p, None => { set_err("null path"); return std::ptr::null_mut(); } };
    match UpaFile::open(p) { Ok(u) => Box::into_raw(Box::new(UpaReader { file: Some(p.to_string()), inner: u, scratch: vec![] })), Err(e) => { set_err(&e.0); std::ptr::null_mut() } }
}
#[no_mangle] pub unsafe extern "C" fn upa_close(r: *mut UpaReader) { if !r.is_null() { drop(Box::from_raw(r)); } }
#[no_mangle] pub unsafe extern "C" fn upa_channels(r: *const UpaReader) -> u32 { (*r).inner.hdr.channels as u32 }
#[no_mangle] pub unsafe extern "C" fn upa_sample_rate(r: *const UpaReader) -> u32 { (*r).inner.hdr.sample_rate }
#[no_mangle] pub unsafe extern "C" fn upa_format(r: *const UpaReader) -> u32 { let f = (*r).inner.hdr.format; (if f == crate::FMT_INT16 { crate::FMT_INT24 } else { f }) as u32 }
/// v1.2: bits per sample of the original source (16, 24 or 32). 16-bit sources are delivered as 24-bit PCM (low 8 bits zero).
#[no_mangle] pub unsafe extern "C" fn upa_bits_per_sample(r: *const UpaReader) -> u32 { (*r).inner.hdr.source_bits() as u32 }
#[no_mangle] pub unsafe extern "C" fn upa_total_samples(r: *const UpaReader) -> u64 { (*r).inner.hdr.total_samples }
#[no_mangle] pub unsafe extern "C" fn upa_frame_size(r: *const UpaReader) -> u32 { (*r).inner.hdr.frame_size }
#[no_mangle] pub unsafe extern "C" fn upa_branch_count(r: *const UpaReader) -> u32 { (*r).inner.hdr.branches.len() as u32 }
/// channels[i] = -1 selects the Level 1 stereo root. Writes a WAV; *bytes_read receives bytes read from the .upa.
#[no_mangle] pub unsafe extern "C" fn upa_decode_to_wav(r: *mut UpaReader, out_wav: *const c_char, channels: *const i32, n: u32, bytes_read: *mut u64) -> i32 {
    if r.is_null() || channels.is_null() { set_err("null arg"); return -1; }
    let out = match cs(out_wav) { Some(o) => o.to_string(), None => { set_err("null path"); return -1; } };
    let sel: Vec<Sel> = std::slice::from_raw_parts(channels, n as usize).iter().map(|&c| if c < 0 { Sel::Root } else { Sel::Ch(c as u16) }).collect();
    let rd = &mut *r;
    let res = match rd.file.clone() {
        Some(file) => std::panic::catch_unwind(|| decode_to_file(&file, &out, &sel, false, crate::par::threads_default())),
        None => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode_upafile_to_file(&mut rd.inner, &out, &sel, false, crate::par::threads_default()))),
    };
    match res {
        Ok(Ok(st)) => { if !bytes_read.is_null() { *bytes_read = st.bytes_read; } 0 }
        Ok(Err(e)) => { set_err(&e.0); -1 } Err(_) => { set_err("panic"); -2 }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Streaming ABI (UPA_STREAMING_ABI 1, additive): caller-supplied I/O, per-segment decode, UPK1 packet decoder.
// Same contract as integrations/ffmpeg/include/underpressure_ext.h (UPA_EXT_API_VERSION 1).
// ---------------------------------------------------------------------------------------------------------------
pub type UpaReadAtFn = unsafe extern "C" fn(opaque: *mut c_void, off: u64, buf: *mut c_void, len: usize) -> i32;
#[repr(C)]
pub struct UpaIO { pub opaque: *mut c_void, pub size: u64, pub read_at: Option<UpaReadAtFn>, pub path: *const c_char }
struct CallbackIo { opaque: *mut c_void, f: UpaReadAtFn }
// The caller guarantees opaque outlives the reader; a reader is used from one thread at a time.
unsafe impl Send for CallbackIo {}
impl ReadAt for CallbackIo {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> std::io::Result<()> {
        if buf.is_empty() { return Ok(()); }
        if unsafe { (self.f)(self.opaque, off, buf.as_mut_ptr() as *mut c_void, buf.len()) } == 0 { Ok(()) } else { Err(std::io::Error::other("read_at callback failed")) }
    }
}
fn guard<T>(fail: T, f: impl FnOnce() -> Result<T, String>) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) { Ok(Ok(v)) => { v } Ok(Err(e)) => { set_err(&e); fail } Err(_) => { set_err("panic"); fail } }
}
unsafe fn selection(channels: *const i32, n: u32) -> Result<Vec<Sel>, String> {
    if channels.is_null() || n == 0 { return Err("empty channel selection".into()); }
    if n > 65535 { return Err("too many channels selected".into()); }
    Ok(std::slice::from_raw_parts(channels, n as usize).iter().map(|&c| if c < 0 { Sel::Root } else if c > 0xFFFE { Sel::Ch(0xFFFE) } else { Sel::Ch(c as u16) }).collect())
}
fn out_channels(sel: &[Sel]) -> usize { sel.iter().map(|s| if *s == Sel::Root { 2 } else { 1 }).sum() }

/// Like upa_open() but reads only through io->read_at (header + index on open). io is copied; opaque must outlive the reader.
/// io->size == 0 means "unknown". When read_at is NULL, io->path (a local file) is opened instead.
#[no_mangle] pub unsafe extern "C" fn upa_open_io(io: *const UpaIO) -> *mut UpaReader {
    if io.is_null() { set_err("null io"); return std::ptr::null_mut(); }
    let io = &*io;
    match io.read_at {
        Some(f) => guard(std::ptr::null_mut(), || {
            let len = if io.size == 0 { u64::MAX } else { io.size };
            let u = UpaFile::from_reader(Box::new(CallbackIo { opaque: io.opaque, f }), len).map_err(|e| e.0)?;
            Ok(Box::into_raw(Box::new(UpaReader { file: None, inner: u, scratch: vec![] })))
        }),
        None if !io.path.is_null() => upa_open(io.path),
        None => { set_err("io.read_at is NULL"); std::ptr::null_mut() }
    }
}
/// Number of segments (header.nseg).
#[no_mangle] pub unsafe extern "C" fn upa_segment_count(r: *const UpaReader) -> u32 { if r.is_null() { 0 } else { (*r).inner.hdr.nseg } }
/// Samples per channel in every segment except possibly the last.
#[no_mangle] pub unsafe extern "C" fn upa_segment_samples(r: *const UpaReader) -> u32 { if r.is_null() { 0 } else { (*r).inner.hdr.seg_samples().min(u32::MAX as u64) as u32 } }
/// Total bytes this reader has read from the .upa so far (header + index + every branch range decoded).
#[no_mangle] pub unsafe extern "C" fn upa_bytes_read(r: *const UpaReader) -> u64 { if r.is_null() { 0 } else { (*r).inner.bytes_read } }
/// Decode ONE segment to packed little-endian interleaved PCM (3 bytes int24 / 4 bytes float32), reading only that
/// segment's needed branch byte ranges. channels[i] = -1 selects the Level 1 stereo root (2 output channels).
#[no_mangle] pub unsafe extern "C" fn upa_decode_segment(r: *mut UpaReader, seg: u32, channels: *const i32, n: u32, out: *mut u8, out_cap: usize, out_samples: *mut u64) -> i32 {
    if r.is_null() || out.is_null() { set_err("null arg"); return -1; }
    let rd = &mut *r;
    guard(-1, || {
        let sel = selection(channels, n)?;
        if seg >= rd.inner.hdr.nseg { return Err("segment out of range".into()); }
        let need = rd.inner.segment_len(seg) as usize * out_channels(&sel) * rd.inner.hdr.bytes_per_sample();
        if need > out_cap { return Err(format!("output buffer too small ({} > {})", need, out_cap)); }
        let mut buf = std::mem::take(&mut rd.scratch); buf.clear(); let mut got = 0u64;
        let res = rd.inner.decode_range(&sel, crate::par::threads_default(), false, seg, seg + 1, &mut |_, chs| {
            interleave(chs, &mut buf); got += match chs.first() { Some(Chan::I(v)) => v.len() as u64, Some(Chan::F(v)) => v.len() as u64, None => 0 }; Ok(()) });
        let res = res.map_err(|e| e.0).and_then(|_| {
            if buf.len() > out_cap { return Err(format!("output buffer too small ({} > {})", buf.len(), out_cap)); }
            std::ptr::copy_nonoverlapping(buf.as_ptr(), out, buf.len());
            if !out_samples.is_null() { *out_samples = got; } Ok(0) });
        rd.scratch = buf; res
    })
}

/// UPK1 packet decoder (see underpressure_ext.h).
pub struct UpaDecoder { inner: UpaFile }
struct Pkt { seg: u32, samples: u32, sel: Vec<Sel>, blobs: Vec<Option<(Vec<u8>, u32)>> }
fn parse_pkt(d: &UpaFile, p: &[u8], want_data: bool) -> Result<Pkt, String> {
    let mut i = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> { if i + n > p.len() { return Err("truncated UPK1 packet".into()); } let s = &p[i..i + n]; i += n; Ok(s) };
    let h = take(12)?;
    if h[0] != 1 { return Err("unsupported UPK1 packet version".into()); }
    let nsel = u16::from_le_bytes([h[2], h[3]]) as usize; let seg = u32::from_le_bytes(h[4..8].try_into().unwrap()); let samples = u32::from_le_bytes(h[8..12].try_into().unwrap());
    if nsel == 0 { return Err("UPK1 packet selects no channels".into()); }
    let mut sel = Vec::with_capacity(nsel);
    for _ in 0..nsel { let s = take(2)?; let v = i16::from_le_bytes([s[0], s[1]]); sel.push(if v < 0 { Sel::Root } else { Sel::Ch(v as u16) }); }
    let nbr = { let s = take(2)?; u16::from_le_bytes([s[0], s[1]]) as usize };
    let nb = d.hdr.branches.len(); let mut blobs: Vec<Option<(Vec<u8>, u32)>> = vec![None; nb];
    for _ in 0..nbr {
        let e = take(10)?; let b = u16::from_le_bytes([e[0], e[1]]) as usize; let len = u32::from_le_bytes(e[2..6].try_into().unwrap()) as usize; let ck = u32::from_le_bytes(e[6..10].try_into().unwrap());
        let data = take(len)?;
        if b >= nb || blobs[b].is_some() { return Err("bad branch in UPK1 packet".into()); }
        blobs[b] = Some((if want_data { data.to_vec() } else { vec![] }, ck));
    }
    if seg >= d.hdr.nseg { return Err("segment out of range".into()); }
    if samples as u64 != d.segment_len(seg) { return Err("UPK1 sample count does not match the header".into()); }
    d.needed_branches(&sel).map_err(|e| e.0)?;
    Ok(Pkt { seg, samples, sel, blobs })
}
/// header = the .upa file header bytes [0, header_len) (FFmpeg extradata).
#[no_mangle] pub unsafe extern "C" fn upa_dec_open(header: *const u8, header_len: usize) -> *mut UpaDecoder {
    if header.is_null() { set_err("null header"); return std::ptr::null_mut(); }
    let h = std::slice::from_raw_parts(header, header_len);
    guard(std::ptr::null_mut(), || { let u = UpaFile::for_packets(h).map_err(|e| e.0)?; Ok(Box::into_raw(Box::new(UpaDecoder { inner: u }))) })
}
#[no_mangle] pub unsafe extern "C" fn upa_dec_close(d: *mut UpaDecoder) { if !d.is_null() { drop(Box::from_raw(d)); } }
#[no_mangle] pub unsafe extern "C" fn upa_dec_sample_rate(d: *const UpaDecoder) -> u32 { if d.is_null() { 0 } else { (*d).inner.hdr.sample_rate } }
#[no_mangle] pub unsafe extern "C" fn upa_dec_format(d: *const UpaDecoder) -> u32 { if d.is_null() { 0 } else { let f = (*d).inner.hdr.format; (if f == crate::FMT_INT16 { crate::FMT_INT24 } else { f }) as u32 } }
#[no_mangle] pub unsafe extern "C" fn upa_dec_packet_info(d: *const UpaDecoder, pkt: *const u8, pkt_len: usize, out_samples: *mut u32, out_channels_: *mut u32) -> i32 {
    if d.is_null() || pkt.is_null() { set_err("null arg"); return -1; }
    let p = std::slice::from_raw_parts(pkt, pkt_len);
    guard(-1, || { let k = parse_pkt(&(*d).inner, p, false)?;
        if !out_samples.is_null() { *out_samples = k.samples; } if !out_channels_.is_null() { *out_channels_ = out_channels(&k.sel) as u32; } Ok(0) })
}
/// Output: interleaved 32-bit words - INT24 as MSB-aligned int32 (sample << 8), FLOAT32 as IEEE float.
#[no_mangle] pub unsafe extern "C" fn upa_dec_decode(d: *mut UpaDecoder, pkt: *const u8, pkt_len: usize, out: *mut c_void, out_cap_bytes: usize) -> i32 {
    if d.is_null() || pkt.is_null() || out.is_null() { set_err("null arg"); return -1; }
    let p = std::slice::from_raw_parts(pkt, pkt_len); let dec = &mut *d;
    guard(-1, || {
        let k = parse_pkt(&dec.inner, p, true)?;
        let nc = out_channels(&k.sel); let need = k.samples as usize * nc * 4;
        if need > out_cap_bytes { return Err(format!("output buffer too small ({} > {})", need, out_cap_bytes)); }
        let o = std::slice::from_raw_parts_mut(out as *mut u32, k.samples as usize * nc);
        let mut done = false;
        dec.inner.decode_packet_segment(k.seg, &k.sel, k.blobs, &mut |_, chs| {
            if chs.len() != nc { return crate::err("channel count mismatch"); }
            for (c, ch) in chs.iter().enumerate() { match ch {
                Chan::I(v) => { if v.len() != k.samples as usize { return crate::err("sample count mismatch"); } for (t, &x) in v.iter().enumerate() { o[t * nc + c] = ((x as i32) << 8) as u32; } }
                Chan::F(v) => { if v.len() != k.samples as usize { return crate::err("sample count mismatch"); } for (t, &x) in v.iter().enumerate() { o[t * nc + c] = x; } } } }
            done = true; Ok(()) }).map_err(|e| e.0)?;
        if !done { return Err("no output".into()); } Ok(0)
    })
}
