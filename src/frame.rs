//! Per-channel frame coding. Modes: 0 = silent (1 byte), 1 = verbatim, 2 = LPC + rANS.
use crate::bits::*;
use crate::entropy::*;
use crate::lpc::*;
use crate::{err, Result, UpaError};

pub struct Analysis { pub est: f64, pub order: usize, pub coefs: Vec<f64> }
pub fn analyze(x: &[i64], window: &[f64], max_order: usize) -> Analysis {
    let n = x.len();
    let tw; let win: &[f64] = if window.len() == n { window } else { tw = tukey(n); &tw };
    let w: Vec<f64> = (0..n).map(|i| x[i] as f64 * win[i]).collect();
    let maxo = max_order.min(n.saturating_sub(1));
    let r = autocorr(&w, maxo);
    if r[0] <= 0.0 { return Analysis { est: 0.0, order: 0, coefs: vec![] }; }
    let (lpcs, errs) = levinson(&r, maxo);
    let nf = n as f64;
    let mut best = (0.5 * nf * (errs[0] / nf).max(1e-12).log2(), 0usize);
    for p in 1..errs.len() { let e = 0.5 * nf * (errs[p] / nf).max(1e-12).log2() + p as f64 * 16.0; if e < best.0 { best = (e, p); } }
    Analysis { est: best.0, order: best.1, coefs: if best.1 > 0 { lpcs[best.1 - 1].clone() } else { vec![] } }
}

