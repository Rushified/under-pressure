// The dispatched LMS kernel (AVX2 / SSE2 / SIMD128) must equal the scalar reference bit for bit, and undo must invert apply.
use underpressure::lms::*;
#[test]
fn simd_kernel_matches_scalar_and_inverts() {
    let mut s = 0x9e3779b97f4a7c15u64; let mut rnd = || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s };
    for case in 0..24 {
        let n = 3000 + (rnd() % 5000) as usize;
        let amp: i64 = [3, 300, 40000, 1 << 26][case % 4];
        let x: Vec<i64> = (0..n).map(|i| if case % 5 == 4 && i % 97 < 3 { amp * 8 } else { (rnd() % (2 * amp as u64 + 1)) as i64 - amp }).collect();
        for &(taps, sh, mu) in &[(4usize, 14u32, 64i16), (8, 14, 48), (16, 14, 16), (32, 14, 6), (256, 14, 1), (1024, 15, 1), (16, 9, 400), (16, 11, -8), (32, 10, -8), (512, 14, -8), (2048, 16, -8)] {
            let (mut a, mut b) = (vec![0i64; n], vec![0i64; n]);
            stage(&x, &mut a, taps, sh, mu, false); stage_scalar(&x, &mut b, taps, sh, mu, false); assert_eq!(a, b, "fwd taps {}", taps);
            let mut u = vec![0i64; n]; stage(&a, &mut u, taps, sh, mu, true); assert_eq!(u, x, "undo taps {}", taps);
        }
        for p in 1..=PRESETS7.len() as u8 { assert_eq!(undo(apply(&x, p), p).unwrap(), x); }
    }
}

#[test]
fn mode8_carried_state_equals_one_pass() {
    // frame-by-frame with carried St must equal one stage over the concatenation, and undo must invert it
    let mut s = 12345u64; let x: Vec<i64> = (0..9000).map(|i| { s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); ((s >> 40) as i64 % 4000) - 2000 + ((i as f64 * 0.01).sin() * 30000.0) as i64 }).collect();
    for &(taps, sh, mu) in &[(16usize, 14u32, 16i16), (256, 14, 1), (1024, 15, 1), (32, 10, -8), (1024, 15, -8)] {
        let mut one = vec![0i64; x.len()]; stage(&x, &mut one, taps, sh, mu, false);
        let mut st = St::new(taps); let mut chunks = vec![]; let mut a = 0;
        for &len in &[1920usize, 700, 3000, 1, 3379] { let mut o = vec![0i64; len]; stage_st(&x[a..a + len], &mut o, taps, sh, mu, false, &mut st); chunks.extend(o); a += len; }
        assert_eq!(one, chunks);
        let mut st = St::new(taps); let mut back = vec![]; let mut a = 0;
        for &len in &[1920usize, 700, 3000, 1, 3379] { let mut o = vec![0i64; len]; stage_st(&one[a..a + len], &mut o, taps, sh, mu, true, &mut st); back.extend(o); a += len; }
        assert_eq!(back, x);
    }
}
