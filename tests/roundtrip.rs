use underpressure::*;
use std::io::Write;
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
fn tmp(n: &str) -> String { let d = std::env::temp_dir().join("upa_tests"); std::fs::create_dir_all(&d).unwrap(); d.join(n).to_string_lossy().into_owned() }
fn write_wav(path: &str, nch: u16, sr: u32, float: bool, data: &[Vec<u32>]) {
    let n = data[0].len() as u64; let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    wav::write_header(&mut f, nch, sr, float, if float { 32 } else { 24 }, n).unwrap();
    for t in 0..n as usize { for c in 0..nch as usize { let v = data[c][t]; if float { f.write_all(&v.to_le_bytes()).unwrap(); } else { f.write_all(&v.to_le_bytes()[0..3]).unwrap(); } } }
}
fn decode_all(p: &str, sel: &[Sel]) -> (Vec<Vec<u32>>, DecodeStats) {
    let mut u = UpaFile::open(p).unwrap(); let mut out: Vec<Vec<u32>> = vec![];
    let st = u.decode(sel, 4, false, &mut |_, chs| { if out.is_empty() { out = chs.iter().map(|_| vec![]).collect(); }
        for (k, c) in chs.iter().enumerate() { match c { Chan::I(v) => out[k].extend(v.iter().map(|&x| (x as i32 as u32) & 0xffffff)), Chan::F(v) => out[k].extend(v) } } Ok(()) }).unwrap();
    (out, st)
}
fn int_signal(nch: usize, n: usize) -> Vec<Vec<u32>> {
    let mut r = Rng(12345);
    (0..nch).map(|c| (0..n).map(|t| {
        if c == 3 || (t > 20000 && t < 40000) { return 0; } // silent channel and silent section
        let s = (t as f64 * 0.01 * (c + 1) as f64).sin() * 3_000_000.0 + ((r.next() % 2001) as f64 - 1000.0);
        let s = if t == 50 { 8388607.0 } else if t == 51 { -8388608.0 } else { s };
        ((s as i32) as u32) & 0xffffff }).collect()).collect()
}
#[test]
fn int24_roundtrip_downmix_pair_and_selective() {
    let (nch, n) = (6usize, 96000 * 2 + 777);
    let data = int_signal(nch, n); let w = tmp("i24.wav"); write_wav(&w, nch as u16, 48000, false, &data);
    for (name, root) in [("dm", RootMode::Downmix), ("pair", RootMode::Pair(0, 1))] {
        let p = tmp(&format!("i24_{}.upa", name)); let mut o = EncodeOptions::default(); o.root = root;
        let st = encode_file(&w, &p, &o).unwrap(); assert!(st.bytes < st.pcm_bytes);
        let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
        let (dec, full) = decode_all(&p, &all); assert_eq!(dec, data, "{} bit-exact", name);
        let (one, part) = decode_all(&p, &[Sel::Ch(2)]); assert_eq!(one[0], data[2]);
        assert!(part.bytes_read < full.bytes_read, "selective read must read fewer bytes");
        let (rt, rst) = decode_all(&p, &[Sel::Root]); assert_eq!(rt.len(), 2); assert!(rst.bytes_read < part.bytes_read || name == "pair");
    }
}
#[test]
fn float32_bitexact_with_special_values() {
    let (nch, n) = (4usize, 30000); let mut r = Rng(99);
    let mut data: Vec<Vec<u32>> = (0..nch).map(|c| (0..n).map(|t| {
        if c == 2 { return 0; }
        let x = ((t as f32) * 0.013).sin() * 0.5 + ((r.next() % 1000) as f32 - 500.0) * 1e-7; if c == 3 { (x * 1e-30).to_bits() } else { x.to_bits() } }).collect()).collect();
    let specials = [0x8000_0000u32, 0x7fc0_0001, 0x7f80_0000, 0xff80_0000, 0x0000_0001, 0x0080_0000, 0x3f80_0000, 0x0, 0x2000_0001, 0x8000_0001];
    for (k, &s) in specials.iter().enumerate() { data[0][1000 + k] = s; data[1][25000 + k] = s; }
    data[1][5000] = 1e-20f32.to_bits(); data[1][5001] = (-1e-25f32).to_bits();
    let w = tmp("f32.wav"); write_wav(&w, nch as u16, 96000, true, &data);
    let p = tmp("f32.upa"); let st = encode_file(&w, &p, &EncodeOptions::default()).unwrap(); assert!(st.bytes < st.pcm_bytes);
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    let (dec, _) = decode_all(&p, &all); assert_eq!(dec, data, "float bits must match exactly");
}
#[test]
fn silent_frames_are_one_byte() {
    let data = vec![vec![0u32; 96000]; 8]; let w = tmp("sil.wav"); write_wav(&w, 8, 96000, false, &data);
    let p = tmp("sil.upa"); let mut o = EncodeOptions::default(); o.root = RootMode::Pair(0, 1);
    let st = encode_file(&w, &p, &o).unwrap();
    // 50 frames x 6 branches x (1 len byte + 1 flag) + root (50 x 5 bytes) + header/index
    assert!(st.bytes < 2000, "silent file is {} bytes", st.bytes);
    let (dec, _) = decode_all(&p, &(0..8).map(Sel::Ch).collect::<Vec<_>>()); assert_eq!(dec, data);
}
#[test]
fn spatial_leaves_roundtrip_exact_json() {
    let mut j = String::from("{\"metadata_frame_rate_hz\":100,\"frames\":250,\"objects\":[");
    for o in 0..3 { if o > 0 { j.push(','); } j.push_str(&format!("{{\"channel\":{},\"cls\":\"x\",\"azimuth_deg\":[", o + 1));
        for t in 0..250 { if t > 0 { j.push(','); } j.push_str(&spatial::fmt_num(-4500 + (t as i64) * 7 * (o + 1), 2, 1)); }
        j.push_str("],\"gain_linear\":["); for t in 0..250 { if t > 0 { j.push(','); } j.push_str(&spatial::fmt_num(100000 - t as i64 * 13, 5, 1)); } j.push_str("]}"); }
    j.push_str("]}");
    let jp = tmp("sp.json"); std::fs::write(&jp, &j).unwrap();
    let data = int_signal(4, 48000 * 3); let w = tmp("sp.wav"); write_wav(&w, 4, 48000, false, &data);
    let p = tmp("sp.upa"); let mut o = EncodeOptions::default(); o.spatial_json = Some(jp); encode_file(&w, &p, &o).unwrap();
    let mut u = UpaFile::open(&p).unwrap(); let st = u.decode(&[Sel::Ch(0)], 2, true, &mut |_, _| Ok(())).unwrap();
    assert_eq!(st.spatial_json.unwrap(), j);
    let mut u2 = UpaFile::open(&p).unwrap(); let st2 = u2.decode(&[Sel::Ch(0)], 2, false, &mut |_, _| Ok(())).unwrap();
    assert!(st2.bytes_read < st.bytes_read, "non-spatial decode skips Level 3 leaves");
}