pub fn encode_body(x: &[i64], root: Option<[&[i64]; 2]>, window: &[f64], max_order: usize, out: &mut Vec<u8>, bw: &mut BitWriter) { encode_body_v(x, root, window, max_order, out, bw, 0) }
/// Chosen predictor for one frame: root selector/gain, quantised LPC and the zigzagged residual.
pub struct Pred { pub sel: u8, pub cc: i64, pub co: Vec<i32>, pub sh: u32, pub us: Vec<u64> }
/// Residual bit-cost estimate on every step-th sample (full history is still used), for fast candidate ranking.
fn cost_sub(x: &[i64], c: &[i32], sh: u32, step: usize) -> u64 {
    let p = c.len(); let mut t = 0u64; let mut i = p;
    while i < x.len() { let h = &x[i - p..i]; let mut s = 0i64; for j in 0..p { s += c[j] as i64 * h[p - 1 - j]; }
        t += (64 - zz(x[i] - (s >> sh)).leading_zeros()) as u64; i += step; }
    t * step as u64
}
pub fn choose(x: &[i64], root: Option<[&[i64]; 2]>, window: &[f64], max_order: usize) -> Pred {
    let n = x.len();
    let mut sel = 0u8; let mut cc = 0i64; let mut esig: Option<Vec<i64>> = None; let mut an = analyze(x, window, max_order);
    if let Some(rt) = root {
        for k in 0..2 {
            let r = rt[k]; let (mut dot, mut rr) = (0f64, 0f64);
            for i in 0..n { dot += x[i] as f64 * r[i] as f64; rr += r[i] as f64 * r[i] as f64; }
            if rr <= 0.0 { continue; }
            let c = ((dot / rr) * 16384.0).round().clamp(-16777216.0, 16777216.0) as i64;
            if c == 0 { continue; }
            let e: Vec<i64> = (0..n).map(|i| x[i] - ((c * r[i]) >> 14)).collect();
            let a = analyze(&e, window, max_order);
            if a.est + 32.0 < an.est { sel = (k + 1) as u8; cc = c; esig = Some(e); an = a; }
        }
    }
    let sig: &[i64] = match &esig { Some(v) => v, None => x };
    let mut cands: Vec<(Vec<i32>, u32)> = vec![(vec![], 0), (vec![1], 0), (vec![2, -1], 0), (vec![3, -3, 1], 0), (vec![4, -6, 4, -1], 0)];
    if an.order > 0 { cands.push(quantize(&an.coefs, 15)); }
    if max_order > 12 { search_lpc(sig, max_order, &mut cands); }
    let step = if cands.len() > 8 && n >= 512 { STEP.load(std::sync::atomic::Ordering::Relaxed) } else { 1 };
    let mut bcost = u64::MAX; let mut bi = 0;
    if step == 1 && cands.len() > 8 && n >= 512 && PRUNE.load(std::sync::atomic::Ordering::Relaxed) {
        // v1.1 pruned search: rank every candidate on a 1/8 subsample, then exact residual cost on the best 4 only
        let mut sc: Vec<(u64, usize)> = cands.iter().enumerate().map(|(ci, (co, sh))| (cost_sub(sig, co, *sh, 8) + co.len() as u64 * 16, ci)).collect();
        sc.sort_unstable();
        for &(_, ci) in sc.iter().take(4) { let (co, sh) = &cands[ci]; let mut res = Vec::with_capacity(n); residual(sig, co, *sh, &mut res);
            let cost = cost_est(&res) + co.len() as u64 * 16; if cost < bcost { bcost = cost; bi = ci; } }
    } else {
    for (ci, (co, sh)) in cands.iter().enumerate() {
        let cost = if step == 1 { let mut res = Vec::with_capacity(n); residual(sig, co, *sh, &mut res); cost_est(&res) } else { cost_sub(sig, co, *sh, step) } + co.len() as u64 * 16;
        if cost < bcost { bcost = cost; bi = ci; }
    } }
    let (co, sh) = cands.swap_remove(bi);
    let mut res = Vec::with_capacity(n); residual(sig, &co, sh, &mut res);
    let us: Vec<u64> = res.iter().map(|&r| zz(r)).collect();
    Pred { sel, cc, co, sh, us }
}
/// Diagnostics (UPA_STATS=1): per-frame order-0 bounds of the chosen residual, in millibits.
pub static ST_BUCKET: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static ST_GEO: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static ST_N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn stats_on() -> bool { static O: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *O.get_or_init(|| std::env::var("UPA_STATS").is_ok()) }
pub fn residual_stats(us: &[u64]) {
    use std::sync::atomic::Ordering::Relaxed; let n = us.len(); if n == 0 { return; }
    let mut cnt = [0u64; NSYM]; let mut xb = 0f64; let mut sum = 0f64;
    for &u in us { let (s, nb, _) = split(u); cnt[s] += 1; xb += nb as f64; sum += u as f64; }
    let mut h = 0f64; for &c in cnt.iter() { if c > 0 { h -= c as f64 * (c as f64 / n as f64).log2(); } }
    let m = sum / n as f64; let g = if m > 0.0 { let th = m / (1.0 + m); -(n as f64) * (1.0 - th).log2() - sum * th.log2() } else { 0.0 };
    ST_BUCKET.fetch_add(((h + xb) * 1000.0) as u64, Relaxed); ST_GEO.fetch_add((g * 1000.0) as u64, Relaxed); ST_N.fetch_add(n as u64, Relaxed);
}
/// Candidate-ranking subsample step for the v1.1 LPC search (1 = exact).
pub static STEP: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
/// v1.1 pruned LPC candidate search (UPA_EXHAUSTIVE=1 restores the full exact search).
pub static PRUNE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// v1.1 delayed cross-root FIR for Level 2 branches (frame mode 5); UPA_NO_XFIR=1 disables it in the encoder.
/// v1.1 cascaded sign-sign LMS stage after LPC (frame mode 6); UPA_NO_LMS=1 disables it in the encoder.
pub static LMS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub static XFIR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// v: 0 = v1 body (varint coefs, static rANS), 1 = v1.1 packed coefs + static rANS, 2 = v1.1 packed coefs + adaptive-scale rANS.
pub fn write_pred(p: &Pred, out: &mut Vec<u8>, bw: &mut BitWriter, v: u8) {
    out.push(p.sel); if p.sel > 0 { put_uv(out, zz(p.cc)); }
    let co = &p.co; out.push(co.len() as u8);
    if !co.is_empty() { out.push(p.sh as u8);
        if v == 0 { for &c in co { put_uv(out, zz(c as i64)); } }
        else { let w = co.iter().map(|&c| 64 - zz(c as i64).leading_zeros()).max().unwrap_or(0); out.push(w as u8);
            let mut cw = BitWriter::new(); for &c in co { cw.put(zz(c as i64), w); } out.extend(cw.finish()); } }
    if v == 2 { encode_symbols_adapt(&p.us, out, bw); } else { encode_symbols(&p.us, out, bw); }
}
pub fn encode_body_v(x: &[i64], root: Option<[&[i64]; 2]>, window: &[f64], max_order: usize, out: &mut Vec<u8>, bw: &mut BitWriter, v: u8) {
    write_pred(&choose(x, root, window, max_order), out, bw, v)
}

