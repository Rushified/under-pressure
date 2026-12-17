//! v1.2: native 16-bit PCM, wasted-LSB shift (frame mode 10) and the mono root.
use underpressure::*;
fn tmp(n: &str) -> String { let d = std::env::temp_dir().join("upa_v12_tests"); std::fs::create_dir_all(&d).unwrap(); d.join(n).to_string_lossy().into_owned() }
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
/// Interleaved integer WAV (16 or 24 bit, PCM tag 1).
fn write_wav(p: &str, nch: usize, sr: u32, bits: u16, ch: &[Vec<i64>]) -> Vec<u8> {
    let n = ch[0].len(); let bps = bits as usize / 8; let mut d = Vec::with_capacity(n * nch * bps);
    for t in 0..n { for c in 0..nch { d.extend_from_slice(&(ch[c][t] as i32).to_le_bytes()[..bps]); } }
    let mut w = Vec::new(); w.extend(b"RIFF"); w.extend(((36 + d.len()) as u32).to_le_bytes()); w.extend(b"WAVEfmt "); w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes()); w.extend((nch as u16).to_le_bytes()); w.extend(sr.to_le_bytes()); w.extend((sr * (nch * bps) as u32).to_le_bytes());
    w.extend(((nch * bps) as u16).to_le_bytes()); w.extend(bits.to_le_bytes()); w.extend(b"data"); w.extend((d.len() as u32).to_le_bytes()); w.extend(&d);
    std::fs::write(p, &w).unwrap(); d
}
fn music(nch: usize, n: usize, amp: f64, seed: u64) -> Vec<Vec<i64>> {
    let mut r = Rng(seed);
    (0..nch).map(|c| (0..n).map(|t| { let x = (t as f64 * 0.013 * (c + 1) as f64).sin() * amp + (t as f64 * 0.0021).sin() * amp * 0.3 + (r.next() % 64) as f64 - 32.0; x.round() as i64 }).collect()).collect()
}
fn decode_all(p: &str, sel: &[Sel]) -> Vec<Vec<i64>> {
    let mut u = UpaFile::open(p).unwrap(); let mut out: Vec<Vec<i64>> = vec![vec![]; sel.iter().map(|s| if *s == Sel::Root { 2 } else { 1 }).sum()];
    u.decode(sel, 4, false, &mut |_, chs| { for (i, c) in chs.iter().enumerate() { if let Chan::I(v) = c { out[i].extend_from_slice(v); } } Ok(()) }).unwrap(); out
}
fn wav_data(p: &str) -> Vec<u8> { let b = std::fs::read(p).unwrap(); let i = b.windows(4).position(|w| w == b"data").unwrap(); b[i + 8..].to_vec() }

