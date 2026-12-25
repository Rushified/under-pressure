//! v2.4 parser fuzz: ADM BWF (bext / chna / axml) readers and parsers, WAV/RF64/BW64 chunk walking, the v2.4 metadata
//! stored in .upa files (upa_channels / upa_adm / upa_manifest), and --manifest assembly + extraction incl. path traversal.
//! Every input is run under catch_unwind; any panic fails the test. Each call also has a wall-clock budget so a hang or a
//! runaway allocation shows up as a failure instead of silently passing.
//! CI smoke: default 1500 iterations per target. Long run: UPA_FUZZ_ITERS=50000 cargo test --release --test fuzz_v24_parsers -- --nocapture
use std::io::Write;
use std::panic::{catch_unwind, AssertUnwindSafe};
use underpressure::adm::*;
use underpressure::wav::{read_adm_chunks, read_info, AdmChunks};
use underpressure::*;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 }
    fn below(&mut self, n: usize) -> usize { if n == 0 { 0 } else { (self.next() % n as u64) as usize } }
}
fn dir() -> String { let d = std::env::temp_dir().join("upa_tests_fuzz_v24"); std::fs::create_dir_all(&d).unwrap(); d.to_string_lossy().into_owned() }

#[derive(Default)]
struct Stats { calls: u64, panics: u64, slow: u64, errs: u64, oks: u64 }
impl Stats {
    /// Run one parser call; count panics and calls slower than the budget (hang / runaway work).
    fn run<T>(&mut self, budget_ms: u128, f: impl FnOnce() -> T) -> Option<T> {
        self.calls += 1;
        let t0 = std::time::Instant::now();
        let r = catch_unwind(AssertUnwindSafe(f));
        if t0.elapsed().as_millis() > budget_ms { self.slow += 1; }
        match r { Ok(v) => Some(v), Err(_) => { self.panics += 1; None } }
    }
}

// ---------------- seeds ----------------
fn chna_seed(n: u16) -> Vec<u8> {
    let mut c = Vec::new(); c.extend(n.to_le_bytes()); c.extend(n.to_le_bytes());
    for i in 0..n { c.extend((i + 1).to_le_bytes()); let mut e = [0u8; 38]; let uid = format!("ATU_{:08}", i + 1); e[..12].copy_from_slice(uid.as_bytes());
        let tf = if i < 2 { format!("AT_0001000{}_01", i + 1) } else { format!("AT_0003000{}_01", i - 1) }; e[12..26].copy_from_slice(tf.as_bytes());
        let pf = if i < 2 { "AP_00010001" } else { "AP_00030001" }; e[26..37].copy_from_slice(pf.as_bytes()); c.extend(e); }
    c
}
const AXML_SEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<ebuCoreMain xmlns="urn:ebu:metadata-schema:ebuCore"><coreMetadata><format><audioFormatExtended>
  <audioContent audioContentID="ACO_1001" audioContentName="Bed"><audioObjectIDRef>AO_1001</audioObjectIDRef></audioContent>
  <audioContent audioContentID="ACO_1002" audioContentName="Objects"><audioObjectIDRef>AO_1002</audioObjectIDRef></audioContent>
  <audioObject audioObjectID="AO_1001" audioObjectName="MainBed"><audioPackFormatIDRef>AP_00010001</audioPackFormatIDRef><audioTrackUIDRef>ATU_00000001</audioTrackUIDRef><audioTrackUIDRef>ATU_00000002</audioTrackUIDRef></audioObject>
  <audioObject audioObjectID="AO_1002" audioObjectName="MovingVox"><audioPackFormatIDRef>AP_00030001</audioPackFormatIDRef><audioTrackUIDRef>ATU_00000003</audioTrackUIDRef><audioTrackUIDRef>ATU_00000004</audioTrackUIDRef></audioObject>
  <audioChannelFormat audioChannelFormatID="AC_00010001" audioChannelFormatName="L" typeDefinition="DirectSpeakers"/>
  <audioChannelFormat audioChannelFormatID="AC_00010002" audioChannelFormatName="R" typeLabel="0001"/>
  <audioTrackFormat audioTrackFormatID="AT_00030001_01"><audioStreamFormatIDRef>AS_00030001</audioStreamFormatIDRef></audioTrackFormat>
  <audioChannelFormat audioChannelFormatID="AC_00030001" audioChannelFormatName="Vox1" typeDefinition="Objects">
    <audioBlockFormat audioBlockFormatID="AB_00030001_00000001" rtime="00:00:00.00000" duration="00:00:00.50000"><position coordinate="azimuth">-30.0</position><position coordinate="elevation">10.0</position><position coordinate="distance">1.0</position><gain gainUnit="linear">0.8</gain></audioBlockFormat>
    <audioBlockFormat audioBlockFormatID="AB_00030001_00000002" rtime="00:00:00.50000" duration="00:00:00.50000"><position coordinate="azimuth">45.0</position><position coordinate="elevation">20.0</position><gain>-3</gain></audioBlockFormat>
  </audioChannelFormat>
  <audioChannelFormat audioChannelFormatID="AC_00030002" audioChannelFormatName="Vox2" typeDefinition="Objects">
    <audioBlockFormat audioBlockFormatID="AB_00030002_00000001" rtime="00:00:00.00000"><position coordinate="X">-1.0</position><position coordinate="Y">1.0</position><position coordinate="Z">0.0</position><gain gainUnit="dB">-6.0</gain></audioBlockFormat>
    <audioBlockFormat audioBlockFormatID="AB_00030002_00000002" rtime="00:00:00.24000S48000"><position coordinate="X">1.0</position><position coordinate="Y">1.0</position><position coordinate="Z">0.5</position><gain gainUnit="dB">0.0</gain></audioBlockFormat>
  </audioChannelFormat>