pub fn decode_body<'a>(d: &'a [u8], pos: &mut usize, n: usize, root: Option<[&[i64]; 2]>) -> Result<(Vec<i64>, BitReader<'a>)> { decode_body_v(d, pos, n, root, 0) }
pub fn decode_body_v<'a>(d: &'a [u8], pos: &mut usize, n: usize, root: Option<[&[i64]; 2]>, v: u8) -> Result<(Vec<i64>, BitReader<'a>)> { decode_body_x(d, pos, n, root, v, 0) }
fn decode_body_x<'a>(d: &'a [u8], pos: &mut usize, n: usize, root: Option<[&[i64]; 2]>, v: u8, lms: u16) -> Result<(Vec<i64>, BitReader<'a>)> {
    let sel = byte(d, pos)?; if sel > 2 { return err("bad root selector"); }
    let c = if sel > 0 { unzz(get_uv(d, pos)?) } else { 0 };
    let order = byte(d, pos)? as usize; if order > 32 { return err("bad order"); }
    let mut co = Vec::new(); let mut sh = 0;
    if order > 0 { sh = byte(d, pos)? as u32; if sh > 30 { return err("bad shift"); } 
        if v == 0 { for _ in 0..order { co.push(unzz(get_uv(d, pos)?) as i32); } }
        else { let w = byte(d, pos)? as u32; if w > 33 { return err("bad coef width"); } let nb = (w as usize * order + 7) / 8;
            if *pos + nb > d.len() { return err("coef eof"); } let mut cr = BitReader::new(&d[*pos..*pos + nb]);
            for _ in 0..order { co.push(unzz(cr.get(w)?) as i32); } *pos += nb; } }
    let mut syms = Vec::with_capacity(n); let mut res = Vec::with_capacity(n); let mut br;
    if v == 2 { let (r, k, a0) = decode_adapt(d, pos, n, &mut syms)?; br = BitReader::new(&d[*pos..]);
        let mut us = Vec::with_capacity(n); adapt_restore(&syms, r, k, a0, &mut br, &mut us)?; res.extend(us.into_iter().map(unzz)); }
    else { decode_symbols(d, pos, n, &mut syms)?; br = BitReader::new(&d[*pos..]);
        for &s in &syms { let s = s as usize; let ex = br.get(nbits_of(s))?; res.push(unzz(join(s, ex))); } }
    if lms > 0xff { res = crate::lms::undo(res, (lms & 0xff) as u8)?; } else if lms > 0 { res = lms_undo(&res, lms as u8)?; }
    let mut x = Vec::with_capacity(n); restore(&res, &co, sh, &mut x);
    if sel > 0 {
        let rt = root.ok_or_else(|| UpaError("frame needs root".into()))?; let r = rt[(sel - 1) as usize];
        if r.len() != n { return err("root length"); }
        for i in 0..n { x[i] = x[i].wrapping_add(c.wrapping_mul(r[i]) >> 14); }
    }
    Ok((x, br))
}

pub fn encode_int_frame(x: &[i64], root: Option<[&[i64]; 2]>, window: &[f64], max_order: usize) -> Vec<u8> {
    if x.iter().all(|&v| v == 0) { return vec![0]; }
    let mut best: Vec<u8> = Vec::new();
    let pr = choose(x, root, window, max_order);
    for v in [1u8, 2] { let mut o = vec![v + 2]; let mut bw = BitWriter::new();
        write_pred(&pr, &mut o, &mut bw, v); o.extend(bw.finish());
        if best.is_empty() || o.len() < best.len() { best = o; } }
    let mut best_us: Option<Vec<u64>> = None;
    if LMS.load(std::sync::atomic::Ordering::Relaxed) && x.len() >= 1024 {
        if let Some((o, us)) = encode_lms(&pr) { if o.len() < best.len() { best = o; best_us = Some(us); } } }
    if let (Some(rt), true) = (root, XFIR.load(std::sync::atomic::Ordering::Relaxed)) {
        if let Some((o, us)) = encode_xfir(x, rt, window, max_order) { if o.len() < best.len() { best = o; best_us = Some(us); } } }
    if stats_on() && best.len() < 1 + 4 * x.len() { residual_stats(best_us.as_deref().unwrap_or(&pr.us)); }
    let out = best;
    let verb = 1 + 4 * x.len();
    if out.len() >= verb { let mut o = Vec::with_capacity(verb); o.push(1); for &v in x { o.extend_from_slice(&(v as i32).to_le_bytes()); } return o; }
    out
}
pub fn decode_int_frame(d: &[u8], n: usize, root: Option<[&[i64]; 2]>) -> Result<Vec<i64>> {
    match d.first() {
        Some(0) => Ok(vec![0; n]),
        Some(1) => { if d.len() != 1 + 4 * n { return err("verbatim len"); } Ok((0..n).map(|i| i32::from_le_bytes(d[1 + 4 * i..5 + 4 * i].try_into().unwrap()) as i64).collect()) }
        Some(m @ 2..=4) => { let mut pos = 1; Ok(decode_body_v(d, &mut pos, n, root, *m - 2)?.0) }
        Some(5) => decode_xfir(d, n, root),
        Some(6) => { let mut pos = 1; let p = byte(d, &mut pos)?; if p == 0 || p as usize > LMS_PRESETS.len() { return err("bad lms preset"); } Ok(decode_body_x(d, &mut pos, n, root, 2, p as u16)?.0) }
        Some(7) => { let mut pos = 1; let p = byte(d, &mut pos)?; if p == 0 || p as usize > crate::lms::PRESETS7.len() { return err("bad lms7 preset"); } Ok(decode_body_x(d, &mut pos, n, root, 2, 0x100 | p as u16)?.0) }
        _ => err("bad int frame mode"),
    }
}

