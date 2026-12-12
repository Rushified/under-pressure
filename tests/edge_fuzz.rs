//! v1.1 anti-overfitting edge cases (bit-exact + compression sanity) and malformed-input decoder fuzzing.
use std::io::Write;
use underpressure::*;
struct Rng(u64);
impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }
fn tmp(n: &str) -> String { let d = std::env::temp_dir().join("upa_edge"); std::fs::create_dir_all(&d).unwrap(); d.join(n).to_string_lossy().into_owned() }
fn write_wav(path: &str, sr: u32, data: &[Vec<i32>]) {
    let nch = data.len() as u16; let n = data[0].len() as u64; let mut f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    wav::write_header(&mut f, nch, sr, false, 24, n).unwrap();
    for t in 0..n as usize { for c in 0..nch as usize { f.write_all(&data[c][t].to_le_bytes()[0..3]).unwrap(); } }
}
fn roundtrip(name: &str, data: &[Vec<i32>], frame_ms: f64, seg_frames: u32) -> f64 {
    let w = tmp(&format!("{}.wav", name)); write_wav(&w, 96000, data);
    let p = tmp(&format!("{}_{}.upa", name, frame_ms as u32));
    let mut o = EncodeOptions::default(); o.root = RootMode::Pair(0, 1); o.frame_ms = frame_ms; o.seg_frames = seg_frames;
    let st = encode_file(&w, &p, &o).unwrap();
    let mut u = UpaFile::open(&p).unwrap(); let nch = data.len(); let mut out: Vec<Vec<i32>> = vec![vec![]; nch];
    u.decode(&(0..nch as u16).map(Sel::Ch).collect::<Vec<_>>(), 2, false, &mut |_, chs| {
        for (k, c) in chs.iter().enumerate() { if let Chan::I(v) = c { out[k].extend(v.iter().map(|&x| x as i32)); } } Ok(()) }).unwrap();
    assert_eq!(out, data, "{} @ {} ms must be bit-exact", name, frame_ms);
    st.bytes as f64 / st.pcm_bytes as f64
}
const N: usize = 96000 + 4321;
fn gen(kind: &str) -> Vec<Vec<i32>> {
    let mut r = Rng(0x9e3779b97f4a7c15);
    (0..4).map(|c| (0..N).map(|t| match kind {
        "silence" => 0,
        "impulses" => { let p = t % 4800; if p == 0 { 8388607 } else if p < 40 { ((8388607.0 * (-(p as f64) / 6.0).exp()) as i32) * if p % 2 == 0 { 1 } else { -1 } } else { 0 } } ,
        "clipped" => { let s = ((t as f64 * 0.003 * (c + 1) as f64).sin() * 3.0e7 + (r.next() % 400000) as f64 - 200000.0) as i64; s.clamp(-8388608, 8388607) as i32 }
        "ultrasonic" => { let s = if t % 2 == 0 { 1.0 } else { -1.0 } * 2.0e6 * ((t as f64) * 0.0007).sin(); s as i32 + ((r.next() % 20001) as i32 - 10000) }
        _ => { let s = (t as f64 * 0.01).sin() * 2.0e6 + (c as f64 + 1.0) * ((t as f64 * 0.0313).sin() * 4.0e5); s as i32 + ((r.next() % 2001) as i32 - 1000) }
    }).collect()).collect()
}
#[test]
fn edge_cases_bitexact_and_sane() {
    for kind in ["silence", "impulses", "clipped", "ultrasonic", "music"] {
        let d = gen(kind);
        for (fm, sf) in [(20.0, 50u32), (5.0, 200), (16384.0 / 96.0, 6)] {
            let ratio = roundtrip(kind, &d, fm, sf);
            let limit = match kind { "silence" => 0.01, "ultrasonic" | "clipped" => 1.01, _ => 0.9 };
            assert!(ratio < limit, "{} @ {} ms: ratio {:.4} >= {}", kind, fm, ratio, limit);
            eprintln!("edge {:<10} frame {:>7.2} ms: {:.2}% of PCM, bit-exact", kind, fm, ratio * 100.0);
        }
    }
}
#[test]
fn malformed_inputs_never_panic() {
    // build a few valid files: int24 w/ root pred (incl. mode-5 frames), 5 ms frames, and float32
    let d = gen("music"); let w = tmp("fz.wav"); write_wav(&w, 96000, &d);
    let mut seeds: Vec<Vec<u8>> = vec![];
    for fm in [20.0, 5.0] { let p = tmp(&format!("fz{}.upa", fm as u32)); let mut o = EncodeOptions::default(); o.root = RootMode::Pair(0, 1); o.frame_ms = fm; o.seg_frames = (1000.0 / fm) as u32;
        o.max_seconds = Some(0.6); encode_file(&w, &p, &o).unwrap(); seeds.push(std::fs::read(&p).unwrap()); }
    let mut r = Rng(42); let mut stats = [0u64; 3]; // ok, err, (panics counted separately)
    let mut panics = 0u64; let iters = 6000;
    std::panic::set_hook(Box::new(|_| {}));
    for it in 0..iters {
        let mut b = seeds[it % seeds.len()].clone();
        match it % 6 {
            0 => { let l = (r.next() as usize) % b.len(); b.truncate(l); }
            1 => { for _ in 0..1 + r.next() % 8 { let i = (r.next() as usize) % b.len(); b[i] ^= 1 << (r.next() % 8); } }
            2 => { for i in 0..(r.next() as usize % 200).min(b.len()) { b[i] = r.next() as u8; } } // garbage header
            3 => { let i = 4 + (r.next() as usize) % 120.min(b.len() - 8); let v = [0xff, 0xff, 0xff, 0x7f]; b[i..i + 4].copy_from_slice(&v); } // overflow lengths
            4 => { let hl = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize; let s = hl + (r.next() as usize % (b.len() - hl)); for _ in 0..16 { let i = (s + (r.next() as usize % 64)).min(b.len() - 1); b[i] = r.next() as u8; } } // corrupt rANS / frame payload
            _ => { let n = b.len(); let i = (r.next() as usize) % n; let j = (r.next() as usize) % n; let (a, z) = (i.min(j), i.max(j)); b.drain(a..z.min(a + 64)); }
        }
        let res = std::panic::catch_unwind(|| -> Result<()> {
            let mut u = UpaFile::from_bytes(b)?; let nch = u.hdr.channels;
            let mut sel: Vec<Sel> = (0..nch).map(Sel::Ch).collect(); sel.push(Sel::Root);
            u.decode(&sel, 1, true, &mut |_, _| Ok(()))?; Ok(())
        });
        match res { Ok(Ok(())) => stats[0] += 1, Ok(Err(_)) => stats[1] += 1, Err(_) => panics += 1 }
    }
    let _ = std::panic::take_hook();
    eprintln!("fuzz: {} inputs, {} decoded ok, {} clean Err, {} panics", iters, stats[0], stats[1], panics);
    assert_eq!(panics, 0, "decoder panicked on malformed input");
}
