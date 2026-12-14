use underpressure::sparse;
#[test]
fn sparse_mode_roundtrips_across_frames() {
    let mut s = 12345u64; let mut r = || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s };
    let vals: Vec<i64> = vec![-32768, -5, 0, 7, 17596, 17597, 30435];
    let x: Vec<i64> = (0..20000).map(|i| if i % 3 == 0 { -32768 } else { vals[(r() % vals.len() as u64) as usize] }).collect();
    let t = sparse::table(&x).unwrap(); assert_eq!(t.len(), vals.len());
    let fs = 1777; let frames = sparse::encode_chain(&x, fs, t);
    let mut st = None; let mut out = vec![];
    for (k, f) in frames.iter().enumerate() { let n = fs.min(x.len() - k * fs); out.extend(sparse::decode_frame(f, n, &mut st).unwrap()); }
    assert_eq!(out, x);
    let tot: usize = frames.iter().map(|f| f.len()).sum(); assert!(tot < x.len(), "sparse bytes {}", tot);
}