/// Bit-exact IEEE f32: per-frame max exponent; integer part I = mantissa >> (emax - e) is LPC/rANS coded,
/// the bits shifted out are stored raw; zero / tiny values use an escape (+0.0 flag or raw 32 bits).
pub fn encode_float_frame(x: &[u32], window: &[f64], max_order: usize) -> Vec<u8> {
    let n = x.len();
    if x.iter().all(|&b| b == 0) { return vec![0]; }
    let verbatim = || { let mut o = Vec::with_capacity(1 + 4 * n); o.push(1); for &b in x { o.extend_from_slice(&b.to_le_bytes()); } o };
    let mut emax = 0u32;
    for &b in x { let e = (b >> 23) & 0xff; if e == 255 || (e == 0 && (b & 0x7fffff) != 0) { return verbatim(); } if e > emax { emax = e; } }
    if emax == 0 { return verbatim(); }
    let mut v = Vec::with_capacity(n);
    for &b in x { let e = (b >> 23) & 0xff; if e == 0 { v.push(0); continue; } let d = emax - e; let m = (b & 0x7fffff) | 0x800000; let i = if d >= 24 { 0 } else { (m >> d) as i64 }; v.push(if b >> 31 == 1 { -i } else { i }); }
    let mut best: Vec<u8> = Vec::new();
    let pr = choose(&v, None, window, max_order); if stats_on() { residual_stats(&pr.us); }
    for vv in [1u8, 2] { let mut out = vec![vv + 2, emax as u8]; let mut bw = BitWriter::new();
    write_pred(&pr, &mut out, &mut bw, vv);
    for (k, &b) in x.iter().enumerate() {
        if v[k] == 0 { if b == 0 { bw.put(0, 1); } else { bw.put(1, 1); bw.put(b as u64, 32); } }
        else { let e = (b >> 23) & 0xff; let d = emax - e; let m = (b & 0x7fffff) | 0x800000; bw.put((m & ((1u32 << d) - 1)) as u64, d); }
    }
    out.extend(bw.finish());
    if best.is_empty() || out.len() < best.len() { best = out; } }
    if best.len() >= 1 + 4 * n { return verbatim(); }
    best
}
pub fn decode_float_frame(d: &[u8], n: usize) -> Result<Vec<u32>> {
    match d.first() {
        Some(0) => Ok(vec![0; n]),
        Some(1) => { if d.len() != 1 + 4 * n { return err("verbatim len"); } Ok((0..n).map(|i| u32::from_le_bytes(d[1 + 4 * i..5 + 4 * i].try_into().unwrap())).collect()) }
        Some(m @ 2..=4) => {
            if d.len() < 2 { return err("float frame"); }
            let emax = d[1] as u32; let mut pos = 2;
            let (v, mut br) = decode_body_v(d, &mut pos, n, None, *m - 2)?;
            let mut out = Vec::with_capacity(n);
            for &vi in &v {
                if vi == 0 { let fl = br.get(1)?; out.push(if fl == 1 { br.get(32)? as u32 } else { 0 }); }
                else {
                    let neg = vi < 0; let i = vi.unsigned_abs(); if i >= 1 << 24 { return err("float int range"); }
                    let lz = 63 - i.leading_zeros(); let dd = 23 - lz; let fr = br.get(dd)?;
                    let m = ((i << dd) | fr) as u32; if emax <= dd { return err("float exponent"); }
                    out.push(((neg as u32) << 31) | ((emax - dd) << 23) | (m & 0x7fffff));
                }
            }
            Ok(out)
        }
        _ => err("bad float frame mode"),
    }
}

