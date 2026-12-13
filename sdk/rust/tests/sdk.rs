use underpressure_sdk::{codec, rt::SpscRing, MemSource, Selection, UpaStream};
const SAMPLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/samples/");
fn sample(name: &str) -> String { std::env::var("UPA_SAMPLES").map(|d| format!("{}/{}", d, name)).unwrap_or(format!("{}{}", SAMPLES, name)) }

/// Reference: the codec's own whole-file decode.
fn reference(path: &str, sel: &[codec::Sel]) -> Vec<u8> {
    let mut u = codec::UpaFile::open(path).unwrap(); let mut out = Vec::new();
    u.decode(sel, 4, false, &mut |_, ch| { codec::interleave(ch, &mut out); Ok(()) }).unwrap(); out
}
fn streamed(path: &str, sel: &Selection) -> (Vec<u8>, u64) {
    let mut st = UpaStream::new(MemSource(std::fs::read(path).unwrap())).unwrap(); let mut out = Vec::new();
    for s in st.segments(sel) { s.unwrap().interleave_le(&mut out); } let b = st.bytes_read(); (out, b)
}

#[test]
fn bit_exact_all_and_root_and_selective() {
    for f in ["wtc_studio_11ch_24_96.upa", "spatial_orbit_demo.upa"] {
        let p = sample(f); let nch = codec::UpaFile::open(&p).unwrap().hdr.channels;
        let (all, b_all) = streamed(&p, &Selection::All);
        assert_eq!(all, reference(&p, &(0..nch).map(codec::Sel::Ch).collect::<Vec<_>>()), "{} all", f);
        let (root, b_root) = streamed(&p, &Selection::Root);
        assert_eq!(root, reference(&p, &[codec::Sel::Root]), "{} root", f);
        let (one, b_one) = streamed(&p, &Selection::Channels(vec![nch - 1]));
        assert_eq!(one, reference(&p, &[codec::Sel::Ch(nch - 1)]), "{} last ch", f);
        assert!(b_root < b_all && b_one < b_all, "selective reads fewer bytes");
        eprintln!("{f}: bytes read all={b_all} root={b_root} ch{}={b_one}", nch - 1);
    }
}

#[test]
fn spatial_json_roundtrip_and_scene() {
    let p = sample("spatial_orbit_demo.upa");
    let mut st = UpaStream::open(&p).unwrap(); let j = st.spatial_json().unwrap().expect("spatial");
    let mut u = codec::UpaFile::open(&p).unwrap(); let refj = u.decode(&[], 1, true, &mut |_, _| Ok(())).unwrap().spatial_json.unwrap();
    assert_eq!(j, refj);
    assert!(st.bytes_read() < 200_000, "spatial read {} bytes", st.bytes_read());
    let sc = underpressure_sdk::spatial::Scene::parse(&j).unwrap();
    assert_eq!(sc.objects.len(), 4); assert_eq!(sc.bed.len(), 8);
    assert_eq!(sc.position(0, 0.0).azimuth_deg, 90.0);
}

#[test]
fn ring_spsc_threads() {
    let r = std::sync::Arc::new(SpscRing::new(1000)); let r2 = r.clone(); let n = 1_000_000u32;
    let t = std::thread::spawn(move || { let mut i = 0u32; while i < n { let v = [i as f32]; if r2.push(&v) == 1 { i += 1; } } });
    let mut want = 0u32; let mut b = [0f32; 64];
    while want < n { let k = r.pop(&mut b); for x in &b[..k] { assert_eq!(*x, want as f32); want += 1; } }
    t.join().unwrap();
}

#[test]
fn seek_locates_exact_sample() {
    let p = sample("spatial_orbit_demo.upa"); let mut st = UpaStream::open(&p).unwrap(); let info = st.info();
    let target = 5 * info.sample_rate as u64 + 777; let (seg, off) = info.locate(target);
    let s = st.decode_segment(seg, &Selection::Root).unwrap();
    let (all, _) = streamed(&p, &Selection::Root); let i = target as usize * 2 * 3;
    let mut one = Vec::new(); s.interleave_le(&mut one);
    assert_eq!(&one[off as usize * 6..off as usize * 6 + 6], &all[i..i + 6]);
}
