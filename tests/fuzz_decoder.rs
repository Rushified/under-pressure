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
    // ---- v2.4 seeds (added in the v2.4 fuzz pass): ADM BWF + upa_channels, --manifest bundle, side 3 joint 2x2 solve
    // (int24 + float32), root_mode 3 float32 partner prediction, 2-partner ultra. Each seed is checked to really carry the
    // feature it is meant to exercise, so a seed can never silently degrade into a plain stream.
    v24_seeds(&mut v);
    v
}
struct R2(u64);
impl R2 { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
fn write_pcm_u32(path: &str, nch: u16, float: bool, bits: u16, data: &[Vec<u32>]) {
    let n = data[0].len(); let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    wav::write_header(&mut f, nch, 48000, float, bits, n as u64).unwrap();
    for t in 0..n { for c in 0..nch as usize { let v = data[c][t]; if float { f.write_all(&v.to_le_bytes()).unwrap(); } else if bits == 16 { f.write_all(&(v as u16).to_le_bytes()).unwrap(); } else { f.write_all(&v.to_le_bytes()[0..3]).unwrap(); } } }
}
fn hdr_of(p: &str) -> Header { UpaFile::open(p).unwrap().hdr }
fn v24_seeds(v: &mut Vec<Vec<u8>>) {
    use underpressure::wav::{AdmChunks, write_header_adm, write_trailing_adm};
    let start = v.len();
    // (1) ADM BWF 6 ch int24: bext (odd length) + chna + axml with object keyframes -> upa_adm + upa_channels + spatial series; ch5 partner of ch4
    {
        let (nch, n) = (6usize, 48000 * 2 + 7); let mut r = R2(9001); let mut data: Vec<Vec<u32>> = vec![vec![0; n]; nch]; let mut s = [0i64; 5];
        for t in 0..n { for c in 0..5 { s[c] = (s[c] * 255 / 256 + (r.next() % 4001) as i64 - 2000).clamp(-4_000_000, 4_000_000); data[c][t] = (s[c] as i32 as u32) & 0xffffff; }
            data[5][t] = ((s[4] + (r.next() % 33) as i64 - 16).clamp(-4_000_000, 4_000_000) as i32 as u32) & 0xffffff; }
        let mut chna = Vec::new(); chna.extend(6u16.to_le_bytes()); chna.extend(6u16.to_le_bytes());
        for i in 0..6u16 { chna.extend((i + 1).to_le_bytes()); let mut e = [0u8; 38]; let uid = format!("ATU_{:08}", i + 1); e[..12].copy_from_slice(uid.as_bytes());
            let tf = if i < 2 { format!("AT_0001000{}_01", i + 1) } else { format!("AT_0003000{}_01", i - 1) }; e[12..26].copy_from_slice(tf.as_bytes());
            let pf = if i < 2 { "AP_00010001" } else { "AP_00030001" }; e[26..37].copy_from_slice(pf.as_bytes()); chna.extend(e); }
        let mut axml = String::from("<?xml version=\"1.0\"?><ebuCoreMain><coreMetadata><format><audioFormatExtended>");
        axml.push_str("<audioObject audioObjectID=\"AO_1001\" audioObjectName=\"Bed\"><audioTrackUIDRef>ATU_00000001</audioTrackUIDRef><audioTrackUIDRef>ATU_00000002</audioTrackUIDRef></audioObject>");
        for i in 1..=2 { axml.push_str(&format!("<audioChannelFormat audioChannelFormatID=\"AC_0001000{}\" audioChannelFormatName=\"Bed_{}\" typeDefinition=\"DirectSpeakers\"/>", i, i)); }
        for i in 1..=4 { axml.push_str(&format!("<audioChannelFormat audioChannelFormatID=\"AC_0003000{}\" audioChannelFormatName=\"Obj{}\" typeDefinition=\"Objects\">", i, i));
            for (k, t) in ["00:00:00.00000", "00:00:00.24000S48000", "00:00:01.50000"].iter().enumerate() { axml.push_str(&format!("<audioBlockFormat audioBlockFormatID=\"AB_0003000{}_{:08}\" rtime=\"{}\"><position coordinate=\"azimuth\">{}</position><position coordinate=\"elevation\">{}</position><gain gainUnit=\"dB\">-3.0</gain></audioBlockFormat>", i, k + 1, t, -60 + 30 * k as i32 * i as i32, 5 * k)); }
            axml.push_str("</audioChannelFormat>"); }
        axml.push_str("</audioFormatExtended></format></coreMetadata></ebuCoreMain>");
        let adm = AdmChunks { bext: Some(b"UPA_ADM_BEXT_TEST_PAYLOAD_ODD".to_vec()), chna: Some(chna), axml: Some(axml.into_bytes()) };
        let w = tmp("v24_adm.wav");
        { let mut f = std::fs::File::create(&w).unwrap(); write_header_adm(&mut f, nch as u16, 48000, false, 24, n as u64, &adm).unwrap();
          let mut pcm = Vec::with_capacity(n * nch * 3); for t in 0..n { for c in 0..nch { pcm.extend_from_slice(&data[c][t].to_le_bytes()[..3]); } } f.write_all(&pcm).unwrap();
          write_trailing_adm(&mut f, nch as u16, 24, n as u64, &adm).unwrap(); }
        let p = tmp("v24_adm.upa"); let mut o = EncodeOptions::default(); o.threads = 2; o.root = RootMode::Pair(0, 1); encode_file(&w, &p, &o).unwrap();
        let mut u = UpaFile::open(&p).unwrap();
        assert_eq!(u.adm_chunks().unwrap(), adm, "ADM seed carries bext/chna/axml");
        assert_eq!(u.channel_descriptors().unwrap().len(), 6, "ADM seed carries upa_channels");
        v.push(std::fs::read(&p).unwrap());
    }
    // (2) --manifest bundle: heterogeneous stems (2 ch 12000 frames, 1 ch 9000 frames) + stereo render, upa_manifest metadata
    {
        let dir = tmp("v24_mf"); let _ = std::fs::remove_dir_all(&dir); std::fs::create_dir_all(format!("{}/stems", dir)).unwrap();
        let mut r = R2(0x57E3_0018);
        let mk = |r: &mut R2, nc: usize, nf: usize| -> Vec<Vec<u32>> { (0..nc).map(|_| { let mut s = 0i64; (0..nf).map(|_| { s = (s * 15 / 16 + (r.next() % 8001) as i64 - 4000).clamp(-4_000_000, 4_000_000); (s as i32 as u32) & 0xffffff }).collect() }).collect() };
        let (pd, pv, pr) = (format!("{}/stems/drums.wav", dir), format!("{}/stems/vox.wav", dir), format!("{}/stereo_mix.wav", dir));
        write_pcm_u32(&pd, 2, false, 24, &mk(&mut r, 2, 12000)); write_pcm_u32(&pv, 1, false, 24, &mk(&mut r, 1, 9000)); write_pcm_u32(&pr, 2, false, 24, &mk(&mut r, 2, 12000));
        let mf = format!("{}/manifest.json", dir);
        std::fs::write(&mf, r#"{"stems":[{"file":"stems/drums.wav","name":"Drums","group":"Band/Drums"},{"file":"stems/vox.wav","name":"Vox","group":"Band/Vox"}]}"#).unwrap();
        let tw = format!("{}/assembled.wav", dir); let ts = format!("{}/assembled.spatial.json", dir);
        let (descs, mj) = adm::assemble_manifest_wav(Some(&mf), None, &[("Stereo".into(), pr.clone())], &tw).unwrap(); std::fs::write(&ts, &mj).unwrap();
        let p = format!("{}/bundle.upa", dir); let mut o = EncodeOptions::default(); o.threads = 2; o.descriptors = descs; o.spatial_json = Some(ts);
        encode_file(&tw, &p, &o).unwrap();
        let mut u = UpaFile::open(&p).unwrap(); let sj = u.spatial_static_json().unwrap().unwrap();
        assert_eq!(adm::extract_manifest(&sj).len(), 3, "manifest seed carries upa_manifest");
        v.push(std::fs::read(&p).unwrap());
    }
    // (3) side 3 joint 2x2 root-solve, int24 and float32 (static-pan downmix root)
    {
        let (nch, n) = (6usize, 48000 + 13); let mut r = R2(424242);
        let mut idata: Vec<Vec<u32>> = vec![vec![0; n]; nch]; let mut st = [0i64; 6];
        for t in 0..n { for c in 0..nch { st[c] = (st[c] * 255 / 256 + (r.next() % 8001) as i64 - 4000).clamp(-4_000_000, 4_000_000); idata[c][t] = (st[c] as i32 as u32) & 0xffffff; } }
        let wi = tmp("v24_s3i.wav"); write_pcm_u32(&wi, 6, false, 24, &idata);
        let pi = tmp("v24_s3i.upa"); let mut o = EncodeOptions::default(); o.threads = 2; o.root = RootMode::Downmix; encode_file(&wi, &pi, &o).unwrap();
        assert!(hdr_of(&pi).solve.iter().any(|s| s.side == 3), "int24 side 3 seed");
        v.push(std::fs::read(&pi).unwrap());
        let mut fdata: Vec<Vec<u32>> = vec![vec![0; n]; nch]; let mut sf = [0.0f32; 6];
        for t in 0..n { for c in 0..nch { sf[c] = sf[c] * 0.995 + ((r.next() % 2001) as f32 - 1000.0) * 3e-5; fdata[c][t] = sf[c].to_bits(); } }
        fdata[1][777] = f32::NAN.to_bits(); fdata[4][888] = f32::NEG_INFINITY.to_bits();
        let wf = tmp("v24_s3f.wav"); write_pcm_u32(&wf, 6, true, 32, &fdata);
        let pf = tmp("v24_s3f.upa"); encode_file(&wf, &pf, &o).unwrap();
        let hf = hdr_of(&pf); assert!(hf.solve.iter().any(|s| s.side == 3), "float32 side 3 seed");
        v.push(std::fs::read(&pf).unwrap());
    }
    // (4) root_mode 3 (int24 downmix root) float32 partner prediction: ch5 = ch4 + tiny noise, NaN / Inf injected
    {
        let (nch, n) = (6usize, 48000 * 2 + 11); let mut r = R2(31337); let mut f: Vec<Vec<f32>> = vec![vec![0.0; n]; nch];
        for c in 0..5 { let scale = if c == 4 { 0.25 } else { 1.0 }; let mut s = 0.0f32; for t in 0..n { s = s * 0.995 + ((r.next() % 2001) as f32 - 1000.0) * 2e-5 * scale; f[c][t] = s; } }
        for t in 0..n { f[5][t] = f[4][t] + ((r.next() % 201) as f32 - 100.0) * 1e-7; }
        f[2][1234] = f32::NAN; f[5][999] = f32::INFINITY;
        let data: Vec<Vec<u32>> = f.iter().map(|x| x.iter().map(|v| v.to_bits()).collect()).collect();
        let w = tmp("v24_fp.wav"); write_pcm_u32(&w, 6, true, 32, &data);
        let p = tmp("v24_fp.upa"); let mut o = EncodeOptions::default(); o.threads = 2; o.root = RootMode::Downmix; encode_file(&w, &p, &o).unwrap();
        let h = hdr_of(&p); assert_eq!(h.root_mode, ROOT_DOWNMIX_I24, "float partner seed uses root_mode 3"); assert!(h.solve.iter().any(|s| s.side == 2), "float partner seed has side 2 entries");
        v.push(std::fs::read(&p).unwrap());
    }
    // (5) 2-partner ultra multichannel (6 ch int24, ch5 = ch3 + ch4 + noise)
    {
        let (nch, n) = (6usize, 48000 * 2 + 5); let mut r = R2(99); let mut f: Vec<Vec<f64>> = vec![vec![0.0; n]; nch];
        for c in 0..5 { let mut s = 0.0; for t in 0..n { s = s * 0.99 + ((r.next() % 40001) as f64 - 20000.0); f[c][t] = s; } }
        for t in 0..n { f[5][t] = f[3][t] + f[4][t] + ((r.next() % 41) as f64 - 20.0); }
        let data: Vec<Vec<u32>> = f.iter().map(|x| x.iter().map(|&v| (v.clamp(-8388608.0, 8388607.0) as i32 as u32) & 0xffffff).collect()).collect();
        let w = tmp("v24_ultra.wav"); write_pcm_u32(&w, 6, false, 24, &data);
        let p = tmp("v24_ultra.upa"); let mut o = EncodeOptions::with_level(Level::Ultra); o.threads = 2; encode_file(&w, &p, &o).unwrap();
        assert!(hdr_of(&p).solve.iter().any(|s| s.side == 2 && s.gq.iter().any(|&g| g == 2)), "ultra seed has a two-partner entry");
        v.push(std::fs::read(&p).unwrap());
    }
    eprintln!("v2.4 seeds added: {} (total seeds {})", v.len() - start, v.len());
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
        // v2.4 metadata surfaces on the (possibly mutated) stream: static spatial JSON, upa_channels descriptors,
        // upa_adm chunks (base64), upa_manifest entries, and name/group channel resolution.
        if let Ok(Some(sj)) = u.spatial_static_json() {
            let _ = adm::extract_descriptors(&sj); let _ = adm::extract_adm_chunks(&sj); let _ = adm::extract_manifest(&sj);
            let adm = adm::extract_adm_chunks(&sj).unwrap_or_default();
            let _ = adm::parse_adm_descriptors(&adm, nch); let _ = adm::parse_adm_keyframes(&adm, nch);
        }
        let _ = u.channel_descriptors(); let _ = u.adm_chunks();
        for q in ["all", "name:VoxDouble", "Band/Drums", "Renders/Stereo", "preset:object", "0-3"] { let _ = u.resolve_channels(q); }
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
