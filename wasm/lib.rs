//! underpressure-wasm: browser decoder for Under Pressure (.upa), built for wasm32-unknown-unknown.
//! Licensed under the Apache License, Version 2.0. No dependencies beyond libunderpressure (pure Rust std).
//!
//! Memory protocol (all integers are wasm i32/u32, pointers into linear memory):
//!   ptr = upa_alloc(len); copy the .upa bytes there; upa_open(ptr, len) takes ownership (0 = ok, <0 = error).
//!   upa_info() / upa_spatial() / upa_error() write UTF-8 text and return its length; read it at upa_text_ptr().
//!   upa_begin(mode) resets the byte counter; upa_decode_seg(mode, seg) decodes one 1-second segment to planar f32
//!   at upa_out_ptr() (upa_out_channels() planes of N samples, N = return value); upa_bytes_read() = bytes touched.
//!   mode 1 = Level 1 stereo root only, mode 2 = all channels (Level 1 + Level 2 branches).
use std::cell::RefCell;
use underpressure::*;

struct St { u: Option<UpaFile>, hdr_bytes: u64, out: Vec<f32>, out_ch: u32, text: Vec<u8> }
thread_local! { static S: RefCell<St> = RefCell::new(St { u: None, hdr_bytes: 0, out: Vec::new(), out_ch: 0, text: Vec::new() }); }
fn set_text(s: &mut St, t: String) -> i32 { s.text = t.into_bytes(); s.text.len() as i32 }
fn fail(s: &mut St, e: impl std::fmt::Display) -> i32 { set_text(s, e.to_string()); -1 }
fn esc(x: &str) -> String { x.replace('\\', "\\\\").replace('"', "\\\"") }

#[no_mangle] pub extern "C" fn upa_alloc(len: usize) -> *mut u8 { let mut v = Vec::<u8>::with_capacity(len); let p = v.as_mut_ptr(); std::mem::forget(v); p }
#[no_mangle] pub unsafe extern "C" fn upa_free(ptr: *mut u8, len: usize) { if !ptr.is_null() { drop(Vec::from_raw_parts(ptr, 0, len)); } }
#[no_mangle] pub extern "C" fn upa_text_ptr() -> *const u8 { S.with(|s| s.borrow().text.as_ptr()) }
#[no_mangle] pub extern "C" fn upa_out_ptr() -> *const f32 { S.with(|s| s.borrow().out.as_ptr()) }
#[no_mangle] pub extern "C" fn upa_out_channels() -> u32 { S.with(|s| s.borrow().out_ch) }
#[no_mangle] pub extern "C" fn upa_bytes_read() -> f64 { S.with(|s| s.borrow().u.as_ref().map(|u| u.bytes_read as f64).unwrap_or(0.0)) }
#[no_mangle] pub extern "C" fn upa_nseg() -> u32 { S.with(|s| s.borrow().u.as_ref().map(|u| u.hdr.nseg).unwrap_or(0)) }

/// Takes ownership of a buffer returned by upa_alloc(len) and filled with a whole .upa file.
#[no_mangle] pub unsafe extern "C" fn upa_open(ptr: *mut u8, len: usize) -> i32 {
    let buf = Vec::from_raw_parts(ptr, len, len);
    S.with(|s| { let mut s = s.borrow_mut(); s.u = None; s.out = Vec::new();
        match UpaFile::from_bytes(buf) { Ok(u) => { s.hdr_bytes = u.bytes_read; s.u = Some(u); 0 } Err(e) => fail(&mut s, e) } })
}
#[no_mangle] pub extern "C" fn upa_close() { S.with(|s| { let mut s = s.borrow_mut(); s.u = None; s.out = Vec::new(); }) }
/// Reset the selective-read counter to just the header + tree index (always needed) before a decode pass.
#[no_mangle] pub extern "C" fn upa_begin() { S.with(|s| { let mut s = s.borrow_mut(); let h = s.hdr_bytes; if let Some(u) = s.u.as_mut() { u.bytes_read = h; } }) }

