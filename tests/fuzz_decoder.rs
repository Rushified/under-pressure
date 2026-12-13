//! Decoder fuzz / mutation stress pass over the Rust decoder (UpaFile::from_bytes + decode), the streaming C ABI
//! (upa_open_io + upa_decode_segment) and the UPK1 packet decoder (upa_dec_*). Seeds: real .upa files (stereo pair root,
//! 6-ch downmix + root prediction, 5 ms frames, float32, spatial leaves). Mutations: truncation, zero length, bit flips,
//! garbage header, oversized header/index/length fields, invalid segment indices, invalid UTF-8 in the spatial JSON blob,
//! random bytes, splices. Any panic (including a panic caught inside the C ABI, reported as "panic") fails the test.
//! CI smoke: default 1500 iterations. Long run: UPA_FUZZ_ITERS=50000 cargo test --release --test fuzz_decoder -- --nocapture
use std::ffi::{c_void, CStr};
use std::io::Write;
use underpressure::ffi::*;
use underpressure::*;
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } fn below(&mut self, n: usize) -> usize { if n == 0 { 0 } else { (self.next() % n as u64) as usize } } }
fn tmp(n: &str) -> String { let d = std::env::temp_dir().join("upa_tests_fuzz"); std::fs::create_dir_all(&d).unwrap(); d.join(n).to_string_lossy().into_owned() }
fn write_wav(path: &str, nch: u16, sr: u32, float: bool, n: usize, seed: u64) { write_wav_b(path, nch, sr, float, if float { 32 } else { 24 }, n, seed) }
/// bits: 16 = native 16-bit, 24, 32 = float, 1624 = 16-bit content padded into 24-bit
fn write_wav_b(path: &str, nch: u16, sr: u32, float: bool, bits: u16, n: usize, seed: u64) {
    let mut r = Rng(seed); let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    wav::write_header(&mut f, nch, sr, float, if bits == 1624 { 24 } else { bits }, n as u64).unwrap();
    for t in 0..n { for c in 0..nch as usize { let s = (t as f64 * 0.01 * (c + 1) as f64).sin() * 0.3 + ((r.next() % 2001) as f64 - 1000.0) * 1e-5;
        if float { f.write_all(&(s as f32).to_le_bytes()).unwrap(); } else if bits == 16 { f.write_all(&((s * 31000.0) as i16).to_le_bytes()).unwrap(); } else if bits == 1624 { f.write_all(&((((s * 31000.0) as i32) << 8) as u32).to_le_bytes()[0..3]).unwrap(); } else { f.write_all(&(((s * 8e6) as i32) as u32).to_le_bytes()[0..3]).unwrap(); } } }
}
fn seeds() -> Vec<Vec<u8>> {
    let mut v = vec![];
    let mut enc = |name: &str, nch: u16, float: bool, f: &dyn Fn(&mut EncodeOptions)| {
        let w = tmp(&format!("{}.wav", name)); let p = tmp(&format!("{}.upa", name)); write_wav(&w, nch, 48000, float, 48000 + 4000, nch as u64 * 7 + 1);
        let mut o = EncodeOptions::default(); o.threads = 2; f(&mut o); encode_file(&w, &p, &o).unwrap(); v.push(std::fs::read(&p).unwrap());
    };
    enc("stereo", 2, false, &|_| {});
    enc("dm6", 6, false, &|o| { o.frame_ms = 5.0; o.seg_frames = 100; o.root = RootMode::Downmix; });
    enc("pair6", 6, false, &|_| {}); // Auto resolves 3..=8 channels to the front-pair root
    // v1.2.1: explicit front-pair (pair:0,1) 5.1 seed, pinned so it stays a ch0+ch1 root even if Auto ever changes
    enc("fp51", 6, false, &|o| { o.root = RootMode::Pair(0, 1); });
    enc("f32", 4, true, &|_| {});
    let mut j = String::from("{\"metadata_frame_rate_hz\":50,\"frames\":60,\"objects\":[{\"channel\":2,\"cls\":\"x\",\"azimuth_deg\":[");
    for t in 0..60 { if t > 0 { j.push(','); } j.push_str(&spatial::fmt_num(t * 30, 2, 1)); } j.push_str("]}]}");
    let jp = tmp("sp.json"); std::fs::write(&jp, &j).unwrap();
    enc("spatial", 4, false, &|o| { o.spatial_json = Some(jp.clone()); });
    // v1.2 seeds: native 16-bit stereo, 16-bit mono root, 16-in-24 5.1 (wasted-LSB frames + front-pair root via Auto)
    for (name, nch, bits) in [("s16", 2u16, 16u16), ("m16", 1, 16), ("p6", 6, 1624)] {
        let w = tmp(&format!("{}.wav", name)); let p = tmp(&format!("{}.upa", name)); write_wav_b(&w, nch, 44100, false, bits, 44100 + 3000, nch as u64 * 5 + 3);
        let mut o = EncodeOptions::default(); o.threads = 2; encode_file(&w, &p, &o).unwrap(); v.push(std::fs::read(&p).unwrap());
    }
    v
}
fn mutate(r: &mut Rng, seed: &[u8], kind: usize) -> Vec<u8> {
    let mut b = seed.to_vec(); let n = b.len(); let hl = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    match kind {
        0 => { b.truncate(r.below(n)); }                                                         // truncation
        1 => { b.clear(); }                                                                       // zero length
        2 => { for _ in 0..1 + r.below(16) { let i = r.below(n); b[i] ^= 1 << r.below(8); } }     // bit flips anywhere
        3 => { for i in 0..r.below(hl.min(n)) { if r.below(4) == 0 { b[i] = r.next() as u8; } } } // garbage header
        4 => { let i = r.below(hl.saturating_sub(4).max(1)); let v: [u8; 4] = match r.below(4) { 0 => [0xff; 4], 1 => [0xff, 0xff, 0xff, 0x7f], 2 => [0, 0, 0, 0x80], _ => [0, 0, 0, 0] }; if i + 4 <= n { b[i..i + 4].copy_from_slice(&v); } } // oversized fields
        5 => { if hl + 8 <= n { let k = hl + r.below(n.saturating_sub(hl).min(4096)); let v = (r.next() as u32 | 0x8000_0000).to_le_bytes(); if k + 4 <= n { b[k..k + 4].copy_from_slice(&v); } } } // index lengths / offsets
        6 => { let s = hl + r.below(n.saturating_sub(hl).max(1)); for _ in 0..24 { let i = (s + r.below(96)).min(n - 1); b[i] = r.next() as u8; } } // payload / rANS state corruption
        7 => { if hl + 8 <= n { for _ in 0..32 { let i = hl + r.below(n - hl); b[i] = [0xC0, 0xFF, 0xFE, 0x80, 0xED][r.below(5)]; } } } // invalid UTF-8 bytes (spatial JSON blob / leaves)
        8 => { b = (0..r.below(4096)).map(|_| r.next() as u8).collect(); if r.below(2) == 0 && b.len() >= 12 { b[0..4].copy_from_slice(b"UPA1"); b[4] = 1; b[5] = 0; } } // random bytes (+ valid magic)
        _ => { let i = r.below(n); let j = r.below(n); let (a, z) = (i.min(j), i.max(j)); let chunk: Vec<u8> = b[a..z.min(a + 256)].to_vec(); let at = r.below(n); b.splice(at..at, chunk); } // splice/duplicate
    }
    b
}
struct Mem { b: Vec<u8> }
unsafe extern "C" fn mem_read(o: *mut c_void, off: u64, buf: *mut c_void, len: usize) -> i32 {
    let m = &*(o as *const Mem); let a = off as usize; if off > usize::MAX as u64 || a.checked_add(len).map_or(true, |e| e > m.b.len()) { return 1; }
    std::ptr::copy_nonoverlapping(m.b.as_ptr().add(a), buf as *mut u8, len); 0
}
fn last_err_is_panic() -> bool { unsafe { CStr::from_ptr(upa_last_error()).to_string_lossy().contains("panic") } }
/// Returns (rust_ok, c_ok, panics).
fn run_one(b: Vec<u8>, r: &mut Rng) -> (bool, bool, u64) {
    let mut panics = 0;
    let bb = b.clone();
    let rust = std::panic::catch_unwind(move || -> Result<()> {
        let mut u = UpaFile::from_bytes(bb)?; let nch = u.hdr.channels;
        let mut sel: Vec<Sel> = (0..nch.min(64)).map(Sel::Ch).collect(); sel.push(Sel::Root);
        u.decode(&sel, 2, true, &mut |_, _| Ok(()))?;
        let _ = u.decode_range(&[Sel::Root], 1, false, u.hdr.nseg.saturating_sub(1), u.hdr.nseg + 3, &mut |_, _| Ok(()));
        Ok(())
    });
    let rust_ok = match rust { Ok(Ok(())) => true, Ok(Err(_)) => false, Err(_) => { panics += 1; false } };
    let mut c_ok = false;
    let mem = Box::new(Mem { b: b.clone() });
    let io = UpaIO { opaque: &*mem as *const Mem as *mut c_void, size: b.len() as u64, read_at: Some(mem_read), path: std::ptr::null() };
    unsafe {
        let rd = upa_open_io(&io);
        if rd.is_null() { if last_err_is_panic() { panics += 1; } } else {
            let nseg = upa_segment_count(rd); let ss = upa_segment_samples(rd) as usize; let nch = upa_channels(rd).min(64) as i32;
            let cap = (ss.min(1 << 20)) * (nch as usize + 2) * 4; let mut out = vec![0u8; cap.max(16)];
            let chans: Vec<i32> = (-1..nch).collect(); let mut ok_all = true;
            // all valid segments, then invalid segment indices
            for seg in (0..nseg.min(8)).chain([nseg, nseg.wrapping_add(1), u32::MAX]) {
                let mut ns = 0u64; let rc = upa_decode_segment(rd, seg, chans.as_ptr(), chans.len() as u32, out.as_mut_ptr(), out.len(), &mut ns);
                if rc != 0 { if seg < nseg { ok_all = false; } if last_err_is_panic() { panics += 1; } } else if seg >= nseg { panics += 1000; } // invalid index must fail
            }
            // bogus channel selections and an undersized output buffer
            let bad = [nch + 5, -7, i32::MAX]; let mut ns = 0u64;
            if upa_decode_segment(rd, 0, bad.as_ptr(), 3, out.as_mut_ptr(), out.len(), &mut ns) != 0 && last_err_is_panic() { panics += 1; }
            if nseg > 0 && upa_decode_segment(rd, 0, chans.as_ptr(), chans.len() as u32, out.as_mut_ptr(), 7, &mut ns) != 0 && last_err_is_panic() { panics += 1; }
            c_ok = ok_all; upa_close(rd);
        }
        // UPK1 packet decoder: header (possibly mutated) + random / mutated packets
        let hl = if b.len() >= 12 { (u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize).min(b.len()) } else { b.len() };
        let d = upa_dec_open(b.as_ptr(), hl);
        if d.is_null() { if last_err_is_panic() { panics += 1; } } else {
            let mut out = vec![0u8; 1 << 16];
            for _ in 0..3 { let mut pkt: Vec<u8> = (0..r.below(512)).map(|_| r.next() as u8).collect(); if pkt.len() >= 4 && r.below(2) == 0 { pkt[0..4].copy_from_slice(b"UPK1"); }
                let (mut s, mut c) = (0u32, 0u32);
                if upa_dec_packet_info(d, pkt.as_ptr(), pkt.len(), &mut s, &mut c) != 0 && last_err_is_panic() { panics += 1; }
                if upa_dec_decode(d, pkt.as_ptr(), pkt.len(), out.as_mut_ptr() as *mut c_void, out.len()) != 0 && last_err_is_panic() { panics += 1; } }
            upa_dec_close(d);
        }
    }
    (rust_ok, c_ok, panics)
}
#[test]
fn fuzz_decoder_rust_and_c_abi() {
    let iters: usize = std::env::var("UPA_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    let seeds = seeds(); let mut r = Rng(0x5EED_1234_ABCD);
    if std::env::var("UPA_FUZZ_DEBUG").is_ok() { std::panic::set_hook(Box::new(|i| eprintln!("PANIC {}", i))); } else { std::panic::set_hook(Box::new(|_| {})); }
    // unmodified seeds must decode everywhere
    for (i, s) in seeds.iter().enumerate() { let (a, c, p) = run_one(s.clone(), &mut r); if !(a && c && p == 0) { let _ = std::panic::take_hook(); panic!("seed {} rust_ok={} c_ok={} panics={} err={:?}", i, a, c, p, unsafe { CStr::from_ptr(upa_last_error()) }); } }
    let t0 = std::time::Instant::now(); let (mut rust_ok, mut c_ok, mut panics) = (0u64, 0u64, 0u64); let mut per_kind = [0u64; 10];
    for it in 0..iters {
        let kind = match std::env::var("UPA_FUZZ_KIND").ok().and_then(|v| v.parse().ok()) { Some(k) => k, None => it % 10 }; let b = mutate(&mut r, &seeds[(it / 10) % seeds.len()], kind);
        let (a, c, p) = run_one(b, &mut r); rust_ok += a as u64; c_ok += c as u64; panics += p; if p > 0 { per_kind[kind] += 1; }
    }
    let _ = std::panic::take_hook();
    eprintln!("fuzz: {} mutated inputs x (Rust decode + C ABI streaming + UPK1 packets) in {:.1} s: Rust ok {}, C ok {}, clean errors otherwise; panics {} (by mutation kind {:?})",
        iters, t0.elapsed().as_secs_f64(), rust_ok, c_ok, panics, per_kind);
    assert_eq!(panics, 0, "decoder panicked / accepted an invalid segment on malformed input");
}