#[test]
fn v24_spatial_series_longer_than_audio_is_kept() {
    // 3 s of audio at 100 Hz metadata covers 300 frames; 305 values (e.g. a trailing frame at t = end) must round-trip too (lost before 2.4).
    let mut j = String::from("{\"metadata_frame_rate_hz\":100,\"objects\":[{\"channel\":1,\"azimuth\":[");
    for t in 0..305 { if t > 0 { j.push(','); } j.push_str(&spatial::fmt_num(-4500 + t as i64 * 11, 2, 1)); }
    j.push_str("]}]}");
    let jp = tmp("sp_long.json"); std::fs::write(&jp, &j).unwrap();
    let data = int_signal(4, 48000 * 3); let w = tmp("sp_long.wav"); write_wav(&w, 4, 48000, false, &data);
    let p = tmp("sp_long.upa"); let mut o = EncodeOptions::default(); o.spatial_json = Some(jp); encode_file(&w, &p, &o).unwrap();
    let mut u = UpaFile::open(&p).unwrap(); let st = u.decode(&[Sel::Root], 2, true, &mut |_, _| Ok(())).unwrap();
    assert_eq!(st.spatial_json.unwrap(), j);
}

#[test]
fn v24_root_solved_channels_float_and_int() {
    // float: 6 ch with a correlated mix, forced downmix root -> profile 0x05 solve table, full + selective decode bit-exact
    let (nch, n) = (6usize, 48000 * 2 + 321); let mut r = Rng(4242);
    let data: Vec<Vec<u32>> = (0..nch).map(|c| (0..n).map(|t| {
        let x = ((t as f32) * 0.003 * (c + 1) as f32).sin() * 0.3 + ((r.next() % 2000) as f32 - 1000.0) * 2e-6;
        if c == 4 && t == 777 { f32::NAN.to_bits() } else { x.to_bits() } }).collect()).collect();
    let w = tmp("solve_f32.wav"); write_wav(&w, nch as u16, 48000, true, &data);
    let p = tmp("solve_f32.upa"); let mut o = EncodeOptions::default(); o.root = RootMode::Downmix; encode_file(&w, &p, &o).unwrap();
    let h = UpaFile::open(&p).unwrap().hdr; assert_eq!(h.profile, PROFILE_V24); assert!(!h.solve.is_empty());
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    let (dec, _) = decode_all(&p, &all); assert_eq!(dec, data, "solved float channels bit-exact");
    for s in &h.solve { let (one, _) = decode_all(&p, &[Sel::Ch(s.channel)]); assert_eq!(one[0], data[s.channel as usize], "selective solved channel"); }
    // UPA_NO_SOLVE-equivalent check: the file must be smaller than with solving disabled is not asserted (synthetic data)
    // int24
    let di = int_signal(nch, 48000 + 99); let wi = tmp("solve_i24.wav"); write_wav(&wi, nch as u16, 48000, false, &di);
    let pi = tmp("solve_i24.upa"); encode_file(&wi, &pi, &o).unwrap();
    let hi = UpaFile::open(&pi).unwrap().hdr; assert_eq!(hi.profile, PROFILE_V24);
    let (deci, _) = decode_all(&pi, &all); assert_eq!(deci, di, "solved int channels bit-exact");
    // a corrupted solve table must be rejected, never panic
    let mut b = std::fs::read(&pi).unwrap(); let hl = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
    for k in [hl - 1, hl - 5, hl - 4 * nch - 2] { let mut bad = b.clone(); bad[k] ^= 0xff; let _ = UpaFile::from_bytes(bad).map(|mut u| { let _ = u.decode(&all, 2, false, &mut |_, _| Ok(())); }); }
    b.truncate(hl - 3); assert!(UpaFile::from_bytes(b).is_err());
}

