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
    for c in 0..5 { let scale = if c == 4 { 0.25 } else { 1.0 }; let mut s = 0.0f32; for t in 0..n { s = s * 0.995 + ((r.next() % 2001) as f32 - 1000.0) * 2e-5 * scale; f[c][t] = s; } }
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


#[test]
fn v24_adm_bwf_descriptors_and_selective_decode() {
    use underpressure::wav::{AdmChunks, read_adm_chunks, write_header_adm, write_trailing_adm};
    // 6 ch int24 ADM BWF with bext + chna + axml; ch5 = ch4 + tiny noise so ch5 is partner-predicted (side 2) from ch4.
    let (nch, n) = (6usize, 48000 * 3 + 7);
    let mut r = Rng(9001);
    let mut data: Vec<Vec<u32>> = vec![vec![0; n]; nch];
    let mut s = [0i64; 5];
    for t in 0..n {
        for c in 0..5 { s[c] = (s[c] * 255 / 256 + (r.next() % 4001) as i64 - 2000).clamp(-4_000_000, 4_000_000); data[c][t] = (s[c] as i32 as u32) & 0xffffff; }
        let v5 = (s[4] + (r.next() % 33) as i64 - 16).clamp(-4_000_000, 4_000_000);
        data[5][t] = (v5 as i32 as u32) & 0xffffff;
    }
    // Build ITU-R BS.2076 binary chna (4-byte header + 6 * 40-byte entries)
    let mut chna = Vec::new();
    chna.extend(6u16.to_le_bytes()); chna.extend(6u16.to_le_bytes());
    let uids = ["ATU_00000001", "ATU_00000002", "ATU_00000003", "ATU_00000004", "ATU_00000005", "ATU_00000006"];
    let tfs  = ["AT_00010001_01", "AT_00010002_01", "AT_00031001_01", "AT_00031002_01", "AT_00031003_01", "AT_00031004_01"];
    let pfs  = ["AP_00010001", "AP_00010001", "AP_00031001", "AP_00031001", "AP_00031002", "AP_00031002"];
    for i in 0..6 {
        chna.extend(((i + 1) as u16).to_le_bytes());
        let mut u = [0u8; 12]; u[..uids[i].len()].copy_from_slice(uids[i].as_bytes()); chna.extend(u);
        let mut tf = [0u8; 14]; tf[..tfs[i].len()].copy_from_slice(tfs[i].as_bytes()); chna.extend(tf);
        let mut pf = [0u8; 11]; pf[..pfs[i].len()].copy_from_slice(pfs[i].as_bytes()); chna.extend(pf);
        chna.push(0);
    }
    let axml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ebuCoreMain><coreMetadata><format><audioFormatExtended>
  <audioContent audioContentID="ACO_1001" audioContentName="Orchestra">
    <audioObjectIDRef>AO_1001</audioObjectIDRef>
    <audioObjectIDRef>AO_1002</audioObjectIDRef>
  </audioContent>
  <audioContent audioContentID="ACO_1002" audioContentName="Lead">
    <audioObjectIDRef>AO_1003</audioObjectIDRef>
  </audioContent>
  <audioObject audioObjectID="AO_1001" audioObjectName="Bed">
    <audioPackFormatIDRef>AP_00010001</audioPackFormatIDRef>
    <audioTrackUIDRef>ATU_00000001</audioTrackUIDRef>
    <audioTrackUIDRef>ATU_00000002</audioTrackUIDRef>
  </audioObject>
  <audioObject audioObjectID="AO_1002" audioObjectName="Strings">
    <audioPackFormatIDRef>AP_00031001</audioPackFormatIDRef>
    <audioTrackUIDRef>ATU_00000003</audioTrackUIDRef>
    <audioTrackUIDRef>ATU_00000004</audioTrackUIDRef>
  </audioObject>
  <audioObject audioObjectID="AO_1003" audioObjectName="Vocals">
    <audioPackFormatIDRef>AP_00031002</audioPackFormatIDRef>
    <audioTrackUIDRef>ATU_00000005</audioTrackUIDRef>
    <audioTrackUIDRef>ATU_00000006</audioTrackUIDRef>
  </audioObject>
  <audioChannelFormat audioChannelFormatID="AC_00010001" audioChannelFormatName="Room_L" typeLabel="0001" typeDefinition="DirectSpeakers"/>
  <audioChannelFormat audioChannelFormatID="AC_00010002" audioChannelFormatName="Room_R" typeLabel="0001" typeDefinition="DirectSpeakers"/>
  <audioChannelFormat audioChannelFormatID="AC_00031001" audioChannelFormatName="Violins_I" typeLabel="0003" typeDefinition="Objects"/>
  <audioChannelFormat audioChannelFormatID="AC_00031002" audioChannelFormatName="Violins_II" typeLabel="0003" typeDefinition="Objects"/>
  <audioChannelFormat audioChannelFormatID="AC_00031003" audioChannelFormatName="VoxMain" typeLabel="0003" typeDefinition="Objects"/>
  <audioChannelFormat audioChannelFormatID="AC_00031004" audioChannelFormatName="VoxDouble" typeLabel="0003" typeDefinition="Objects"/>
</audioFormatExtended></format></coreMetadata></ebuCoreMain>"#.to_vec();
    let bext = b"UPA_ADM_BEXT_TEST_PAYLOAD_ODD".to_vec(); // odd length tests RIFF pad byte
    let orig_adm = AdmChunks { bext: Some(bext), chna: Some(chna), axml: Some(axml) };

    let w_in = tmp("adm_in.wav");
    {
        let mut f = std::fs::File::create(&w_in).unwrap();
        write_header_adm(&mut f, nch as u16, 48000, false, 24, n as u64, &orig_adm).unwrap();
        let mut pcm = Vec::with_capacity(n * nch * 3);
        for t in 0..n { for c in 0..nch { let b = (data[c][t] as i32).to_le_bytes(); pcm.extend_from_slice(&b[..3]); } }
        std::io::Write::write_all(&mut f, &pcm).unwrap();
        write_trailing_adm(&mut f, nch as u16, 24, n as u64, &orig_adm).unwrap();
    }
    assert_eq!(read_adm_chunks(&w_in).unwrap(), orig_adm, "input ADM WAV chunks");

    let p = tmp("adm_out.upa");
    let mut o = EncodeOptions::default(); o.root = RootMode::Pair(0, 1);
    encode_file(&w_in, &p, &o).unwrap();

    let mut u = UpaFile::open(&p).unwrap();
    assert!(u.hdr.solve.iter().any(|s| s.side == 2 && (s.channel == 5 || s.channel == 4)), "partner entry chosen on ch4/ch5");
    assert_eq!(u.adm_chunks().unwrap(), orig_adm, "ADM chunks preserved in UPA");
    let descs = u.channel_descriptors().unwrap();
    assert_eq!(descs.len(), 6);
    assert_eq!(descs[0].name, "Room_L"); assert_eq!(descs[0].role, "bed"); assert_eq!(descs[0].group, "Orchestra/Bed");
    assert_eq!(descs[2].name, "Violins_I"); assert_eq!(descs[2].role, "object"); assert_eq!(descs[2].group, "Orchestra/Strings");
    assert_eq!(descs[5].name, "VoxDouble"); assert_eq!(descs[5].role, "object"); assert_eq!(descs[5].group, "Lead/Vocals");

    // Full decode to WAV preserves ADM chunks byte-for-byte + bit-exact PCM
    let w_dec = tmp("adm_dec.wav");
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    decode_to_file(&p, &w_dec, &all, false, 2).unwrap();
    assert_eq!(read_adm_chunks(&w_dec).unwrap(), orig_adm, "decoded ADM WAV chunks byte-exact");
    let mut rdr = underpressure::wav::PcmReader::open(&w_dec).unwrap();
    if let underpressure::wav::Seg::I(dec_pcm) = rdr.read_seg(0, n, 2).unwrap() {
        for c in 0..nch { let got: Vec<u32> = dec_pcm[c].iter().map(|&v| (v as i32 as u32) & 0xffffff).collect(); assert_eq!(got, data[c], "full PCM ch {}", c); }
    } else { panic!("expected int PCM"); }

    // Selective decode by channel name (partner-predicted channel VoxDouble = ch5!)
    let sel_vox = u.resolve_channels("name:VoxDouble").unwrap();
    assert_eq!(sel_vox, vec![Sel::Ch(5)]);
    assert_eq!(u.resolve_channels("VoxDouble").unwrap(), vec![Sel::Ch(5)]);
    let (dec_vox, _) = decode_all(&p, &sel_vox);
    assert_eq!(dec_vox[0], data[5], "selective decode by name (partner target) bit-exact");

    // Selective decode by hierarchical group prefix ("Orchestra/Strings" -> ch2, ch3; "Orchestra" -> ch0..ch3)
    let sel_str = u.resolve_channels("Orchestra/Strings").unwrap();
    assert_eq!(sel_str, vec![Sel::Ch(2), Sel::Ch(3)]);
    let (dec_str, _) = decode_all(&p, &sel_str);
    assert_eq!(dec_str[0], data[2]); assert_eq!(dec_str[1], data[3]);
    assert_eq!(u.resolve_channels("Orchestra").unwrap(), vec![Sel::Ch(0), Sel::Ch(1), Sel::Ch(2), Sel::Ch(3)]);
    assert_eq!(u.resolve_channels("bed").unwrap(), vec![Sel::Ch(0), Sel::Ch(1)]);
}