fn pack2(mode: u8, a: Vec<u8>, b: Vec<u8>) -> Vec<u8> { let mut o = vec![mode]; put_uv(&mut o, a.len() as u64); o.extend(a); put_uv(&mut o, b.len() as u64); o.extend(b); o }
fn unpack2(d: &[u8]) -> Result<(u8, &[u8], &[u8])> {
    let mut p = 0; let m = byte(d, &mut p)?; let la = get_uv(d, &mut p)? as usize; if p + la > d.len() { return err("root a"); }
    let a = &d[p..p + la]; p += la; let lb = get_uv(d, &mut p)? as usize; if p + lb != d.len() { return err("root b"); }
    Ok((m, a, &d[p..]))
}
/// Level 1 stereo root frame: per-frame choice of L/R, L/S, R/S or M/S.
pub fn encode_root_int(l: &[i64], r: &[i64], window: &[f64], mo: usize) -> Vec<u8> {
    let n = l.len();
    let s: Vec<i64> = (0..n).map(|i| l[i] - r[i]).collect();
    let m: Vec<i64> = (0..n).map(|i| (l[i] + r[i]) >> 1).collect();
    let (el, er, es, em) = (analyze(l, window, mo).est, analyze(r, window, mo).est, analyze(&s, window, mo).est, analyze(&m, window, mo).est);
    let opts = [(el + er, 0u8), (el + es, 1), (er + es, 2), (em + es, 3)];
    let mode = opts.iter().min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)).unwrap().1;
    let (a, b): (&[i64], &[i64]) = match mode { 0 => (l, r), 1 => (l, &s), 2 => (r, &s), _ => (&m, &s) };
    pack2(mode, encode_int_frame(a, None, window, mo), encode_int_frame(b, None, window, mo))
}
pub fn decode_root_int(d: &[u8], n: usize) -> Result<(Vec<i64>, Vec<i64>)> {
    let (mode, fa, fb) = unpack2(d)?;
    let a = decode_int_frame(fa, n, None)?; let b = decode_int_frame(fb, n, None)?;
    Ok(match mode {
        0 => (a, b),
        1 => { let r = (0..n).map(|i| a[i] - b[i]).collect(); (a, r) }
        2 => { let l = (0..n).map(|i| a[i] + b[i]).collect(); (l, a) }
        3 => { let mut l = Vec::with_capacity(n); let mut r = Vec::with_capacity(n);
               for i in 0..n { let mid = (a[i] << 1) | (b[i] & 1); l.push((mid + b[i]) >> 1); r.push((mid - b[i]) >> 1); } (l, r) }
        _ => return err("bad stereo mode"),
    })
}
pub fn encode_root_float(l: &[u32], r: &[u32], window: &[f64], mo: usize) -> Vec<u8> { pack2(0, encode_float_frame(l, window, mo), encode_float_frame(r, window, mo)) }
pub fn decode_root_float(d: &[u8], n: usize) -> Result<(Vec<u32>, Vec<u32>)> { let (_, a, b) = unpack2(d)?; Ok((decode_float_frame(a, n)?, decode_float_frame(b, n)?)) }

/// v1.1 exhaustive search: several analysis windows x a ladder of orders x two precisions, scored by exact residual cost.
pub fn windows(n: usize) -> Vec<Vec<f64>> {
    use std::f64::consts::PI; let nf = (n.max(2) - 1) as f64;
    let tk = |p: f64| -> Vec<f64> { let np = p * nf / 2.0; (0..n).map(|i| { let i = i as f64; let j = nf - i;
        if np <= 0.0 { 1.0 } else if i < np { 0.5 * (1.0 - (PI * i / np).cos()) } else if j < np { 0.5 * (1.0 - (PI * j / np).cos()) } else { 1.0 } }).collect() };
    vec![tk(0.5), tk(0.1), tk(1.0), (0..n).map(|i| { let t = 2.0 * i as f64 / nf - 1.0; 1.0 - t * t }).collect()]
}
pub fn search_lpc(x: &[i64], max_order: usize, cands: &mut Vec<(Vec<i32>, u32)>) {
    let n = x.len(); if n < 64 { return; }
    let ws = windows(n); let maxo = max_order.min(n / 4);
    for w in &ws {
        let wx: Vec<f64> = (0..n).map(|i| x[i] as f64 * w[i]).collect();
        let r = crate::lpc::autocorr(&wx, maxo); if r[0] <= 0.0 { continue; }
        let (lpcs, _) = crate::lpc::levinson(&r, maxo);
        for &o in &[4usize, 8, 12, 16, 20, 24, 32] { if o <= lpcs.len() { for &pr in &[13u32, 15] { cands.push(quantize(&lpcs[o - 1], pr)); } } }
    }
}