</audioFormatExtended></format></coreMetadata></ebuCoreMain>"#;

fn fmt_chunk(nch: u16, bits: u16, float: bool) -> Vec<u8> {
    let ba = nch * bits / 8; let mut f = Vec::new();
    f.extend(1u16.to_le_bytes()); f.extend(nch.to_le_bytes()); f.extend(48000u32.to_le_bytes()); f.extend((48000 * ba as u32).to_le_bytes());
    f.extend(ba.to_le_bytes()); f.extend(bits.to_le_bytes()); let _ = float; f
}
fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> { let mut v = id.to_vec(); v.extend((body.len() as u32).to_le_bytes()); v.extend_from_slice(body); if body.len() & 1 == 1 { v.push(0); } v }
/// kind: 0 RIFF, 1 RF64, 2 BW64
fn wav_seed(kind: u8, nch: u16, frames: usize, adm: &AdmChunks) -> Vec<u8> {
    let mut body = b"WAVE".to_vec();
    if kind != 0 { let mut d = Vec::new(); d.extend(0u64.to_le_bytes()); d.extend(((frames * nch as usize * 3) as u64).to_le_bytes()); d.extend((frames as u64).to_le_bytes()); d.extend(0u32.to_le_bytes()); body.extend(chunk(b"ds64", &d)); }
    if let Some(b) = &adm.bext { body.extend(chunk(b"bext", b)); }
    body.extend(chunk(b"fmt ", &fmt_chunk(nch, 24, false)));
    let pcm = vec![0u8; frames * nch as usize * 3];
    if kind != 0 { body.extend(b"data"); body.extend(0xFFFF_FFFFu32.to_le_bytes()); body.extend(&pcm); } else { body.extend(chunk(b"data", &pcm)); }
    if let Some(c) = &adm.chna { body.extend(chunk(b"chna", c)); }
    if let Some(a) = &adm.axml { body.extend(chunk(b"axml", a)); }
    let mut v = match kind { 0 => b"RIFF".to_vec(), 1 => b"RF64".to_vec(), _ => b"BW64".to_vec() };
    v.extend(if kind == 0 { (body.len() as u32).to_le_bytes() } else { 0xFFFF_FFFFu32.to_le_bytes() }); v.extend(body); v
}