#[test]
fn native_16bit_roundtrip_preserves_format() {
    for nch in [1usize, 2, 6] { for lvl in Level::ALL {
        let ch: Vec<Vec<i64>> = music(nch, 70000, 9000.0, 3 + nch as u64).into_iter().map(|v| v.into_iter().map(|x| x.clamp(-32768, 32767)).collect()).collect();
        let w = tmp(&format!("n16_{}.wav", nch)); let pcm = write_wav(&w, nch, 44100, 16, &ch);
        let p = tmp(&format!("n16_{}_{}.upa", nch, lvl.name())); encode_file(&w, &p, &EncodeOptions::with_level(lvl)).unwrap();
        let u = UpaFile::open(&p).unwrap(); assert_eq!(u.hdr.format, FMT_INT16); assert_eq!(u.hdr.source_bits(), 16); assert_eq!(u.hdr.profile, PROFILE_V2);
        let o = tmp(&format!("n16_{}_{}.dec.wav", nch, lvl.name())); decode_to_file(&p, &o, &(0..nch as u16).map(Sel::Ch).collect::<Vec<_>>(), false, 4).unwrap();
        assert_eq!(wav_data(&o), pcm, "16-bit WAV bytes round-trip ({} ch, {})", nch, lvl.name());
        let full = decode_all(&p, &(0..nch as u16).map(Sel::Ch).collect::<Vec<_>>());
        for c in 0..nch { assert!(full[c].iter().zip(&ch[c]).all(|(a, b)| *a == b << 8), "24-bit-scale delivery"); }
    } }
}
#[test]
fn padded_16_in_24_shrinks_and_is_exact() {
    let ch16: Vec<Vec<i64>> = music(2, 96000, 9000.0, 11);
    let ch24: Vec<Vec<i64>> = ch16.iter().map(|v| v.iter().map(|x| x << 8).collect()).collect();
    let w = tmp("p24.wav"); write_wav(&w, 2, 48000, 24, &ch24);
    let p = tmp("p24.upa"); let st = encode_file(&w, &p, &EncodeOptions::default()).unwrap();
    assert_eq!(decode_all(&p, &[Sel::Ch(0), Sel::Ch(1)]), ch24);
    // v2.3.1: the stereo root also has its own pre-shift (profile 0x04), so both shifts are disabled for the reference
    frame::WASTED.store(false, std::sync::atomic::Ordering::Relaxed); frame::ROOT_SHIFT.store(false, std::sync::atomic::Ordering::Relaxed);
    let p2 = tmp("p24_noshift.upa"); let st2 = encode_file(&w, &p2, &EncodeOptions::default()).unwrap();
    frame::WASTED.store(true, std::sync::atomic::Ordering::Relaxed); frame::ROOT_SHIFT.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(decode_all(&p2, &[Sel::Ch(0), Sel::Ch(1)]), ch24);
    assert!((st.bytes as f64) < st2.bytes as f64 * 0.8, "wasted-LSB shift must shrink padded audio: {} vs {}", st.bytes, st2.bytes);
    // a 5.1 padded file exercises the shift together with root prediction from the downmix root
    let c6: Vec<Vec<i64>> = music(6, 60000, 7000.0, 5).into_iter().map(|v| v.into_iter().map(|x| x << 8).collect()).collect();
    let w6 = tmp("p24_6.wav"); write_wav(&w6, 6, 48000, 24, &c6); let p6 = tmp("p24_6.upa"); encode_file(&w6, &p6, &EncodeOptions::default()).unwrap();
    assert_eq!(decode_all(&p6, &(0..6).map(Sel::Ch).collect::<Vec<_>>()), c6);
}
#[test]
fn mono_root_has_no_level2_and_decodes_everywhere() {
    for bits in [16u16, 24] {
        let amp = if bits == 16 { 9000.0 } else { 2.0e6 };
        let ch = music(1, 80000, amp, 21); let w = tmp(&format!("mono{}.wav", bits)); write_wav(&w, 1, 44100, bits, &ch);
        let p = tmp(&format!("mono{}.upa", bits)); encode_file(&w, &p, &EncodeOptions::default()).unwrap();
        let u = UpaFile::open(&p).unwrap(); assert_eq!(u.hdr.root_mode, ROOT_MONO); assert_eq!(u.hdr.branches.len(), 1);
        let sc = if bits == 16 { 8 } else { 0 }; let want: Vec<i64> = ch[0].iter().map(|x| x << sc).collect();
        assert_eq!(decode_all(&p, &[Sel::Ch(0)])[0], want);
        let r = decode_all(&p, &[Sel::Root]); assert_eq!(r[0], want); assert_eq!(r[1], want);
        // per-segment (seek) decode
        let mut u = UpaFile::open(&p).unwrap(); let mut got = vec![];
        u.decode_range(&[Sel::Ch(0)], 2, false, 1, 2, &mut |_, c| { if let Chan::I(v) = &c[0] { got.extend_from_slice(v); } Ok(()) }).unwrap();
        let s = u.hdr.seg_samples() as usize; assert_eq!(&got[..], &want[s..(2 * s).min(want.len())]);
        // explicit downmix override still works for mono
        let p2 = tmp(&format!("mono{}_dm.upa", bits)); let mut o = EncodeOptions::default(); o.root = RootMode::Downmix; encode_file(&w, &p2, &o).unwrap();
        assert_eq!(UpaFile::open(&p2).unwrap().hdr.root_mode, ROOT_DOWNMIX); assert_eq!(decode_all(&p2, &[Sel::Ch(0)])[0], want);
        assert!(std::fs::metadata(&p).unwrap().len() < std::fs::metadata(&p2).unwrap().len());
    }
}
