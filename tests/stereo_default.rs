//! v1.2.1: 2-channel input defaults to the pair:0,1 Level 1 root (RootMode::Auto). Mono and >2-channel input keep the
//! downmix root; explicit overrides still work; stereo pair files decode bit-exact through every decoder path.
use std::io::Write;
use underpressure::*;
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
fn tmp(n: &str) -> String { let d = std::env::temp_dir().join("upa_tests_stereo"); std::fs::create_dir_all(&d).unwrap(); d.join(n).to_string_lossy().into_owned() }
fn write_wav(path: &str, nch: u16, sr: u32, float: bool, data: &[Vec<u32>]) {
    let n = data[0].len() as u64; let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    wav::write_header(&mut f, nch, sr, float, if float { 32 } else { 24 }, n).unwrap();
    for t in 0..n as usize { for c in 0..nch as usize { let v = data[c][t]; if float { f.write_all(&v.to_le_bytes()).unwrap(); } else { f.write_all(&v.to_le_bytes()[0..3]).unwrap(); } } }
}
/// Correlated stereo music-like signal. shift = 8 gives 16-bit content zero-padded to 24 bits.
fn stereo(n: usize, float: bool, shift: u32) -> Vec<Vec<u32>> {
    let mut r = Rng(4242);
    let base: Vec<f64> = (0..n).map(|t| (t as f64 * 0.011).sin() * 0.4 + (t as f64 * 0.0031).sin() * 0.25 + ((r.next() % 2001) as f64 - 1000.0) * 2e-5).collect();
    (0..2).map(|c| (0..n).map(|t| { let s = base[t] * if c == 0 { 1.0 } else { 0.8 } + ((r.next() % 201) as f64 - 100.0) * 1e-5;
        if float { (s as f32).to_bits() } else { let q = ((s * 8_000_000.0) as i32 >> shift) << shift; (q as u32) & 0xffffff } }).collect()).collect()
}
fn decode_all(p: &str, sel: &[Sel]) -> Vec<Vec<u32>> {
    let mut u = UpaFile::open(p).unwrap(); let mut out: Vec<Vec<u32>> = vec![];
    u.decode(sel, 4, false, &mut |_, chs| { if out.is_empty() { out = chs.iter().map(|_| vec![]).collect(); }
        for (k, c) in chs.iter().enumerate() { match c { Chan::I(v) => out[k].extend(v.iter().map(|&x| (x as i32 as u32) & 0xffffff)), Chan::F(v) => out[k].extend(v) } } Ok(()) }).unwrap();
    out
}
fn level2_count(h: &Header) -> usize { h.branches.iter().filter(|b| b.kind == BR_CHANNEL).count() }

#[test]
fn root_mode_resolve_and_parse() {
    assert_eq!(EncodeOptions::default().root, RootMode::Auto);
    assert_eq!(RootMode::Auto.resolve(2), RootMode::Pair(0, 1));
    assert_eq!(RootMode::Auto.resolve(1), RootMode::Downmix);
    assert_eq!(RootMode::Auto.resolve(6), RootMode::Pair(0, 1)); assert_eq!(RootMode::Auto.resolve(9), RootMode::Downmix);
    assert_eq!(RootMode::Downmix.resolve(2), RootMode::Downmix);
    assert_eq!(RootMode::Pair(1, 0).resolve(2), RootMode::Pair(1, 0));
    assert_eq!(RootMode::parse("auto"), Some(RootMode::Auto));
    assert_eq!(RootMode::parse("downmix"), Some(RootMode::Downmix));
    assert_eq!(RootMode::parse("pair:2,3"), Some(RootMode::Pair(2, 3)));
    assert_eq!(RootMode::parse("pair:2"), None);
    assert_eq!(RootMode::parse("pair:x,1"), None);
}