#[test]
fn v24_joint_2x2_solve_bitexact() {
    // 6 ch int24 and 6 ch float32 with static pan(+-30 deg) downmix root (no channel has zero gain on either side).
    // Without side=3 only 1 channel could be solved; with side=3 (joint 2x2 solve) two channels are solved.
    let (nch, n) = (6usize, 48000 * 2 + 13);
    let mut r = Rng(424242);
    let mut idata: Vec<Vec<u32>> = vec![vec![0; n]; nch];
    let mut st = [0i64; 6];
    for t in 0..n {
        for c in 0..nch {
            st[c] = (st[c] * 255 / 256 + (r.next() % 8001) as i64 - 4000).clamp(-4_000_000, 4_000_000);
            idata[c][t] = (st[c] as i32 as u32) & 0xffffff;
        }
    }
    let wi = tmp("solve22_int.wav"); write_wav(&wi, nch as u16, 48000, false, &idata);
    let pi = tmp("solve22_int.upa"); let mut o = EncodeOptions::default(); o.root = RootMode::Downmix; encode_file(&wi, &pi, &o).unwrap();
    let hi = UpaFile::open(&pi).unwrap().hdr; assert_eq!(hi.profile, PROFILE_V24);
    assert!(hi.solve.iter().any(|s| s.side == 3), "int24 joint 2x2 solve entry (side 3) chosen");
    assert_eq!(hi.solve.iter().filter(|s| s.side != 2).count(), 2, "two root-solved channels");
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    let (dec_i, _) = decode_all(&pi, &all); assert_eq!(dec_i, idata, "int24 side=3 full decode bit-exact");
    for s in &hi.solve { let (one, _) = decode_all(&pi, &[Sel::Ch(s.channel)]); assert_eq!(one[0], idata[s.channel as usize], "int24 side=3 selective"); }

    let mut fdata: Vec<Vec<u32>> = vec![vec![0; n]; nch];
    let mut sf = [0.0f32; 6];
    for t in 0..n {
        for c in 0..nch {
            sf[c] = sf[c] * 0.995 + ((r.next() % 2001) as f32 - 1000.0) * 3e-5;
            fdata[c][t] = sf[c].to_bits();
        }
    }
    fdata[1][777] = f32::NAN.to_bits(); fdata[4][888] = f32::NEG_INFINITY.to_bits();
    let wf = tmp("solve22_f32.wav"); write_wav(&wf, nch as u16, 48000, true, &fdata);
    let pf = tmp("solve22_f32.upa"); encode_file(&wf, &pf, &o).unwrap();
    let hf = UpaFile::open(&pf).unwrap().hdr; assert_eq!(hf.profile, PROFILE_V24);
    assert!(hf.solve.iter().any(|s| s.side == 3), "float32 joint 2x2 solve entry (side 3) chosen");
    assert_eq!(hf.solve.iter().filter(|s| s.side != 2).count(), 2, "two float32 root-solved channels");
    let (dec_f, _) = decode_all(&pf, &all); assert_eq!(dec_f, fdata, "float32 side=3 full decode bit-exact");
    for s in &hf.solve { let (one, _) = decode_all(&pf, &[Sel::Ch(s.channel)]); assert_eq!(one[0], fdata[s.channel as usize], "float32 side=3 selective"); }
}