#[test]
fn v24_partner_channels_pair_and_downmix_root() {
    // 6 ch int24: independent random walks, ch5 = ch4 + small noise -> partner entry (side 2) ch5 <- ch4; full + selective decode bit-exact,
    // with a pair root and with a downmix root (root-solve entries follow the partner entries).
    let (nch, n) = (6usize, 48000 * 3 + 77); let mut r = Rng(777);
    let mut f: Vec<Vec<f64>> = vec![vec![0.0; n]; nch];
    for c in 0..5 { let mut s = 0.0; for t in 0..n { s = s * 0.995 + ((r.next() % 40001) as f64 - 20000.0); f[c][t] = s; } }
    for t in 0..n { f[5][t] = f[4][t] + ((r.next() % 101) as f64 - 50.0); }
    let data: Vec<Vec<u32>> = f.iter().map(|x| x.iter().map(|&v| (v.clamp(-8388608.0, 8388607.0) as i32 as u32) & 0xffffff).collect()).collect();
    let w = tmp("partner_i24.wav"); write_wav(&w, nch as u16, 48000, false, &data);
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    for (k, root) in [RootMode::Pair(0, 1), RootMode::Downmix].into_iter().enumerate() {
        let p = tmp(&format!("partner_{}.upa", k)); let mut o = EncodeOptions::default(); o.root = root; encode_file(&w, &p, &o).unwrap();
        let h = UpaFile::open(&p).unwrap().hdr; assert_eq!(h.profile, PROFILE_V24);
        assert!(h.solve.iter().any(|s| s.side == 2 && ((s.channel == 5 && s.gq[4] != 0) || (s.channel == 4 && s.gq[5] != 0))), "partner pair 4/5 chosen");
        let (dec, _) = decode_all(&p, &all); assert_eq!(dec, data, "partner file bit-exact");
        for s in &h.solve { let (one, _) = decode_all(&p, &[Sel::Ch(s.channel)]); assert_eq!(one[0], data[s.channel as usize], "selective"); }
    }
}