// ---------------------------------------------------------------------------------------------------------------
// v1.1 frame mode 5: joint own-history LPC + multi-tap FIR from the Level 1 stereo root (L and R taps 0..K, i.e.
// root[n], root[n-1] .. root[n-K]); Level 2 branches still depend only on the root, never on sibling branches.
// Layout: [5][p][sh][w][p packed own coefs][K+1][shr][wr][2(K+1) packed root coefs][adaptive-scale rANS body].
// ---------------------------------------------------------------------------------------------------------------
fn xcorr(a: &[f64], b: &[f64], m: usize) -> Vec<f64> {
    // c(k) = sum_n a[n] b[n-k], k in -m..=m, stored at index k+m
    let n = a.len(); let mut c = vec![0f64; 2 * m + 1];
    for k in 0..=m { let (mut s1, mut s2) = (0f64, 0f64); for i in k..n { s1 += a[i] * b[i - k]; s2 += a[i - k] * b[i]; } c[m + k] = s1; c[m - k] = s2; }
    c
}
fn cholesky_solve(g: &mut Vec<f64>, h: &[f64], d: usize) -> Option<Vec<f64>> {
    for i in 0..d { for j in 0..=i { let mut s = g[i * d + j]; for k in 0..j { s -= g[i * d + k] * g[j * d + k]; }
        if i == j { if s <= 0.0 { return None; } g[i * d + i] = s.sqrt(); } else { g[i * d + j] = s / g[j * d + j]; } } }
    let mut y = vec![0f64; d]; for i in 0..d { let mut s = h[i]; for k in 0..i { s -= g[i * d + k] * y[k]; } y[i] = s / g[i * d + i]; }
    let mut x = vec![0f64; d]; for i in (0..d).rev() { let mut s = y[i]; for k in i + 1..d { s -= g[k * d + i] * x[k]; } x[i] = s / g[i * d + i]; }
    if x.iter().all(|v| v.is_finite()) { Some(x) } else { None }
}
/// Root FIR contribution for sample i (unshifted sum).
#[inline] fn root_sum(l: &[i64], r: &[i64], bl: &[i32], br: &[i32], i: usize) -> i64 {
    let k1 = bl.len().min(i + 1); let mut s = 0i64;
    for j in 0..k1 { s = s.wrapping_add((bl[j] as i64).wrapping_mul(l[i - j])).wrapping_add((br[j] as i64).wrapping_mul(r[i - j])); }
    s
}
fn pack_coefs(out: &mut Vec<u8>, co: &[i32]) {
    let w = co.iter().map(|&c| 64 - zz(c as i64).leading_zeros()).max().unwrap_or(0); out.push(w as u8);
    let mut cw = BitWriter::new(); for &c in co { cw.put(zz(c as i64), w); } out.extend(cw.finish());
}
fn unpack_coefs(d: &[u8], pos: &mut usize, k: usize) -> Result<Vec<i32>> {
    let w = byte(d, pos)? as u32; if w > 33 { return err("bad coef width"); } let nb = (w as usize * k + 7) / 8;
    if *pos + nb > d.len() { return err("coef eof"); } let mut cr = BitReader::new(&d[*pos..*pos + nb]);
    let mut v = Vec::with_capacity(k); for _ in 0..k { v.push(unzz(cr.get(w)?) as i32); } *pos += nb; Ok(v)
}
pub fn encode_xfir(x: &[i64], rt: [&[i64]; 2], window: &[f64], max_order: usize) -> Option<(Vec<u8>, Vec<u64>)> {
    // Cascade: own LPC A (chosen as usual), then FIR taps on the root whitened by the SAME filter, f = root - A(root),
    // predicting e = x - A(x). Whitening keeps the normal equations well conditioned; the decoder recomputes f exactly.
    let n = x.len(); if n < 256 { return None; }
    let (l, r) = (rt[0], rt[1]); if l.len() != n || r.len() != n { return None; }
    let pr = choose(x, None, window, max_order); let (co, sh) = (pr.co, pr.sh);
    let mut e = Vec::with_capacity(n); residual(x, &co, sh, &mut e);
    let mut fl = Vec::with_capacity(n); residual(l, &co, sh, &mut fl);
    let mut fr = Vec::with_capacity(n); residual(r, &co, sh, &mut fr);
    let (ef, lf, rf): (Vec<f64>, Vec<f64>, Vec<f64>) = (e.iter().map(|&v| v as f64).collect(), fl.iter().map(|&v| v as f64).collect(), fr.iter().map(|&v| v as f64).collect());
    let ks: &[usize] = if n >= 8192 { &[16, 8, 4, 2, 0] } else { &[8, 4, 2, 0] };
    let m = ks[0];
    let cll = xcorr(&lf, &lf, m); let crr = xcorr(&rf, &rf, m); let clr = xcorr(&lf, &rf, m); let cel = xcorr(&ef, &lf, m); let cer = xcorr(&ef, &rf, m);
    let base = cost_est(&e);
    let mut best: Option<(u64, Vec<i32>, Vec<i32>, u32)> = None;
    for &k in ks {
        let d = 2 * (k + 1); let mut g = vec![0f64; d * d]; let mut h = vec![0f64; d];
        // feature u: (sig, lag) with sig 0 = fl, 1 = fr ; G = sum f_a[n-i] f_b[n-j] = c_ab(j-i) ; h = sum e[n] f_b[n-j] = c_eb(j)
        let fe = |u: usize| (u / (k + 1), (u % (k + 1)) as i64);
        let cab = |a: usize, b: usize, kk: i64| -> f64 { let idx = |q: i64| (m as i64 + q) as usize; match (a, b) { (0, 0) => cll[idx(kk)], (1, 1) => crr[idx(kk)], (0, 1) => clr[idx(kk)], _ => clr[idx(-kk)] } };
        for uu in 0..d { let (a, i) = fe(uu); h[uu] = if a == 0 { cel[(m as i64 + i) as usize] } else { cer[(m as i64 + i) as usize] };
            for vv in 0..d { let (b, j) = fe(vv); g[uu * d + vv] = cab(a, b, j - i); } }
        let tr: f64 = (0..d).map(|i| g[i * d + i]).sum::<f64>() / d as f64; if !(tr > 0.0) { continue; }
        for i in 0..d { g[i * d + i] += tr * 1e-7; }
        let w = match cholesky_solve(&mut g, &h, d) { Some(w) => w, None => continue };
        let (rq, shr) = quantize(&w, 15); let (bl, br) = (rq[..=k].to_vec(), rq[k + 1..].to_vec());
        let mut cost = (d as u64) * 16 + 24;
        for i in 0..n { cost += (64 - zz(e[i].wrapping_sub(root_sum(&fl, &fr, &bl, &br, i) >> shr)).leading_zeros()) as u64; }
        if best.as_ref().map_or(true, |b| cost < b.0) { best = Some((cost, bl, br, shr)); }
    }
    let (cost, bl, br, shr) = best?; if cost >= base { return None; }
    let us: Vec<u64> = (0..n).map(|i| zz(e[i].wrapping_sub(root_sum(&fl, &fr, &bl, &br, i) >> shr))).collect();
    let mut o = vec![5u8, co.len() as u8, sh as u8]; pack_coefs(&mut o, &co);
    o.push(bl.len() as u8); o.push(shr as u8); let mut rc = bl.clone(); rc.extend_from_slice(&br); pack_coefs(&mut o, &rc);
    let mut bw = BitWriter::new(); encode_symbols_adapt(&us, &mut o, &mut bw); o.extend(bw.finish());
    Some((o, us))
}
pub fn decode_xfir(d: &[u8], n: usize, root: Option<[&[i64]; 2]>) -> Result<Vec<i64>> {
    let rt = root.ok_or_else(|| UpaError("frame needs root".into()))?; let (l, r) = (rt[0], rt[1]);
    if l.len() != n || r.len() != n { return err("root length"); }
    let mut pos = 1; let p = byte(d, &mut pos)? as usize; if p > 32 { return err("bad order"); }
    let sh = byte(d, &mut pos)? as u32; if sh > 30 { return err("bad shift"); }
    let co = unpack_coefs(d, &mut pos, p)?;
    let k1 = byte(d, &mut pos)? as usize; if k1 == 0 || k1 > 33 { return err("bad root taps"); }
    let shr = byte(d, &mut pos)? as u32; if shr > 30 { return err("bad root shift"); }
    let rc = unpack_coefs(d, &mut pos, 2 * k1)?; let (bl, br) = rc.split_at(k1);
    let mut syms = Vec::with_capacity(n.min(1 << 20));
    let (ra, ka, a0) = decode_adapt(d, &mut pos, n, &mut syms)?; let mut bits = BitReader::new(&d[pos..]);
    let mut us = Vec::with_capacity(n.min(1 << 20)); adapt_restore(&syms, ra, ka, a0, &mut bits, &mut us)?;
    let mut fl = Vec::with_capacity(n); residual(l, &co, sh, &mut fl); let mut fr = Vec::with_capacity(n); residual(r, &co, sh, &mut fr);
    let res: Vec<i64> = (0..n).map(|i| unzz(us[i]).wrapping_add(root_sum(&fl, &fr, bl, br, i) >> shr)).collect();
    let mut x = Vec::with_capacity(n); restore(&res, &co, sh, &mut x); Ok(x)
}