#[test]
fn v24_adm_keyframes_into_spatial_series_bitexact() {
    use underpressure::wav::{AdmChunks, read_adm_chunks};
    use underpressure::adm::{parse_adm_keyframes, merge_adm_keyframes_into_spatial_json, parse_adm_time};
    // Verify ADM timecode parsing (decimal and fractional S notation)
    assert!((parse_adm_time("00:00:01.50000").unwrap() - 1.5).abs() < 1e-9);
    assert!((parse_adm_time("00:01:02.24000S48000").unwrap() - 62.5).abs() < 1e-9);

    // Build a 4-channel 24-bit ADM BWF where ch2 has spherical keyframes and ch3 has Cartesian keyframes + dB gain
    let n = 48000usize; // 1.0 s
    let nch = 4usize;
    let mut data: Vec<Vec<u32>> = vec![vec![0; n]; nch];
    let mut r = Rng(0xAD4F_1234);
    let mut st = [0i64; 4];
    for t in 0..n {
        for c in 0..nch {
            st[c] = (st[c] * 255 / 256 + (r.next() % 4001) as i64 - 2000).clamp(-3_000_000, 3_000_000);
            data[c][t] = (st[c] as i32 as u32) & 0xffffff;
        }
    }
    let axml = br#"<?xml version="1.0" encoding="UTF-8"?>
<ebuCoreMain xmlns="urn:ebu:metadata-schema:ebuCore">
  <coreMetadata><format><audioFormatExtended>
    <audioContent audioContentID="ACO_1001" audioContentName="Bed">
      <audioObjectIDRef>AO_1001</audioObjectIDRef>
    </audioContent>
    <audioContent audioContentID="ACO_1002" audioContentName="Objects">
      <audioObjectIDRef>AO_1002</audioObjectIDRef>
    </audioContent>
    <audioObject audioObjectID="AO_1001" audioObjectName="MainBed">
      <audioTrackUIDRef>ATU_00000001</audioTrackUIDRef>
      <audioTrackUIDRef>ATU_00000002</audioTrackUIDRef>
    </audioObject>
    <audioObject audioObjectID="AO_1002" audioObjectName="MovingVox">
      <audioTrackUIDRef>ATU_00000003</audioTrackUIDRef>
      <audioTrackUIDRef>ATU_00000004</audioTrackUIDRef>
    </audioObject>
    <audioChannelFormat audioChannelFormatID="AC_00010001" audioChannelFormatName="L" typeDefinition="DirectSpeakers"/>
    <audioChannelFormat audioChannelFormatID="AC_00010002" audioChannelFormatName="R" typeDefinition="DirectSpeakers"/>
    <audioChannelFormat audioChannelFormatID="AC_00030001" audioChannelFormatName="Vox1" typeDefinition="Objects">
      <audioBlockFormat audioBlockFormatID="AB_00030001_00000001" rtime="00:00:00.00000" duration="00:00:00.50000">
        <position coordinate="azimuth">-30.0</position>
        <position coordinate="elevation">10.0</position>
        <position coordinate="distance">1.0</position>
        <gain gainUnit="linear">0.8</gain>
      </audioBlockFormat>
      <audioBlockFormat audioBlockFormatID="AB_00030001_00000002" rtime="00:00:00.50000" duration="00:00:00.50000">
        <position coordinate="azimuth">45.0</position>
        <position coordinate="elevation">20.0</position>
        <position coordinate="distance">1.0</position>
        <gain gainUnit="linear">1.0</gain>
      </audioBlockFormat>
    </audioChannelFormat>
    <audioChannelFormat audioChannelFormatID="AC_00030002" audioChannelFormatName="Vox2" typeDefinition="Objects">
      <audioBlockFormat audioBlockFormatID="AB_00030002_00000001" rtime="00:00:00.00000" duration="00:00:00.50000">
        <position coordinate="X">-1.0</position>
        <position coordinate="Y">1.0</position>
        <position coordinate="Z">0.0</position>
        <gain gainUnit="dB">-6.0</gain>
      </audioBlockFormat>
      <audioBlockFormat audioBlockFormatID="AB_00030002_00000002" rtime="00:00:00.24000S48000" duration="00:00:00.50000">
        <position coordinate="X">1.0</position>
        <position coordinate="Y">1.0</position>
        <position coordinate="Z">0.5</position>
        <gain gainUnit="dB">0.0</gain>
      </audioBlockFormat>
    </audioChannelFormat>
  </audioFormatExtended></format></coreMetadata>
</ebuCoreMain>"#.to_vec();

    // Build minimal chna chunk mapping track 1..4 to AC_00010001, AC_00010002, AC_00030001, AC_00030002
    let mut chna = Vec::new();
    chna.extend_from_slice(&4u16.to_le_bytes()); // numTracks
    chna.extend_from_slice(&4u16.to_le_bytes()); // numUIDs
    let entries: [(u16, &str, &str, &str); 4] = [
        (1, "ATU_00000001", "AT_00010001_01", "AP_00010001"),
        (2, "ATU_00000002", "AT_00010002_01", "AP_00010001"),
        (3, "ATU_00000003", "AT_00030001_01", "AP_00030001"),
        (4, "ATU_00000004", "AT_00030002_01", "AP_00030002"),
    ];
    for (ti, uid, tf, pf) in entries {
        chna.extend_from_slice(&ti.to_le_bytes());
        let mut b = [0u8; 12]; b[..uid.len()].copy_from_slice(uid.as_bytes()); chna.extend_from_slice(&b);
        let mut b = [0u8; 14]; b[..tf.len()].copy_from_slice(tf.as_bytes()); chna.extend_from_slice(&b);
        let mut b = [0u8; 11]; b[..pf.len()].copy_from_slice(pf.as_bytes()); chna.extend_from_slice(&b);
        chna.push(0); // pad to 40 bytes
    }
    let bext = vec![0x42u8; 602];
    let adm = AdmChunks { bext: Some(bext.clone()), chna: Some(chna.clone()), axml: Some(axml.clone()) };
    let kfs = parse_adm_keyframes(&adm, 4);
    assert_eq!(kfs.len(), 2, "two animated object channels extracted");
    assert!(kfs.contains_key(&2) && kfs.contains_key(&3));
    let merged = merge_adm_keyframes_into_spatial_json(None, &kfs, &[], 1.0).unwrap().unwrap();
    assert!(merged.contains("\"objects\"") && merged.contains("\"metadata_frame_rate_hz\""));

    // Write ADM WAV, encode, verify bit-exact audio + Level 3 spatial branch + byte-exact ADM chunk roundtrip
    let w_in = tmp("adm_kf_in.wav");
    {
        let mut f = std::fs::File::create(&w_in).unwrap();
        underpressure::wav::write_header_adm(&mut f, nch as u16, 48000, false, 24, n as u64, &adm).unwrap();
        let mut raw = Vec::with_capacity(n * nch * 3);
        for t in 0..n { for c in 0..nch { let b = data[c][t].to_le_bytes(); raw.extend_from_slice(&b[..3]); } }
        std::io::Write::write_all(&mut f, &raw).unwrap();
        underpressure::wav::write_trailing_adm(&mut f, nch as u16, 24, n as u64, &adm).unwrap();
    }
    let upa_p = tmp("adm_kf.upa");
    let mut o = EncodeOptions::default(); o.root = RootMode::Downmix;
    encode_file(&w_in, &upa_p, &o).unwrap();
    let u = UpaFile::open(&upa_p).unwrap();
    assert!(u.hdr.branches.iter().any(|b| b.kind == BR_SPATIAL), "Level 3 spatial branch created from ADM keyframes");
    let all: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect();
    let (dec, _) = decode_all(&upa_p, &all);
    assert_eq!(dec, data, "ADM keyframe file bit-exact audio");
    let mut u2 = UpaFile::open(&upa_p).unwrap();
    let st_sp = u2.decode(&all, 2, true, &mut |_, _| Ok(())).unwrap();
    let sp_str = st_sp.spatial_json.expect("rebuilt spatial json");
    assert!(sp_str.contains("\"objects\"") && sp_str.contains("\"azimuth_deg\""));

    let w_out = tmp("adm_kf_out.wav");
    decode_to_file(&upa_p, &w_out, &all, false, 1).unwrap();
    assert_eq!(read_adm_chunks(&w_out).unwrap(), adm, "decoded ADM WAV chunks byte-exact");
}

