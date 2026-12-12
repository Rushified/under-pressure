//! LPC analysis (f64, encoder only) and integer-exact prediction (decoder uses integers only).
use crate::bits::zz;
pub fn tukey(n: usize) -> Vec<f64> {
    if n < 4 { return vec![1.0; n]; }
    let np = 0.5 * (n - 1) as f64 / 2.0;
    (0..n).map(|i| { let i = i as f64; let j = (n - 1) as f64 - i;
        if i < np { 0.5 * (1.0 - (std::f64::consts::PI * i / np).cos()) } else if j < np { 0.5 * (1.0 - (std::f64::consts::PI * j / np).cos()) } else { 1.0 } }).collect()
}
pub fn autocorr(x: &[f64], maxlag: usize) -> Vec<f64> {
    (0..=maxlag).map(|k| { let mut s = 0.0; for i in k..x.len() { s += x[i] * x[i - k]; } s }).collect()
}
pub fn levinson(r: &[f64], maxo: usize) -> (Vec<Vec<f64>>, Vec<f64>) {
    let mut a = vec![0f64; maxo + 1]; let mut e = r[0] * (1.0 + 1e-10);
    let mut lpcs = Vec::new(); let mut errs = vec![e];
    for i in 1..=maxo {
        let mut acc = r[i]; for j in 1..i { acc -= a[j] * r[i - j]; }
        let k = acc / e; if !k.is_finite() || k.abs() >= 1.0 { break; }
        let mut na = a.clone(); na[i] = k; for j in 1..i { na[j] = a[j] - k * a[i - j]; } a = na;
        e *= 1.0 - k * k; lpcs.push(a[1..=i].to_vec()); errs.push(e); if e <= 0.0 { break; }
    }
    (lpcs, errs)
}
pub fn quantize(a: &[f64], prec: u32) -> (Vec<i32>, u32) {
    let cmax = a.iter().fold(0.0f64, |m, &v| m.max(v.abs()));
    if cmax <= 0.0 { return (vec![0; a.len()], 0); }
    let l = cmax.log2().floor() as i32 + 1;
    let shift = (prec as i32 - 1 - l).clamp(0, 20) as u32;
    let lim = (1i64 << 20) as f64;
    let mut e = 0.0; let sc = (1u64 << shift) as f64;
    let c = a.iter().map(|&v| { let t = v * sc + e; let q = t.round().clamp(-lim, lim); e = t - q; q as i32 }).collect();
    (c, shift)
}
pub fn residual(x: &[i64], c: &[i32], sh: u32, out: &mut Vec<i64>) {
    out.clear(); let n = x.len(); let p = c.len();
    for i in 0..n.min(p) { let mut s = 0i64; for j in 0..i { s += c[j] as i64 * x[i - 1 - j]; } out.push(x[i] - (s >> sh)); }
    for i in p..n { let h = &x[i - p..i]; let mut s = 0i64; for j in 0..p { s += c[j] as i64 * h[p - 1 - j]; } out.push(x[i] - (s >> sh)); }
}
pub fn restore(res: &[i64], c: &[i32], sh: u32, out: &mut Vec<i64>) {
    out.clear(); let n = res.len(); let p = c.len();
    for i in 0..n.min(p) { let mut s = 0i64; for j in 0..i { s = s.wrapping_add((c[j] as i64).wrapping_mul(out[i - 1 - j])); } out.push(res[i].wrapping_add(s >> sh)); }
    for i in p..n { let mut s = 0i64; { let h = &out[i - p..i]; for j in 0..p { s = s.wrapping_add((c[j] as i64).wrapping_mul(h[p - 1 - j])); } } out.push(res[i].wrapping_add(s >> sh)); }
}
pub fn cost_est(r: &[i64]) -> u64 { r.iter().map(|&v| (64 - zz(v).leading_zeros()) as u64).sum() }