fn mutate_bytes(r: &mut Rng, seed: &[u8], kind: usize) -> Vec<u8> {
    let mut b = seed.to_vec(); let n = b.len().max(1);
    match kind % 10 {
        0 => { if !b.is_empty() { let k = r.below(b.len()); b.truncate(k); } }
        1 => { for _ in 0..1 + r.below(8) { if !b.is_empty() { let i = r.below(b.len()); b[i] ^= 1 << r.below(8); } } }
        2 => { for _ in 0..1 + r.below(8) { if !b.is_empty() { let i = r.below(b.len()); b[i] = r.next() as u8; } } }
        3 => { // overwrite a 4-byte size field with an extreme value
            if b.len() >= 4 { let i = r.below(b.len() - 3); let v: [u8; 4] = [[0xff; 4], [0xff, 0xff, 0xff, 0x7f], [0, 0, 0, 0x80], [0; 4], [1, 0, 0, 0]][r.below(5)]; b[i..i + 4].copy_from_slice(&v); } }
        4 => { // insert interesting tokens
            let toks: [&[u8]; 12] = [b"<", b">", b"</", b"/>", b"\"", b"'", b"AT_", b"rtime=\"", b"S", b":", b"&amp;", b"\xff"];
            let t = toks[r.below(toks.len())]; let i = r.below(b.len() + 1); b.splice(i..i, t.iter().copied()); }
        5 => { // delete a span
            if !b.is_empty() { let i = r.below(b.len()); let j = (i + 1 + r.below(64)).min(b.len()); b.drain(i..j); } }
        6 => { // duplicate a span
            if !b.is_empty() { let i = r.below(b.len()); let j = (i + 1 + r.below(128)).min(b.len()); let c: Vec<u8> = b[i..j].to_vec(); let at = r.below(b.len()); b.splice(at..at, c); } }
        7 => { // non-UTF-8 / multibyte sequences (UTF-8 boundary slicing)
            let seqs: [&[u8]; 6] = [&[0xC3, 0xA9], &[0xE2, 0x82, 0xAC], &[0xF0, 0x9F, 0x98, 0x80], &[0xFF], &[0x80], &[0xC0, 0xAF]];
            for _ in 0..1 + r.below(6) { let s = seqs[r.below(seqs.len())]; let i = r.below(b.len() + 1); b.splice(i..i, s.iter().copied()); } }
        8 => { b = (0..r.below(2048)).map(|_| r.next() as u8).collect(); let _ = n; }
        _ => { // repeat a piece many times (deep nesting / huge counts)
            if !b.is_empty() { let i = r.below(b.len()); let j = (i + 1 + r.below(16)).min(b.len()); let c: Vec<u8> = b[i..j].to_vec(); let k = 1 + r.below(400); let at = r.below(b.len()); for _ in 0..k { b.splice(at..at, c.iter().copied()); } } }
    }
    b
}

fn check_adm_parsers(st: &mut Stats, adm: &AdmChunks, nch: u16) {
    if let Some(c) = &adm.chna { st.run(2000, || parse_chna(c)); }
    st.run(2000, || parse_adm_descriptors(adm, nch));
    let kfs = st.run(5000, || parse_adm_keyframes(adm, nch));
    if let Some(k) = kfs { st.run(5000, || { let _ = merge_adm_keyframes_into_spatial_json(None, &k, &[], 2.0); let _ = merge_adm_keyframes_into_spatial_json(Some("{\"objects\":[]}"), &k, &[], 1.0); }); }
    let d = parse_adm_descriptors(adm, nch);
    st.run(2000, || presets_from_descriptors(&d));
    st.run(2000, || { let _ = merge_into_spatial_json(None, &d, adm); let _ = merge_into_spatial_json(Some("{}"), &d, adm); });
}

