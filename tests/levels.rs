//! v1.1 encoder levels: fast (LMS presets 1-5), default (1-6), max (1-8 + long frames).
use underpressure::*;
use std::io::Write;
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
fn tmp(n: &str) -> String { let d = std::env::temp_dir().join("upa_tests_levels"); std::fs::create_dir_all(&d).unwrap(); d.join(n).to_string_lossy().into_owned() }
fn write_wav(path: &str, nch: u16, sr: u32, data: &[Vec<u32>]) {
    let n = data[0].len() as u64; let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    wav::write_header(&mut f, nch, sr, false, 24, n).unwrap();
    for t in 0..n as usize { for c in 0..nch as usize { f.write_all(&data[c][t].to_le_bytes()[0..3]).unwrap(); } }
}
fn decode_all(p: &str, nch: usize) -> Vec<Vec<u32>> {
    let mut u = UpaFile::open(p).unwrap(); let sel: Vec<Sel> = (0..nch as u16).map(Sel::Ch).collect(); let mut out: Vec<Vec<u32>> = vec![vec![]; nch];
    u.decode(&sel, 4, false, &mut |_, chs| { for (k, c) in chs.iter().enumerate() { if let Chan::I(v) = c { out[k].extend(v.iter().map(|&x| (x as i32 as u32) & 0xffffff)); } } Ok(()) }).unwrap();
    out
}
// Resonant, slowly modulated tones + colored noise: long LMS cascades pay off, so the ceiling is actually exercised.
fn signal(nch: usize, n: usize) -> Vec<Vec<u32>> {
    let mut r = Rng(777);
    (0..nch).map(|c| { let mut y1 = 0f64; let mut y2 = 0f64;
        (0..n).map(|t| { let x = (r.next() % 20001) as f64 - 10000.0; let y = 1.97 * y1 - 0.9801 * y2 + x; y2 = y1; y1 = y;
            let s = (t as f64 * 0.003 * (c + 1) as f64).sin() * 2_000_000.0 + y.clamp(-3_000_000.0, 3_000_000.0);
            ((s as i32) as u32) & 0xffffff }).collect() }).collect()
}
#[test]
fn level_presets_and_geometry() {
    assert_eq!(Level::Fast.lms_presets(), vec![1, 2, 3, 4, 5]);
    assert_eq!(Level::Default.lms_presets(), vec![1, 2, 3, 4, 5, 6, 7]); // v2.3.1: default 24-bit ceiling is 7
    assert_eq!(Level::Max.lms_presets(), vec![1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(Level::default(), Level::Default); assert_eq!(EncodeOptions::default().level, Level::Default);
    for l in Level::ALL { assert_eq!(Level::parse(l.name()), Some(l)); }
    assert_eq!(Level::parse("MAX"), Some(Level::Max)); assert_eq!(Level::parse("turbo"), None);
    let m = EncodeOptions::with_level(Level::Max); assert_eq!(m.seg_frames, 6); assert!((m.frame_ms - 16384.0 / 96.0).abs() < 1e-9);
    let f = EncodeOptions::with_level(Level::Fast); assert_eq!((f.frame_ms, f.seg_frames), (20.0, 50));
    if std::env::var("UPA_ST_PRESETS").is_err() {
        assert_eq!(EncodeOptions::with_level(Level::Fast).int_lms_presets(), vec![1, 2, 3, 4, 5]);
        assert_eq!(EncodeOptions::default().float_lms_presets(), vec![1, 2, 3, 5]);
        assert_eq!(EncodeOptions::with_level(Level::Max).float_lms_presets(), vec![1, 2, 3, 5]);
    }
    let mut o = EncodeOptions::with_level(Level::Max); o.lms_presets = Some(vec![2, 3]); assert_eq!(o.int_lms_presets(), vec![2, 3]); assert_eq!(o.float_lms_presets(), vec![2, 3]);
}
#[test]
fn levels_roundtrip_bitexact_and_respect_preset_ceiling() {
    let (nch, n) = (3usize, 96000 * 3 + 501);
    let data = signal(nch, n); let w = tmp("lv.wav"); write_wav(&w, nch as u16, 96000, &data);
    let mut sizes = vec![];
    for l in Level::ALL {
        let p = tmp(&format!("lv_{}.upa", l.name())); let mut o = EncodeOptions::with_level(l); o.root = RootMode::Pair(0, 1); o.threads = 4;
        o.lms_presets = None; // level ceiling (ignores UPA_ST_PRESETS only if unset)
        let st = encode_file(&w, &p, &o).unwrap();
        assert_eq!(decode_all(&p, nch), data, "{} must be bit-exact", l.name());
        // R5: material plans may add presets above the level ceiling (12 / 15); the ceiling is the max over the level's plans
        let ceil = [16u16, 24].iter().flat_map(|&b| o.plans(b, false, nch, None)).flat_map(|p| p.lms_presets.clone().unwrap_or_default()).max().unwrap() as usize;
        let ceil = ceil.min(8);
        let used: u64 = st.lms_preset_frames.iter().sum(); assert!(used > 0, "{}: mode-8 frames expected", l.name());
        for p in ceil + 1..9 { if ceil >= 8 { break; } assert_eq!(st.lms_preset_frames[p], 0, "{}: preset {} above ceiling {}", l.name(), p, ceil); }
        eprintln!("level {:7} bytes={} presets={:?}", l.name(), st.bytes, st.lms_preset_frames);
        sizes.push(st.bytes);
    }
    // more search never hurts on this material (max also has longer frames)
    assert!(sizes[1] <= sizes[0] + sizes[0] / 200 && sizes[2] <= sizes[1] + sizes[1] / 200, "sizes {:?}", sizes);
}
#[test]
fn explicit_lms_presets_override() {
    let (nch, n) = (2usize, 96000 + 77);
    let data = signal(nch, n); let w = tmp("ov.wav"); write_wav(&w, nch as u16, 96000, &data);
    let p = tmp("ov.upa"); let mut o = EncodeOptions::with_level(Level::Max); o.root = RootMode::Pair(0, 1); o.lms_presets = Some(vec![1]);
    let st = encode_file(&w, &p, &o).unwrap(); assert_eq!(decode_all(&p, nch), data);
    for p in 2..9 { assert_eq!(st.lms_preset_frames[p], 0); }
}