#[test]
fn v24_ultra_two_partner_entries_bitexact() {
    // 6 ch int24: ch5 = ch3 + ch4 + noise -> ultra picks a two-partner entry (slot L = 1, slot R = 2); full + selective decode bit-exact
    let (nch, n) = (6usize, 48000 * 3 + 5); let mut r = Rng(99);
    let mut f: Vec<Vec<f64>> = vec![vec![0.0; n]; nch];
    for c in 0..5 { let mut s = 0.0; for t in 0..n { s = s * 0.99 + ((r.next() % 40001) as f64 - 20000.0); f[c][t] = s; } }
    for t in 0..n { f[5][t] = f[3][t] + f[4][t] + ((r.next() % 41) as f64 - 20.0); }
    let data: Vec<Vec<u32>> = f.iter().map(|x| x.iter().map(|&v| (v.clamp(-8388608.0, 8388607.0) as i32 as u32) & 0xffffff).collect()).collect();
    let w = tmp("ultra_i24.wav"); write_wav(&w, nch as u16, 48000, false, &data);
    let p = tmp("ultra_i24.upa"); let o = EncodeOptions::with_level(Level::Ultra); encode_file(&w, &p, &o).unwrap();
    let h = UpaFile::open(&p).unwrap().hdr; assert_eq!(h.profile, PROFILE_V24);
    assert!(h.solve.iter().any(|s| s.side == 2 && s.gq.iter().any(|&g| g == 2)), "two-partner entry chosen");
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    let (dec, _) = decode_all(&p, &all); assert_eq!(dec, data, "ultra file bit-exact");
    for s in &h.solve { let (one, _) = decode_all(&p, &[Sel::Ch(s.channel)]); assert_eq!(one[0], data[s.channel as usize], "selective"); }
}


#[test]
fn v24_float_partner_entries_bitexact() {
    // 6 ch float32 with an int24 downmix root: ch5 = ch4 + small noise -> float partner entry (side 2); full + selective decode bit-exact
    let (nch, n) = (6usize, 48000 * 3 + 11); let mut r = Rng(31337);
    let mut f: Vec<Vec<f32>> = vec![vec![0.0; n]; nch];
    for c in 0..5 { let mut s = 0.0f32; for t in 0..n { s = s * 0.995 + ((r.next() % 2001) as f32 - 1000.0) * 2e-5; f[c][t] = s; } }
    for t in 0..n { f[5][t] = f[4][t] + ((r.next() % 201) as f32 - 100.0) * 1e-7; }
    f[2][1234] = f32::NAN; f[5][999] = f32::INFINITY;
    let data: Vec<Vec<u32>> = f.iter().map(|x| x.iter().map(|v| v.to_bits()).collect()).collect();
    let w = tmp("fpartner.wav"); write_wav(&w, nch as u16, 48000, true, &data);
    let p = tmp("fpartner.upa"); let mut o = EncodeOptions::default(); o.root = RootMode::Downmix; encode_file(&w, &p, &o).unwrap();
    let h = UpaFile::open(&p).unwrap().hdr; assert_eq!(h.profile, PROFILE_V24);
    assert!(h.solve.iter().any(|s| s.side == 2), "float partner entry chosen");
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    let (dec, _) = decode_all(&p, &all); assert_eq!(dec, data, "float partner file bit-exact");
    for s in &h.solve { let (one, _) = decode_all(&p, &[Sel::Ch(s.channel)]); assert_eq!(one[0], data[s.channel as usize], "selective"); }
}