#[test]
fn fuzz_v24_adm_parsers() {
    let iters: usize = std::env::var("UPA_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    if std::env::var("UPA_FUZZ_DEBUG").is_err() { std::panic::set_hook(Box::new(|_| {})); }
    let mut r = Rng(0xAD3_2024_1223);
    let mut st = Stats::default();
    let adm = AdmChunks { bext: Some(vec![0x42; 603]), chna: Some(chna_seed(4)), axml: Some(AXML_SEED.as_bytes().to_vec()) };
    // deterministic adversarial inputs
    let mut fixed: Vec<Vec<u8>> = vec![vec![], b"<".to_vec(), b">".to_vec(), b"<>".to_vec(), b"</>".to_vec(), b"<audioChannelFormat audioChannelFormatID=\"".to_vec(),
        b"<audioChannelFormat audioChannelFormatID='".to_vec(), b"<!--".to_vec(), b"<?".to_vec()];
    // multibyte UTF-8 inside AT_ ids (byte 3..11 slicing)
    for pre in ["AT_", "AT_0", "AT_\u{e9}", "AT_\u{20ac}1", "AT_\u{1f600}"] { let id = format!("{}\u{e9}\u{20ac}\u{1f600}0001_01", pre);
        let mut c = chna_seed(4); for k in 0..4 { let off = 4 + k * 40 + 14; let mut e = [0u8; 14]; let bb = id.as_bytes(); e[..bb.len().min(14)].copy_from_slice(&bb[..bb.len().min(14)]); c[off..off + 14].copy_from_slice(&e); }
        fixed.push(c);
        fixed.push(AXML_SEED.replace("AT_00030001_01", &id).into_bytes()); }
    // huge / absurd time values and block formats
    for t in ["99:99:99.99999", "-1:-1:-1", "00:00:1e308", "00:00:NaN", "00:00:inf", "00:00:1.5S0", "00:00:1.S48000", "00:00:.S", "00:00:1S", "00:00:00.00000S", "::::::::", "00:00:00.0000000000000000000001"] {
        fixed.push(AXML_SEED.replace("00:00:00.50000", t).into_bytes());
        st.run(1000, || parse_adm_time(t));
    }
    for v in ["NaN", "inf", "-inf", "1e308", "-1e308", "1e-400", "abc"] {
        fixed.push(AXML_SEED.replace(">-30.0<", &format!(">{}<", v)).replace(">0.8<", &format!(">{}<", v)).into_bytes());
    }
    // deep nesting and many blocks
    fixed.push("<a>".repeat(20000).into_bytes());
    fixed.push(("<audioChannelFormat audioChannelFormatID=\"AC_00030001\">".to_string() + &"<audioBlockFormat rtime=\"00:00:00.00000\"><position coordinate=\"azimuth\">1</position></audioBlockFormat>".repeat(5000) + "</audioChannelFormat>").into_bytes());
    let mut chna_big = chna_seed(4); chna_big[2] = 0xff; chna_big[3] = 0xff; fixed.push(chna_big);
    for f in &fixed {
        for as_chna in [false, true] {
            let a = if as_chna { AdmChunks { bext: None, chna: Some(f.clone()), axml: adm.axml.clone() } } else { AdmChunks { bext: adm.bext.clone(), chna: adm.chna.clone(), axml: Some(f.clone()) } };
            for nch in [0u16, 1, 4, 128, 65535] { check_adm_parsers(&mut st, &a, nch); }
        }
    }
    let fixed_panics = st.panics;
    // random mutations of axml and chna
    for it in 0..iters {
        let base = if it % 3 == 0 { adm.chna.clone().unwrap() } else { adm.axml.clone().unwrap() };
        let m = mutate_bytes(&mut r, &base, it);
        let a = if it % 3 == 0 { AdmChunks { bext: adm.bext.clone(), chna: Some(m), axml: adm.axml.clone() } } else { AdmChunks { bext: adm.bext.clone(), chna: adm.chna.clone(), axml: Some(m) } };
        let nch = [1u16, 2, 4, 6, 16, 128][r.below(6)];
        check_adm_parsers(&mut st, &a, nch);
        // mutated base64 inside upa_adm JSON
        let blob = b64_encode(&a.axml.clone().or(a.chna.clone()).unwrap_or_default());
        let js = format!("{{\"upa_adm\":{{\"axml_b64\":\"{}\",\"chna_b64\":\"{}\"}},\"upa_channels\":[{{\"channel\":{},\"name\":\"x\"}}]}}", blob, mutate_str(&mut r, "QUJDRA=="), r.below(70000));
        st.run(2000, || { let _ = extract_adm_chunks(&js); let _ = extract_descriptors(&js); let _ = extract_manifest(&js); });
    }
    // time strings and base64 random
    for _ in 0..iters / 4 { let s: String = (0..r.below(24)).map(|_| ["0", "1", "9", ":", ".", "S", "-", "e", "+", "N", " "][r.below(11)]).collect(); st.run(1000, || parse_adm_time(&s));
        let b: String = (0..r.below(40)).map(|_| (r.next() % 256) as u8 as char).collect(); st.run(1000, || { let _ = b64_decode(&b); });
        let c: String = (0..r.below(40)).map(|_| ["0", ":", "x", "1", "-", "name:", "preset:", ","][r.below(8)]).collect(); st.run(1000, || { let _ = parse_cli_channel_spec(&c); }); }
    let _ = std::panic::take_hook();
    eprintln!("adm parsers: {} fixed adversarial inputs + {} mutations: calls {}, panics {} (fixed-input panics {}), slow calls {}, ", fixed.len(), iters, st.calls, st.panics, fixed_panics, st.slow);
    assert_eq!(st.panics, 0, "ADM parser panicked"); assert_eq!(st.slow, 0, "ADM parser call exceeded its time budget");
}
fn mutate_str(r: &mut Rng, s: &str) -> String { let mut b = s.as_bytes().to_vec(); if !b.is_empty() { let i = r.below(b.len()); b[i] = b"AB=!*\n "[r.below(7)]; } String::from_utf8_lossy(&b).into_owned() }

#[test]
fn fuzz_v24_wav_adm_chunks() {
    let iters: usize = std::env::var("UPA_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    if std::env::var("UPA_FUZZ_DEBUG").is_err() { std::panic::set_hook(Box::new(|_| {})); }
    let mut r = Rng(0x5A17_2024);
    let mut st = Stats::default();
    let adm = AdmChunks { bext: Some(b"UPA_ADM_BEXT_TEST_PAYLOAD_ODD".to_vec()), chna: Some(chna_seed(4)), axml: Some(AXML_SEED.as_bytes().to_vec()) };
    let seeds: Vec<Vec<u8>> = (0..3).map(|k| wav_seed(k, 4, 4800, &adm)).collect();
    // sanity: unmodified seeds expose the ADM chunks
    for (k, s) in seeds.iter().enumerate() { let p = format!("{}/seed{}.wav", dir(), k); std::fs::write(&p, s).unwrap(); let a = read_adm_chunks(&p).unwrap(); assert_eq!(a, adm, "seed {} ADM chunks", k); }
    let p = format!("{}/mut.wav", dir());
    let mut ok = 0u64; let mut err = 0u64;
    for it in 0..iters {
        let s = &seeds[it % 3];
        let mut m = mutate_bytes(&mut r, s, it / 3);
        if it % 11 == 5 && m.len() > 64 { // declared huge chunk that is present: keep file modest (<= 1 MiB)
            let pad = r.below(1 << 20); m.extend(std::iter::repeat(0u8).take(pad));
        }
        std::fs::write(&p, &m).unwrap();
        match st.run(5000, || read_adm_chunks(&p)) { Some(Ok(a)) => { ok += 1; check_adm_parsers(&mut st, &a, 4); } Some(Err(_)) => err += 1, None => {} }
        match st.run(5000, || read_info(&p)) { Some(Ok(_)) => st.oks += 1, Some(Err(_)) => st.errs += 1, None => {} }
        match st.run(5000, || wav::PcmReader::open(&p)) { Some(Ok(mut rd)) => { let n = (rd.info.data_len / rd.info.block_align.max(1) as u64).min(1000) as usize; let _ = catch_unwind(AssertUnwindSafe(|| rd.read_seg(0, n, 1))); } _ => {} }
    }
    // directed: fmt chunk declaring fewer than 16 bytes while the file continues (short fmt body)
    for fsz in 0u32..16 { for k in 0..3 { let mut m = seeds[k].clone(); let i = m.windows(4).position(|w| w == b"fmt ").unwrap(); m[i + 4..i + 8].copy_from_slice(&fsz.to_le_bytes());
        std::fs::write(&p, &m).unwrap(); st.run(1000, || read_info(&p)); st.run(1000, || read_adm_chunks(&p)); st.run(1000, || wav::PcmReader::open(&p)); } }
    // zero-length and tiny files
    for n in 0..12 { std::fs::write(&p, vec![0u8; n]).unwrap(); st.run(1000, || read_adm_chunks(&p)); st.run(1000, || read_info(&p)); }
    let _ = std::fs::remove_file(&p);
    let _ = std::panic::take_hook();
    eprintln!("wav/rf64/bw64 ADM chunk reader: {} mutated files: ADM read ok {}, err {}; read_info ok {}, err {}; parser calls {}, panics {}, slow calls {}", iters, ok, err, st.oks, st.errs, st.calls, st.panics, st.slow);
    assert_eq!(st.panics, 0, "WAV ADM chunk reader panicked"); assert_eq!(st.slow, 0, "WAV ADM chunk reader exceeded its time budget");
}

#[test]
fn fuzz_v24_manifest() {
    let esc_abs = format!("{}/esc_abs.wav", dir()); let _ = std::fs::remove_file(&esc_abs);
    let iters: usize = std::env::var("UPA_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(1500);
    if std::env::var("UPA_FUZZ_DEBUG").is_err() { std::panic::set_hook(Box::new(|_| {})); }
    let mut r = Rng(0x3A17_F00D);
    let mut st = Stats::default();
    let d = format!("{}/mf", dir()); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(format!("{}/stems", d)).unwrap();
    // two small stems
    let wr = |p: &str, nch: u16, n: usize| { let mut f = std::io::BufWriter::new(std::fs::File::create(p).unwrap()); wav::write_header(&mut f, nch, 48000, false, 24, n as u64).unwrap(); for t in 0..n * nch as usize { f.write_all(&((t * 7919 % 2000) as u32).to_le_bytes()[..3]).unwrap(); } };
    wr(&format!("{}/stems/drums.wav", d), 2, 2400); wr(&format!("{}/stems/vox.wav", d), 1, 1200);
    let seed = r#"{"stems":[{"file":"stems/drums.wav","name":"Drums","group":"Band/Drums"},{"file":"stems/vox.wav","name":"Vox","group":"Band/Vox","names":["V"]}],"renders":[{"file":"stems/drums.wav","name":"Mix"}]}"#;
    let traversal = ["../", "..\\\\", "/etc/passwd", "/tmp/upa_tests_fuzz_v24/escape.wav", "..", "stems/../../x.wav", "./../x", "\\\\..\\\\x", "C:\\\\x", "stems/./drums.wav", "", "stems//drums.wav", "\u{0}", "drums.wav/.."];
    let mp = format!("{}/manifest.json", d); let tw = format!("{}/assembled.wav", d);
    // assemble: mutated manifests
    let (mut a_ok, mut a_err) = (0u64, 0u64);
    for it in 0..iters {
        let mut m = mutate_bytes(&mut r, seed.as_bytes(), it);
        if it % 4 == 1 { let t = traversal[r.below(traversal.len())]; let s = String::from_utf8_lossy(&m).replace("stems/vox.wav", &format!("{}{}", t, if r.below(2) == 0 { "stems/vox.wav" } else { "" })); m = s.into_bytes(); }
        if it % 13 == 7 { m = format!("{{\"stems\":{}}}", "[".repeat(1 + r.below(600))).into_bytes(); }
        std::fs::write(&mp, &m).unwrap();
        match st.run(5000, || assemble_manifest_wav(Some(&mp), None, &[], &tw)) { Some(Ok(_)) => a_ok += 1, Some(Err(_)) => a_err += 1, None => {} }
    }
    // assemble: malformed stem WAV files (fmt/data corruptions)
    let good = std::fs::read(format!("{}/stems/vox.wav", d)).unwrap();
    let bad = format!("{}/stems/bad.wav", d);
    for it in 0..iters / 2 {
        let m = mutate_bytes(&mut r, &good, it); std::fs::write(&bad, &m).unwrap();
        std::fs::write(&mp, r#"{"stems":[{"file":"stems/drums.wav"},{"file":"stems/bad.wav"}]}"#).unwrap();
        match st.run(5000, || assemble_manifest_wav(Some(&mp), None, &[], &tw)) { Some(Ok(_)) => a_ok += 1, Some(Err(_)) => a_err += 1, None => {} }
    }
    let _ = std::fs::remove_file(&bad);
    // extract_manifest on mutated JSON text
    let mj = r#"{"upa_manifest":[{"file":"stems/drums.wav","channels":[0,1],"frames":2400,"role":"stem","group":"Band/Drums"},{"file":"stems/vox.wav","channels":[2],"frames":1200,"role":"stem"}]}"#;
    for it in 0..iters { let m = mutate_bytes(&mut r, mj.as_bytes(), it); let s = String::from_utf8_lossy(&m).into_owned(); st.run(2000, || { extract_manifest(&s) }); }

    // extraction from real .upa files whose stored manifest metadata is mutated (path traversal / bad channels)
    let upa_p = format!("{}/bundle.upa", d);
    std::fs::write(&mp, seed).unwrap();
    let (descs, mjson) = assemble_manifest_wav(Some(&mp), None, &[], &tw).unwrap();
    let sj = format!("{}/assembled.spatial.json", d); std::fs::write(&sj, &mjson).unwrap();
    let mut o = EncodeOptions::default(); o.threads = 2; o.descriptors = descs; o.spatial_json = Some(sj.clone());
    encode_file(&tw, &upa_p, &o).unwrap();
    let base = std::fs::read(&upa_p).unwrap();
    let entries = { let mut u = UpaFile::open(&upa_p).unwrap(); extract_manifest(&u.spatial_static_json().unwrap().unwrap()) };
    assert_eq!(entries.len(), 3);
    // Build bundles whose stored manifest file names are traversal paths (the manifest JSON is assembled directly so any
    // name length can be stored), then extract and check nothing lands outside the requested output directory.
    let evil: Vec<String> = vec!["../esc_up.wav".into(), "../../esc_up2.wav".into(), esc_abs.clone(), "..".into(), "stems/../../esc_mid.wav".into(),
        "ok/../../../esc_ok.wav".into(), "./esc_dot.wav".into(), "sub/./esc_sd.wav".into(), "/esc_root.wav".into(), "stems/vox.wav".into()];
    let _ = base.len();
    let (mut x_ok, mut x_err) = (0u64, 0u64);
    let sentinel_dir = format!("{}/mf_out", dir());
    for (i, e) in evil.iter().enumerate() {
        let q = '"'; let esc = e.replace('\\', "\\\\").replace('"', "\\\"");
        let mj = format!("{{{q}upa_manifest{q}:[{{{q}file{q}:{q}{}{q},{q}channels{q}:[0],{q}frames{q}:100,{q}role{q}:{q}stem{q}}},{{{q}file{q}:{q}fine.wav{q},{q}channels{q}:[1],{q}frames{q}:100,{q}role{q}:{q}stem{q}}}]}}", esc);
        let p = format!("{}/evil{}.upa", d, i);
        let mut o = EncodeOptions::default(); o.threads = 2; let sjp = format!("{}/evil{}.json", d, i); std::fs::write(&sjp, &mj).unwrap(); o.spatial_json = Some(sjp);
        encode_file(&tw, &p, &o).unwrap();
        let stored = { let mut u = UpaFile::open(&p).unwrap(); extract_manifest(&u.spatial_static_json().unwrap().unwrap_or_default()) };
        let out = format!("{}/x{}", sentinel_dir, i);
        let res = st.run(10000, || extract_manifest_wavs(&p, &out, 1));
        let ok = matches!(res, Some(Ok(_)));
        if ok { x_ok += 1; } else { x_err += 1; }
        eprintln!("  traversal case {:?}: stored {:?}, extract {}", e, stored.iter().map(|m| m.file.clone()).collect::<Vec<_>>(), if ok { "ok" } else { "rejected/err" });
    }
    let mut escaped = 0u64;
    // nothing may be written outside the requested output dir: check the parent dirs for esc files
    for cand in [format!("{}/esc_up.wav", dir()), format!("{}/esc_up2.wav", dir()), esc_abs.clone(), format!("{}/mf_out/esc_up.wav", dir()), format!("{}/mf/esc_mid.wav", dir()), format!("{}/esc_mid.wav", dir()), format!("{}/mf_out/esc_ok.wav", dir()), "/esc_root.wav".to_string(), "/tmp/esc_up.wav".to_string()] {
        if std::path::Path::new(&cand).exists() { escaped += 1; eprintln!("escaped write: {}", cand); }
    }
    // mutated bundles -> extraction must not panic
    for it in 0..iters / 3 {
        let m = mutate_bytes(&mut r, &base, it); let p = format!("{}/mb.upa", d); std::fs::write(&p, &m).unwrap();
        let out = format!("{}/m{}", sentinel_dir, it % 4);
        match st.run(10000, || extract_manifest_wavs(&p, &out, 1)) { Some(Ok(_)) => x_ok += 1, Some(Err(_)) => x_err += 1, None => {} }
    }
    let _ = std::panic::take_hook();
    eprintln!("manifest: assemble ok {}, err {}; extract ok {}, err {}; calls {}, panics {}, slow calls {}, escaped writes {}", a_ok, a_err, x_ok, x_err, st.calls, st.panics, st.slow, escaped);
    assert_eq!(st.panics, 0, "manifest parser panicked"); assert_eq!(st.slow, 0, "manifest call exceeded its time budget"); assert_eq!(escaped, 0, "manifest extraction wrote outside out_dir");
}