#[no_mangle] pub extern "C" fn upa_info() -> i32 {
    S.with(|s| { let mut s = s.borrow_mut();
        let t = { let u = match s.u.as_ref() { Some(u) => u, None => return -1 }; let h = &u.hdr;
            let nb = h.branches.len(); let mut tot = vec![0u64; nb];
            for (_, e) in &u.index { for (b, x) in e.iter().enumerate() { tot[b] += x.0 as u64; } }
            let flt = h.format == FMT_F32; let bps: u64 = if flt { 4 } else { 3 };
            let pcm = h.total_samples * h.channels as u64 * bps;
            let root: u64 = tot[0]; let mut l2 = 0u64; let mut l3 = h.spatial_len;
            let mut br = Vec::new();
            for (b, x) in h.branches.iter().enumerate() { if x.kind == BR_CHANNEL { l2 += tot[b]; } if x.kind == BR_SPATIAL { l3 += tot[b]; }
                br.push(format!("{{\"name\":\"{}\",\"level\":{},\"kind\":{},\"channel\":{},\"bytes\":{}}}", esc(&x.name), x.level, x.kind, if x.channel == NONE16 { -1 } else { x.channel as i32 }, tot[b])); }
            format!("{{\"magic\":\"UPA1\",\"format_version\":1,\"lib_version\":\"{}\",\"profile\":{},\"sample_rate\":{},\"float\":{},\"bits\":{},\"channels\":{},\"total_samples\":{},\"duration_s\":{:.6},\"frame_size\":{},\"frames_per_seg\":{},\"nseg\":{},\"root_mode\":\"{}\",\"root_a\":{},\"root_b\":{},\"root_pred\":{},\"file_bytes\":{},\"header_index_bytes\":{},\"pcm_bytes\":{},\"ratio_pct\":{:.4},\"root_bytes\":{},\"branch_bytes\":{},\"spatial_bytes\":{},\"has_spatial\":{},\"branches\":[{}]}}",
                VERSION, h.profile, h.sample_rate, flt, h.source_bits(), h.channels, h.total_samples, h.total_samples as f64 / h.sample_rate as f64,
                h.frame_size, h.frames_per_seg, h.nseg, if h.root_mode == ROOT_PAIR { "pair" } else if h.root_mode == underpressure::ROOT_MONO { "mono" } else { "downmix" },
                if h.root_mode == ROOT_PAIR { h.root_a as i32 } else { -1 }, if h.root_mode == ROOT_PAIR { h.root_b as i32 } else { -1 }, h.root_pred,
                u.file_len, s.hdr_bytes, pcm, 100.0 * u.file_len as f64 / pcm as f64, root, l2, l3, h.spatial_len > 0, br.join(",")) };
        set_text(&mut s, t) })
}

/// Decode one segment. mode 1 = stereo root (2 planes), mode 2 = every channel in channel order. Returns samples per plane.
#[no_mangle] pub extern "C" fn upa_decode_seg(mode: u32, seg: u32) -> i32 {
    S.with(|s| { let mut s = s.borrow_mut(); let st = &mut *s;
        let u = match st.u.as_mut() { Some(u) => u, None => return -1 };
        let sel: Vec<Sel> = if mode == 1 { vec![Sel::Root] } else { (0..u.hdr.channels).map(Sel::Ch).collect() };
        let flt = u.hdr.format == FMT_F32; let out = &mut st.out; let mut nout = 0u32; let mut n = 0usize;
        let r = u.decode_range(&sel, 1, false, seg, seg + 1, &mut |_, chs| {
            n = match &chs[0] { Chan::I(v) => v.len(), Chan::F(v) => v.len() }; nout = chs.len() as u32;
            out.clear(); out.reserve(n * chs.len());
            for c in chs { match c { Chan::I(v) => out.extend(v.iter().map(|&x| x as f32 * (1.0 / 8388608.0))), Chan::F(v) => out.extend(v.iter().map(|&x| f32::from_bits(x))) } }
            let _ = flt; Ok(()) });
        match r { Ok(_) => { st.out_ch = nout; n as i32 } Err(e) => fail(st, e) } })
}

/// Decode the Level 3 spatial leaves (static template + every leaf branch) and return the rebuilt spatial JSON length.
#[no_mangle] pub extern "C" fn upa_spatial() -> i32 {
    S.with(|s| { let mut s = s.borrow_mut(); let st = &mut *s;
        let u = match st.u.as_mut() { Some(u) => u, None => return -1 };
        if u.hdr.spatial_len == 0 { return fail(st, "no spatial metadata"); }
        let n = u.hdr.nseg;
        match u.decode_range(&[], 1, true, 0, n, &mut |_, _| Ok(())) { Ok(d) => { let j = d.spatial_json.unwrap_or_default(); set_text(st, j) } Err(e) => fail(st, e) } })
}