#[test]
fn v24_manifest_and_renders_roundtrip_16_24_f32() {
    use underpressure::adm::{assemble_manifest_wav, extract_manifest, extract_manifest_wavs};
    let dir = tmp("mf_work");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Helper to write 16-bit, 24-bit, or f32 WAV directly
    let write_pcm = |path: &str, chs: &[Vec<i32>], bits: u16, flt: bool| {
        let nc = chs.len() as u16;
        let nf = chs[0].len() as u64;
        let mut f = std::fs::File::create(path).unwrap();
        underpressure::wav::write_header(&mut f, nc, 48000, flt, bits, nf).unwrap();
        let mut raw = Vec::new();
        for t in 0..nf as usize {
            for c in 0..nc as usize {
                if flt { raw.extend_from_slice(&(chs[c][t] as u32).to_le_bytes()); }
                else if bits == 16 { raw.extend_from_slice(&(chs[c][t] as i16).to_le_bytes()); }
                else { let b = chs[c][t].to_le_bytes(); raw.extend_from_slice(&b[..3]); }
            }
        }
        std::io::Write::write_all(&mut f, &raw).unwrap();
    };

    for (tag, bits, flt) in [("i16", 16u16, false), ("i24", 24u16, false), ("f32", 32u16, true)] {
        let sub = format!("{}/{}", dir, tag);
        std::fs::create_dir_all(format!("{}/stems", sub)).unwrap();
        let mut r = Rng(0x57E3_0001 + bits as u64);
        let mk = |r: &mut Rng, nc: usize, nf: usize| -> Vec<Vec<i32>> {
            (0..nc).map(|_| {
                let mut v = Vec::with_capacity(nf);
                let mut s = 0i32;
                for _ in 0..nf {
                    if flt {
                        let x = ((r.next() % 2001) as f32 - 1000.0) * 1e-4;
                        v.push(x.to_bits() as i32);
                    } else if bits == 16 {
                        s = (s * 7 / 8 + (r.next() % 401) as i32 - 200).clamp(-30000, 30000);
                        v.push(s);
                    } else {
                        s = (s * 15 / 16 + (r.next() % 8001) as i32 - 4000).clamp(-4_000_000, 4_000_000);
                        v.push(s);
                    }
                }
                v
            }).collect()
        };
        // Heterogeneous lengths: drums 12000 frames (2ch), vox 9000 frames (1ch), render stereo 12000 frames (2ch)
        let drums = mk(&mut r, 2, 12000);
        let vox = mk(&mut r, 1, 9000);
        let rend = mk(&mut r, 2, 12000);
        let p_drums = format!("{}/stems/drums.wav", sub);
        let p_vox = format!("{}/stems/vox.wav", sub);
        let p_rend = format!("{}/stereo_mix.wav", sub);
        write_pcm(&p_drums, &drums, bits, flt);
        write_pcm(&p_vox, &vox, bits, flt);
        write_pcm(&p_rend, &rend, bits, flt);

        let mf_json = format!("{}/manifest.json", sub);
        std::fs::write(&mf_json, r#"{"stems":[{"file":"stems/drums.wav","name":"Drums","group":"Band/Drums"},{"file":"stems/vox.wav","name":"Vox","group":"Band/Vox"}]}"#).unwrap();

        let tmp_w = format!("{}/assembled.wav", sub);
        let tmp_sj = format!("{}/assembled.spatial.json", sub);
        let (descs, mj) = assemble_manifest_wav(Some(&mf_json), None, &[("Stereo".into(), p_rend.clone())], &tmp_w).unwrap();
        assert_eq!(descs.len(), 5);
        std::fs::write(&tmp_sj, &mj).unwrap();

        let upa_p = format!("{}/bundle.upa", sub);
        let mut o = EncodeOptions::default();
        o.descriptors = descs;
        o.spatial_json = Some(tmp_sj);
        encode_file(&tmp_w, &upa_p, &o).unwrap();

        // Check manifest metadata and group presets
        let mut u = UpaFile::open(&upa_p).unwrap();
        let sj = u.spatial_static_json().unwrap().unwrap();
        let entries = extract_manifest(&sj);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1].frames, 9000);
        assert!(u.resolve_channels("Band/Drums").is_ok());
        assert!(u.resolve_channels("Renders/Stereo").is_ok());

        // Extract back to WAVs and verify exact sample-for-sample equality & exact frame counts
        let out_dir = format!("{}/extracted", sub);
        let extracted = extract_manifest_wavs(&upa_p, &out_dir, 2).unwrap();
        assert_eq!(extracted.len(), 3);
        for (orig_p, rel_p, exp_frames) in [(&p_drums, "stems/drums.wav", 12000u64), (&p_vox, "stems/vox.wav", 9000u64), (&p_rend, "stereo_mix.wav", 12000u64)] {
            let dec_p = format!("{}/{}", out_dir, rel_p);
            let mut r1 = underpressure::wav::PcmReader::open(orig_p).unwrap();
            let mut r2 = underpressure::wav::PcmReader::open(&dec_p).unwrap();
            assert_eq!(r1.info.channels, r2.info.channels, "{} channels", tag);
            assert_eq!(r1.info.bits, r2.info.bits, "{} bits", tag);
            assert_eq!(r1.info.data_len / r1.info.block_align as u64, exp_frames);
            assert_eq!(r2.info.data_len / r2.info.block_align as u64, exp_frames);
            let s1 = r1.read_seg(0, exp_frames as usize, 1).unwrap();
            let s2 = r2.read_seg(0, exp_frames as usize, 1).unwrap();
            match (s1, s2) {
                (underpressure::wav::Seg::I(a), underpressure::wav::Seg::I(b)) => assert_eq!(a, b, "{} {} bit-exact", tag, rel_p),
                (underpressure::wav::Seg::F(a), underpressure::wav::Seg::F(b)) => assert_eq!(a, b, "{} {} bit-exact", tag, rel_p),
                _ => panic!("format mismatch"),
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
