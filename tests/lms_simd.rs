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

// ---- v2.4 fuzz pass: extreme boundary / saturation stress. Every dispatched kernel (AVX2, AVX-512BW, AVX-512BW+VNNI
// undo3_avx512_vnni / undo3_avx512_reg_vnni, undo2, undo_reg4, undo_reg8, SSE2) must equal stage_scalar bit for bit on
// extreme inputs, for every tap count of PRESETS7 (incl. 256, 512, 1024, 2048), positive and negative mu, forward and undo,
// whole-stage and carried-state (stage_st) runs, short/odd lengths. The kernel variant is selected by env
// (UPA_NO_VNNI / UPA_NO_AVX512 / UPA_NO_AVX2 / UPA_NO_UNDO2 / UPA_NO_REGLMS); the parent test re-runs itself in child
// processes with each setting so every kernel is covered.
fn extreme_signal(kind: usize, n: usize, seed: u64) -> Vec<i64> {
    let mut s = seed | 1; let mut rnd = || { s ^= s << 13; s ^= s >> 7; s ^= s << 17; s };
    let big: [i64; 8] = [i32::MAX as i64, i32::MIN as i64, 1 << 30, -(1 << 30), i64::MAX, i64::MIN, (1 << 40) - 1, -(1 << 40)];
    (0..n).map(|i| match kind {
        0 => 0,
        1 => i32::MAX as i64,
        2 => i32::MIN as i64,
        3 => if i % 2 == 0 { i32::MAX as i64 } else { i32::MIN as i64 },
        4 => if i % 2 == 0 { 1 << 30 } else { -(1 << 30) },
        5 => if i % 97 < 3 { if i % 194 < 3 { i32::MAX as i64 } else { i32::MIN as i64 } } else { (rnd() % 2001) as i64 - 1000 },
        6 => big[(rnd() % 8) as usize],
        7 => (rnd() % 131071) as i64 - 65535,
        8 => if i % 3 == 0 { 32767 } else if i % 3 == 1 { -32768 } else { 0 },
        _ => { let v = rnd(); if v % 5 == 0 { big[(v % 8) as usize] } else { ((v >> 20) as i64 % 9_000_000) - 4_500_000 } }
    }).collect()
}
fn extreme_body() -> (u64, u64) {
    let lens = [0usize, 1, 2, 3, 7, 15, 16, 17, 31, 33, 63, 64, 65, 127, 257, 1025, 2049, 4096];
    let cfgs: [(usize, u32, i16); 20] = [(2, 14, 96), (4, 14, 64), (4, 14, -8), (8, 14, 48), (8, 14, -8), (16, 14, 16), (16, 9, 400), (16, 11, -8),
        (32, 14, 6), (32, 10, -8), (32, 14, 24), (48, 14, 1), (64, 14, 1), (256, 14, 1), (256, 13, -8), (512, 14, 1), (512, 14, -8),
        (1024, 15, 1), (1024, 15, -8), (2048, 16, -8)];
    let cfgs2: [(usize, u32, i16); 1] = [(2048, 16, 1)];
    let (mut checks, mut mism) = (0u64, 0u64);
    for kind in 0..10 {
        for &n in &lens {
            let x = extreme_signal(kind, n, 0x1234_5678_9abc_def1 ^ (kind as u64 * 7919 + n as u64));
            for &(taps, sh, mu) in cfgs.iter().chain(cfgs2.iter()) {
                for undo in [false, true] {
                    let (mut a, mut b) = (vec![0i64; n], vec![0i64; n]);
                    stage(&x, &mut a, taps, sh, mu, undo); stage_scalar(&x, &mut b, taps, sh, mu, undo); checks += 1;
                    if a != b { mism += 1; eprintln!("MISMATCH stage kind {} n {} taps {} sh {} mu {} undo {}", kind, n, taps, sh, mu, undo); }
                    // carried state in odd chunks, including 1-sample chunks
                    let mut st = St::new(taps); let mut c = vec![]; let mut p = 0;
                    for &len in [1usize, 7, 15, 33, 257].iter().cycle() { if p >= n { break; } let e = (p + len).min(n); let mut o = vec![0i64; e - p]; stage_st(&x[p..e], &mut o, taps, sh, mu, undo, &mut st); c.extend(o); p = e; }
                    checks += 1;
                    if c != b { mism += 1; eprintln!("MISMATCH stage_st kind {} n {} taps {} sh {} mu {} undo {}", kind, n, taps, sh, mu, undo); }
                }
                // undo must invert apply on extreme data (only meaningful when values stay representable; just compare both kernels)
                let mut f = vec![0i64; n]; stage_scalar(&x, &mut f, taps, sh, mu, false);
                let (mut a, mut b) = (vec![0i64; n], vec![0i64; n]);
                stage(&f, &mut a, taps, sh, mu, true); stage_scalar(&f, &mut b, taps, sh, mu, true); checks += 1;
                if a != b { mism += 1; eprintln!("MISMATCH undo-of-fwd kind {} n {} taps {} mu {}", kind, n, taps, mu); }
            }
        }
    }
    for p in 1..=PRESETS7.len() as u8 { for kind in 0..10 { for &n in &[1usize, 7, 31, 257, 2049] {
        let x = extreme_signal(kind, n, 99 + kind as u64);
        let e = apply(&x, p); checks += 1; if undo(e, p).unwrap() != x { mism += 1; eprintln!("MISMATCH preset {} invert kind {} n {}", p, kind, n); }
    } } }
    (checks, mism)
}
#[test]
fn simd_extreme_boundary_matches_scalar() {
    let child = std::env::var("UPA_LMS_EXTREME_CHILD").is_ok();
    let (checks, mism) = extreme_body();
    let variant = ["UPA_NO_VNNI", "UPA_NO_AVX512", "UPA_NO_AVX2", "UPA_NO_UNDO2", "UPA_NO_REGLMS"].iter().filter(|k| std::env::var(k).is_ok()).cloned().collect::<Vec<_>>().join(",");
    eprintln!("lms extreme [{}{}]: {} comparisons, {} mismatches", if child { "child " } else { "" }, if variant.is_empty() { "default dispatch".to_string() } else { variant }, checks, mism);
    assert_eq!(mism, 0, "SIMD kernel differs from stage_scalar on extreme input");
    if child { return; }
    let exe = std::env::current_exe().unwrap();
    let (mut tot, mut bad) = (checks, mism);
    for cfg in [&["UPA_NO_VNNI"][..], &["UPA_NO_AVX512"], &["UPA_NO_AVX2"], &["UPA_NO_UNDO2"], &["UPA_NO_REGLMS"], &["UPA_NO_VNNI", "UPA_NO_UNDO2"]] {
        let mut cmd = std::process::Command::new(&exe);
        cmd.args(["--exact", "simd_extreme_boundary_matches_scalar", "--nocapture"]).env("UPA_LMS_EXTREME_CHILD", "1");
        for k in ["UPA_NO_VNNI", "UPA_NO_AVX512", "UPA_NO_AVX2", "UPA_NO_UNDO2", "UPA_NO_REGLMS"] { cmd.env_remove(k); }
        for k in cfg { cmd.env(k, "1"); }
        let out = cmd.output().unwrap();
        let so = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        for l in so.lines().filter(|l| l.starts_with("lms extreme") || l.starts_with("MISMATCH")) { eprintln!("  {}", l); }
        if let Some(l) = so.lines().find(|l| l.starts_with("lms extreme")) { let parts: Vec<&str> = l.split_whitespace().collect(); let i = parts.iter().position(|&p| p == "comparisons,").unwrap_or(0); if i > 0 { tot += parts[i - 1].parse::<u64>().unwrap_or(0); } }
        if !out.status.success() { bad += 1; }
    }
    eprintln!("lms extreme total across default + 6 kernel variants: {} comparisons, {} failing variants/mismatches", tot, bad);
    assert_eq!(bad, 0, "a kernel variant differs from stage_scalar on extreme input");
}
