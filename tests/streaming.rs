//! v0.2 streaming ABI: upa_open_io + upa_decode_segment + UPK1 packet decoder, through the real C ABI.
//! Verifies bit-exactness vs the whole-file decoder ('upa decode' path) for all channels, the stereo root,
//! channel subsets and v1.1 stateful (mode 8 / float mode 9) files, and that only header + index bytes are read
//! on open and only the requested segment's needed branch bytes per decoded segment.
use std::ffi::c_void;
use std::io::Write;
use underpressure::ffi::*;
use underpressure::*;

struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
fn tmp(n: &str) -> String { let d = std::env::temp_dir().join("upa_tests_stream"); std::fs::create_dir_all(&d).unwrap(); d.join(n).to_string_lossy().into_owned() }
fn write_wav(path: &str, nch: u16, sr: u32, float: bool, data: &[Vec<u32>]) {
    let n = data[0].len() as u64; let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    wav::write_header(&mut f, nch, sr, float, if float { 32 } else { 24 }, n).unwrap();
    for t in 0..n as usize { for c in 0..nch as usize { let v = data[c][t]; if float { f.write_all(&v.to_le_bytes()).unwrap(); } else { f.write_all(&v.to_le_bytes()[0..3]).unwrap(); } } }
}
fn signal(nch: usize, n: usize, float: bool) -> Vec<Vec<u32>> {
    let mut r = Rng(777);
    (0..nch).map(|c| (0..n).map(|t| {
        let s = (t as f64 * 0.007 * (c + 1) as f64).sin() * 0.3 + (t as f64 * 0.0003).sin() * 0.1 * (c % 3) as f64 + ((r.next() % 2001) as f64 - 1000.0) * 1e-6;
        if float { (s as f32).to_bits() } else { (((s * 8_000_000.0) as i32) as u32) & 0xffffff } }).collect()).collect()
}
struct Mem { b: Vec<u8>, read: u64, calls: u64 }
unsafe extern "C" fn mem_read(o: *mut c_void, off: u64, buf: *mut c_void, len: usize) -> i32 {
    let m = &mut *(o as *mut Mem); let a = off as usize;
    if a + len > m.b.len() { return 1; }
    std::ptr::copy_nonoverlapping(m.b.as_ptr().add(a), buf as *mut u8, len); m.read += len as u64; m.calls += 1; 0
}
fn reference(p: &str, sel: &[Sel]) -> Vec<u8> {
    let mut u = UpaFile::open(p).unwrap(); let mut out = Vec::new();
    u.decode(sel, 4, false, &mut |_, chs| { interleave(chs, &mut out); Ok(()) }).unwrap(); out
}
fn sels(nch: i32) -> Vec<(String, Vec<i32>)> {
    vec![("all".into(), (0..nch).collect()), ("root".into(), vec![-1]), ("subset 3,1".into(), vec![3, 1]), ("root+4".into(), vec![-1, 4]), ("ch0".into(), vec![0])]
        .into_iter().filter(|(_, v)| v.iter().all(|&c| c < nch)).collect() // stereo / mono samples have no ch3 / ch4
}
fn check_file(p: &str) {
    let bytes = std::fs::read(p).unwrap(); let fsize = bytes.len() as u64;
    let info = UpaFile::open(p).unwrap(); let hdr = info.hdr.clone();
    let hl = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as u64;
    let mut mem = Box::new(Mem { b: bytes.clone(), read: 0, calls: 0 });
    let io = UpaIO { opaque: &mut *mem as *mut Mem as *mut c_void, size: fsize, read_at: Some(mem_read), path: std::ptr::null() };
    let r = unsafe { upa_open_io(&io) }; assert!(!r.is_null());
    assert_eq!(mem.read, hl + hdr.index_len() as u64, "open reads exactly header + index");
    assert_eq!(unsafe { upa_bytes_read(r) }, mem.read);
    let nseg = unsafe { upa_segment_count(r) }; assert_eq!(nseg, hdr.nseg); assert_eq!(unsafe { upa_segment_samples(r) } as u64, hdr.seg_samples());
    let bps = hdr.bytes_per_sample();
    let dec = unsafe { upa_dec_open(bytes.as_ptr(), hl as usize) }; assert!(!dec.is_null()); let mut corrupt_rejected = 0usize;
    for (name, ch) in sels(hdr.channels as i32) {
        let sel: Vec<Sel> = ch.iter().map(|&c| if c < 0 { Sel::Root } else { Sel::Ch(c as u16) }).collect();
        let refb = reference(p, &sel); let nout: usize = sel.iter().map(|s| if *s == Sel::Root { 2 } else { 1 }).sum();
        let need = info.needed_branches(&sel).unwrap();
        let cap = hdr.seg_samples() as usize * nout * bps; let mut buf = vec![0u8; cap];
        let mut total = 0usize;
        for s in (0..nseg).rev() {  // reverse: segments are independently seekable
            let before = mem.read; let mut got = 0u64;
            assert_eq!(unsafe { upa_decode_segment(r, s, ch.as_ptr(), ch.len() as u32, buf.as_mut_ptr(), cap, &mut got) }, 0, "{} {} seg {}", p, name, s);
            let want: u64 = (0..need.len()).filter(|&b| need[b]).map(|b| info.index[s as usize].1[b].0 as u64).sum();
            assert_eq!(mem.read - before, want, "{} {} seg {}: reads only the needed branch bytes of that segment", p, name, s);
            let off = s as usize * hdr.seg_samples() as usize * nout * bps; let n = got as usize * nout * bps;
            assert_eq!(&buf[..n], &refb[off..off + n], "{} {} seg {} bit-exact", p, name, s); total += n;
            // UPK1 packet built exactly like libavformat/upadec.c, decoded by upa_dec_decode
            let (soff, ent) = &info.index[s as usize]; let mut pk = vec![1u8, 0]; pk.extend((ch.len() as u16).to_le_bytes()); pk.extend(s.to_le_bytes()); pk.extend((got as u32).to_le_bytes());
            for &c in &ch { pk.extend((c as i16).to_le_bytes()); } pk.extend((need.iter().filter(|&&x| x).count() as u16).to_le_bytes());
            let mut o = *soff; for b in 0..need.len() { let l = ent[b].0 as u64; if need[b] { pk.extend((b as u16).to_le_bytes()); pk.extend((l as u32).to_le_bytes()); pk.extend(ent[b].1.to_le_bytes()); pk.extend(&bytes[o as usize..(o + l) as usize]); } o += l; }
            let (mut ps, mut pc) = (0u32, 0u32);
            assert_eq!(unsafe { upa_dec_packet_info(dec, pk.as_ptr(), pk.len(), &mut ps, &mut pc) }, 0); assert_eq!((ps as u64, pc as usize), (got, nout));
            let mut w = vec![0u32; got as usize * nout];
            assert_eq!(unsafe { upa_dec_decode(dec, pk.as_ptr(), pk.len(), w.as_mut_ptr() as *mut c_void, w.len() * 4) }, 0, "{} {} packet seg {}", p, name, s);
            for (i, &x) in w.iter().enumerate() { let e = &buf[i * bps..i * bps + bps]; let exp = if bps == 4 { u32::from_le_bytes(e.try_into().unwrap()) } else { (e[0] as u32) << 8 | (e[1] as u32) << 16 | (e[2] as u32) << 24 }; assert_eq!(x, exp, "packet sample {}", i); }
            // corrupt payload -> checksum error, never a crash
            // (the per-segment checksum covers the decoded samples, so a flip that lands in final-byte padding may legitimately
            //  decode to the identical PCM; what must never happen is rc == 0 with different samples)
            if pk.len() > 40 { for k in [pk.len() - 3, pk.len() - pk.len() / 3] { let mut bad = pk.clone(); bad[k] ^= 0x55; let mut w2 = vec![0u32; w.len()];
                let rc = unsafe { upa_dec_decode(dec, bad.as_ptr(), bad.len(), w2.as_mut_ptr() as *mut c_void, w2.len() * 4) };
                if rc != 0 { corrupt_rejected += 1; } else { assert_eq!(w2, w, "corrupt packet decoded without error must still be bit-exact"); } } }
        }
        assert_eq!(total, refb.len(), "{} {} all samples", p, name);
    }
    // errors: undersized buffer, out of range segment, truncated packet
    let all: Vec<i32> = (0..hdr.channels as i32).collect(); let mut tiny = [0u8; 4]; let mut got = 0u64;
    assert_ne!(unsafe { upa_decode_segment(r, 0, all.as_ptr(), all.len() as u32, tiny.as_mut_ptr(), 4, &mut got) }, 0);
    assert_ne!(unsafe { upa_decode_segment(r, nseg, all.as_ptr(), all.len() as u32, tiny.as_mut_ptr(), 4, &mut got) }, 0);
    assert_ne!(unsafe { upa_dec_packet_info(dec, [1u8, 0, 1].as_ptr(), 3, &mut 0, &mut 0) }, 0);
    assert!(corrupt_rejected > 0, "{}: corrupted packets must be rejected by the checksum", p);
    unsafe { upa_dec_close(dec); upa_close(r); }
    eprintln!("{}: {} bytes, open read {} B, all segments/selections bit-exact (segment + packet)", p, fsize, hl + hdr.index_len() as u64);
}
#[test]
fn streaming_abi_int24_mode8_downmix_and_pair() {
    let (nch, n) = (6usize, 48000 * 3 + 1234); let data = signal(nch, n, false); let w = tmp("s_i24.wav"); write_wav(&w, nch as u16, 48000, false, &data);
    for (name, root) in [("dm", RootMode::Downmix), ("pair", RootMode::Pair(0, 1))] {
        let p = tmp(&format!("s_i24_{}.upa", name)); let mut o = EncodeOptions::default(); o.root = root; encode_file(&w, &p, &o).unwrap();
        let pr = UpaFile::open(&p).unwrap().hdr.profile; assert!(pr == PROFILE_V2 || (name == "dm" && pr == PROFILE_V24), "profile {}", pr); check_file(&p);
    }
}
#[test]
fn streaming_abi_float32_mode9() {
    let (nch, n) = (5usize, 48000 * 2 + 999); let data = signal(nch, n, true); let w = tmp("s_f32.wav"); write_wav(&w, nch as u16, 48000, true, &data);
    let p = tmp("s_f32.upa"); encode_file(&w, &p, &EncodeOptions::default()).unwrap(); check_file(&p);
}
#[test]
fn streaming_abi_bundled_samples() {
    let d = concat!(env!("CARGO_MANIFEST_DIR"), "/docs/samples");
    let mut n = 0; if let Ok(rd) = std::fs::read_dir(d) { for e in rd.flatten() { let p = e.path(); if p.extension().map_or(false, |x| x == "upa") { check_file(p.to_str().unwrap()); n += 1; } } }
    eprintln!("checked {} bundled samples", n);
}
#[test]
fn streaming_abi_io_errors_are_clean() {
    unsafe extern "C" fn fail(_: *mut c_void, _: u64, _: *mut c_void, _: usize) -> i32 { 1 }
    let io = UpaIO { opaque: std::ptr::null_mut(), size: 1000, read_at: Some(fail), path: std::ptr::null() };
    assert!(unsafe { upa_open_io(&io) }.is_null());
    let io = UpaIO { opaque: std::ptr::null_mut(), size: 0, read_at: None, path: std::ptr::null() };
    assert!(unsafe { upa_open_io(&io) }.is_null()); assert!(unsafe { upa_open_io(std::ptr::null()) }.is_null());
    assert!(unsafe { upa_dec_open(b"nope".as_ptr(), 4) }.is_null());
}