// ---------------------------------------------------------------------------------------------------------------
// v1.1 frame mode 6: LPC + cascaded integer sign-sign LMS on the LPC residual, zero side info beyond a preset byte.
// Layout: [6][preset][mode-4 body]. Weights are Q14 i64, reset every frame; every op is exact integer arithmetic.
// ---------------------------------------------------------------------------------------------------------------
/// (taps, mu) per stage, applied in order on the LPC residual.
pub const LMS_PRESETS: [&[(usize, i64)]; 6] = [&[(16, 16)], &[(32, 6)], &[(32, 6), (16, 24)], &[(256, 1), (16, 16)], &[(8, 48)], &[(256, 1), (32, 6), (4, 64)]];
const LMS_SH: u32 = 14;
#[inline] fn sg(v: i64) -> i64 { (v > 0) as i64 - (v < 0) as i64 }
fn lms_stage(inp: &[i64], taps: usize, mu: i64, undo: bool) -> Vec<i64> {
    // buf holds the stage *input* signal with a zero prefix; w[j] pairs with buf[i + j] (j = taps-1 is the newest sample)
    let n = inp.len(); let mut buf = vec![0i64; taps + n]; let mut w = vec![0i64; taps]; let mut out = vec![0i64; n];
    for i in 0..n {
        let h = &buf[i..i + taps]; let mut s = 0i64; for j in 0..taps { s = s.wrapping_add(w[j].wrapping_mul(h[j])); }
        let p = s >> LMS_SH;
        let (x_in, e) = if undo { let e = inp[i]; (e.wrapping_add(p), e) } else { let x = inp[i]; (x, x.wrapping_sub(p)) };
        out[i] = if undo { x_in } else { e };
        let se = sg(e) * mu; if se != 0 { for j in 0..taps { w[j] = w[j].wrapping_add(se * sg(h[j])); } }
        buf[i + taps] = x_in;
    }
    out
}
pub fn lms_apply(e1: &[i64], preset: u8) -> Vec<i64> { let mut t = e1.to_vec(); for &(k, mu) in LMS_PRESETS[preset as usize - 1] { t = lms_stage(&t, k, mu, false); } t }
pub fn lms_undo(e2: &[i64], preset: u8) -> Result<Vec<i64>> {
    if preset == 0 || preset as usize > LMS_PRESETS.len() { return err("bad lms preset"); }
    let mut t = e2.to_vec(); for &(k, mu) in LMS_PRESETS[preset as usize - 1].iter().rev() { t = lms_stage(&t, k, mu, true); } Ok(t)
}
fn encode_lms(pr: &Pred) -> Option<(Vec<u8>, Vec<u64>)> {
    let e1: Vec<i64> = pr.us.iter().map(|&u| unzz(u)).collect();
    let base: u64 = pr.us.iter().map(|&u| (64 - u.leading_zeros()) as u64).sum();
    let mut best: Option<(u64, u8, Vec<i64>)> = None;
    let long_ok = e1.len() >= 4096; let n = e1.len();
    // v1.1 second pass: presets sharing a first stage reuse its output (the 256-tap stage runs once, not twice)
    let mut memo: Vec<((usize, u32, i16), Vec<i64>)> = Vec::new();
    for p in 1..=crate::lms::PRESETS7.len() as u8 {
        let st = crate::lms::PRESETS7[p as usize - 1];
        if !long_ok && st[0].0 > 32 { continue; }
        let first = match memo.iter().position(|m| m.0 == st[0]) { Some(i) => i, None => { let mut o = vec![0i64; n]; crate::lms::stage(&e1, &mut o, st[0].0, st[0].1, st[0].2, false); memo.push((st[0], o)); memo.len() - 1 } };
        let mut t = memo[first].1.clone(); let mut o = vec![0i64; n];
        for &(k, sh, mu) in &st[1..] { crate::lms::stage(&t, &mut o, k, sh, mu, false); std::mem::swap(&mut t, &mut o); }
        let c = cost_est(&t) + 8;
        if c < base && best.as_ref().map_or(true, |b| c < b.0) { best = Some((c, p, t)); }
    }
    let (_, p, e2) = best?;
    let q = Pred { sel: pr.sel, cc: pr.cc, co: pr.co.clone(), sh: pr.sh, us: e2.iter().map(|&v| zz(v)).collect() };
    let mut o = vec![7u8, p]; let mut bw = BitWriter::new(); write_pred(&q, &mut o, &mut bw, 2); o.extend(bw.finish());
    Some((o, q.us))
}