#[test]
fn stereo_defaults_to_pair_root_bitexact_16_24_float() {
    let n = 48000 * 3 + 333;
    for (name, float, shift) in [("i24", false, 0u32), ("i16in24", false, 8), ("f32", true, 0)] {
        let data = stereo(n, float, shift); let w = tmp(&format!("st_{}.wav", name)); write_wav(&w, 2, 48000, float, &data);
        let p = tmp(&format!("st_{}.upa", name));
        let st = encode_file(&w, &p, &EncodeOptions::default()).unwrap();
        let u = UpaFile::open(&p).unwrap();
        assert_eq!(u.hdr.root_mode, ROOT_PAIR, "{}: stereo default must be pair root", name);
        assert_eq!((u.hdr.root_a, u.hdr.root_b), (0, 1), "{}", name);
        assert_eq!(level2_count(&u.hdr), 0, "{}: no redundant Level 2 branches", name);
        assert_eq!(u.hdr.branches.len(), 1, "{}", name);
        let pct = st.bytes as f64 / st.pcm_bytes as f64;
        assert!(pct < 0.85, "{}: stereo default is {:.1}% of PCM", name, pct * 100.0);
        // explicit downmix (pre-1.2.1 default) stores root + 2 Level 2 branches and is larger
        let pd = tmp(&format!("st_{}_dm.upa", name)); let mut od = EncodeOptions::default(); od.root = RootMode::Downmix;
        let sd = encode_file(&w, &pd, &od).unwrap();
        assert_eq!(level2_count(&UpaFile::open(&pd).unwrap().hdr), 2);
        assert!(st.bytes < sd.bytes, "{}: pair default {} must beat downmix {}", name, st.bytes, sd.bytes);
        // bit-exact via channels, via the root, and via the segment-range (streaming / seek) path
        assert_eq!(decode_all(&p, &[Sel::Ch(0), Sel::Ch(1)]), data, "{} all", name);
        assert_eq!(decode_all(&p, &[Sel::Root]), data, "{} root", name);
        assert_eq!(decode_all(&p, &[Sel::Ch(1)])[0], data[1], "{} ch1", name);
        assert_eq!(decode_all(&pd, &[Sel::Ch(0), Sel::Ch(1)]), data, "{} downmix all", name);
        let mut u = UpaFile::open(&p).unwrap(); let seg = u.hdr.seg_samples() as usize; let mut got: Vec<Vec<u32>> = vec![vec![], vec![]];
        u.decode_range(&[Sel::Ch(0), Sel::Ch(1)], 2, false, 1, 3, &mut |_, chs| { for (k, c) in chs.iter().enumerate() { match c { Chan::I(v) => got[k].extend(v.iter().map(|&x| (x as i32 as u32) & 0xffffff)), Chan::F(v) => got[k].extend(v) } } Ok(()) }).unwrap();
        for c in 0..2 { assert_eq!(&got[c][..], &data[c][seg..(3 * seg).min(n)], "{} seek range ch{}", name, c); }
    }
}

#[test]
fn mono_and_multichannel_keep_downmix_and_overrides_work() {
    let mut r = Rng(9);
    let mk = |nch: usize, r: &mut Rng| -> Vec<Vec<u32>> { (0..nch).map(|c| (0..30000).map(|t| ((((t as f64 * 0.01 * (c + 1) as f64).sin() * 2e6) as i32 + (r.next() % 64) as i32) as u32) & 0xffffff).collect()).collect() };
    for nch in [1usize, 6] {
        let data = mk(nch, &mut r); let w = tmp(&format!("mc{}.wav", nch)); write_wav(&w, nch as u16, 48000, false, &data);
        let p = tmp(&format!("mc{}.upa", nch)); encode_file(&w, &p, &EncodeOptions::default()).unwrap();
        let u = UpaFile::open(&p).unwrap();
        if nch == 1 { assert_eq!(u.hdr.root_mode, ROOT_MONO, "mono uses the v1.2 mono root"); assert_eq!(level2_count(&u.hdr), 0); }
        else { assert_eq!(u.hdr.root_mode, ROOT_PAIR, "{} ch uses the front-pair root", nch); assert_eq!(level2_count(&u.hdr), nch - 2); }
        assert_eq!(decode_all(&p, &(0..nch as u16).map(Sel::Ch).collect::<Vec<_>>()), data);
    }
    let data = mk(2, &mut r); let w = tmp("ovr.wav"); write_wav(&w, 2, 44100, false, &data);
    let p = tmp("ovr.upa"); let mut o = EncodeOptions::default(); o.root = RootMode::Pair(1, 0); encode_file(&w, &p, &o).unwrap();
    let u = UpaFile::open(&p).unwrap(); assert_eq!((u.hdr.root_a, u.hdr.root_b), (1, 0));
    assert_eq!(decode_all(&p, &[Sel::Ch(0), Sel::Ch(1)]), data);
    let mut o = EncodeOptions::default(); o.root = RootMode::Pair(0, 0); assert!(encode_file(&w, &tmp("bad.upa"), &o).is_err());
}

#[test]
fn c_abi_root_arguments() {
    use std::ffi::CString;
    let data = stereo(20000, false, 0); let w = tmp("cabi.wav"); write_wav(&w, 2, 48000, false, &data);
    let wc = CString::new(w.clone()).unwrap();
    for (ra, rb, mode, l2) in [(-1, -1, ROOT_PAIR, 0usize), (-2, -2, ROOT_DOWNMIX, 2), (1, 0, ROOT_PAIR, 0)] {
        let p = tmp(&format!("cabi_{}_{}.upa", ra, rb)); let pc = CString::new(p.clone()).unwrap();
        let rc = unsafe { ffi::upa_encode_file_level(wc.as_ptr(), pc.as_ptr(), std::ptr::null(), 1, ra, rb) }; assert_eq!(rc, 0);
        let u = UpaFile::open(&p).unwrap(); assert_eq!(u.hdr.root_mode, mode); assert_eq!(level2_count(&u.hdr), l2);
        assert_eq!(decode_all(&p, &[Sel::Ch(0), Sel::Ch(1)]), data);
    }
}
