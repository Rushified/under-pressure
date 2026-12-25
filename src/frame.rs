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
        Some(8) => err("stateful frame outside a segment chain"),
        Some(10) => { let (k, inner, rs) = unwrap_wasted(d, n, root)?; let rr = rs.as_ref().map(|r| [&r[0][..], &r[1][..]]);
            Ok(decode_int_frame(inner, n, rr)?.into_iter().map(|v| v.wrapping_shl(k)).collect()) }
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
        Some(9) => err("stateful float frame outside a segment chain"),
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
/// v2.3.1 (profile 0x04): float stereo root whose substreams are mode-9 float chains (one Ctx per substream, reset per
/// segment). Non-mode-9 substream frames decode statelessly, so 0x01-0x03 float roots decode identically through this path.
pub fn decode_root_float_ctx(d: &[u8], n: usize, ca: &mut Ctx, cb: &mut Ctx) -> Result<(Vec<u32>, Vec<u32>)> {
    let (m, a, b) = unpack2(d)?; if m != 0 { return err("bad float stereo mode"); }
    Ok((decode_float_frame_ctx(a, n, ca)?, decode_float_frame_ctx(b, n, cb)?))
}
/// v2.3.1 float stereo root as two mode-9 float chains (pair or downmix root; L/R kept separate, mode byte 0).
pub fn encode_root_float_chain(l: &[u32], r: &[u32], fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> {
    let fa = encode_float_chain(l, fs, window, mo, presets); let fb = encode_float_chain(r, fs, window, mo, presets);
    fa.into_iter().zip(fb).map(|(x, y)| pack2(0, x, y)).collect()
}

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
    let long_ok = e1.len() >= 1024; let n = e1.len();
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


// ---------------------------------------------------------------------------------------------------------------
// v1.1 frame mode 8: stateful continuation frames. State lives only inside one (branch, 1 s segment) chain and is
// reset at every segment boundary, so random access and Level 2 branch independence are unchanged.
// Carried: warm LPC history (last 32 samples), LPC coefficient reuse, continuous SIMD sign-LMS weights + history,
// rANS table reuse and the adaptive-scale accumulator.
// Layout: [8][flags: b0 reuse coefs, b1 reuse table, b2 carry adapt state, b4-7 LMS preset (0 = none)]
//         [sel][cc?][order sh w coefs]? [r|k<<4] [mean varint]? [lo hi nibbles]? [rans len][rans][raw bits]
// Any non-mode-8 frame resets the carried state (history is still updated).
// ---------------------------------------------------------------------------------------------------------------
pub const HIST: usize = 32;
#[derive(Default, Clone, Debug)]
pub struct Ctx { pub hist: Vec<i64>, pub rh: [Vec<i64>; 2], pub lms: Option<(u8, Vec<crate::lms::St>)>, pub table: Option<Vec<u32>>, pub coefs: Option<(Vec<i32>, u32)>, pub adapt: Option<u64>, pub sp: Option<Box<crate::sparse::SpState>> }
fn tail(v: &mut Vec<i64>, x: &[i64]) { if x.len() >= HIST { *v = x[x.len() - HIST..].to_vec(); } else { v.extend_from_slice(x); let k = v.len().saturating_sub(HIST); v.drain(..k); } }
impl Ctx {
    pub fn reset_state(&mut self) { self.lms = None; self.table = None; self.coefs = None; self.adapt = None; }
    pub fn push_hist(&mut self, x: &[i64], root: Option<[&[i64]; 2]>) {
        tail(&mut self.hist, x);
        match root { Some(r) => { tail(&mut self.rh[0], r[0]); tail(&mut self.rh[1], r[1]); } None => { self.rh[0].clear(); self.rh[1].clear(); } }
    }
}
/// Pre-root-prediction history for the current frame's root selector/gain.
fn sig_hist(ctx: &Ctx, sel: u8, cc: i64) -> Vec<i64> {
    if sel == 0 { return ctx.hist.clone(); }
    let r = &ctx.rh[(sel - 1) as usize]; let l = ctx.hist.len().min(r.len()); let h = &ctx.hist[ctx.hist.len() - l..]; let r = &r[r.len() - l..];
    (0..l).map(|i| h[i].wrapping_sub(cc.wrapping_mul(r[i]) >> 14)).collect()
}
fn residual_w(h: &[i64], x: &[i64], c: &[i32], sh: u32) -> Vec<i64> {
    let hl = h.len(); let p = c.len(); let mut b = Vec::with_capacity(hl + x.len()); b.extend_from_slice(h); b.extend_from_slice(x);
    (0..x.len()).map(|i| { let idx = hl + i; let m = p.min(idx); let mut s = 0i64; for j in 0..m { s = s.wrapping_add((c[j] as i64).wrapping_mul(b[idx - 1 - j])); } x[i].wrapping_sub(s >> sh) }).collect()
}
fn restore_w(h: &[i64], res: &[i64], c: &[i32], sh: u32) -> Vec<i64> {
    let hl = h.len(); let p = c.len(); let mut b = Vec::with_capacity(hl + res.len()); b.extend_from_slice(h);
    // v2.4 P3: warm-up samples (fewer than p predecessors) use the generic loop; the rest a fixed-length window dot with reversed
    // coefficients (wrapping sums are order-independent, so the result is identical) that the compiler can unroll.
    let i0 = p.saturating_sub(hl).min(res.len());
    for i in 0..i0 { let idx = hl + i; let m = p.min(idx); let mut s = 0i64; for j in 0..m { s = s.wrapping_add((c[j] as i64).wrapping_mul(b[idx - 1 - j])); } b.push(res[i].wrapping_add(s >> sh)); }
    if std::env::var_os("UPA_NO_RESTFIX").is_none() {
        macro_rules! fixed { ($($n:literal)*) => { match p { $($n => { restore_fixed::<$n>(&mut b, hl, &res[i0..], c, sh); return b.split_off(hl); })* _ => {} } } }
        fixed!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 32);
    }
    let cr: Vec<i64> = c.iter().rev().map(|&x| x as i64).collect();
    for i in i0..res.len() { let idx = hl + i; let w = &b[idx - p..idx]; let s = w.iter().zip(&cr).fold(0i64, |s, (x, k)| s.wrapping_add(k.wrapping_mul(*x))); b.push(res[i].wrapping_add(s >> sh)); }
    b.split_off(hl)
}
/// v2.4 P3 step 4+: restore with compile-time order, pre-resized buffer, and 4-way accumulator tree (bit-identical).
#[inline(always)]
fn restore_fixed<const P: usize>(b: &mut Vec<i64>, hl: usize, res: &[i64], c: &[i32], sh: u32) {
    let mut cr = [0i64; P]; for j in 0..P { cr[j] = c[P - 1 - j] as i64; }
    let base = b.len(); let n = res.len();
    b.resize(base + n, 0);
    let bp = b.as_mut_ptr();
    unsafe {
        for i in 0..n {
            let w = bp.add(base + i - P);
            let (mut s0, mut s1, mut s2, mut s3) = (0i64, 0i64, 0i64, 0i64);
            let mut j = 0;
            while j + 4 <= P {
                s0 = s0.wrapping_add(cr[j].wrapping_mul(*w.add(j)));
                s1 = s1.wrapping_add(cr[j + 1].wrapping_mul(*w.add(j + 1)));
                s2 = s2.wrapping_add(cr[j + 2].wrapping_mul(*w.add(j + 2)));
                s3 = s3.wrapping_add(cr[j + 3].wrapping_mul(*w.add(j + 3)));
                j += 4;
            }
            while j < P { s0 = s0.wrapping_add(cr[j].wrapping_mul(*w.add(j))); j += 1; }
            let s = s0.wrapping_add(s1).wrapping_add(s2.wrapping_add(s3));
            *bp.add(base + i) = (*res.get_unchecked(i)).wrapping_add(s >> sh);
        }
    }
    let _ = hl;
}
fn coef_width(co: &[i32]) -> u32 { co.iter().map(|&c| 64 - zz(c as i64).leading_zeros()).max().unwrap_or(0) }
/// Segment-chain stateful coding (mode 8) on/off; UPA_NO_STATEFUL=1 restores per-frame independent coding.
pub static STATEFUL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// UPA_ST_PRESETS=1,2,.. (comma list of LMS cascade presets 1..=8): explicit env override of the --level preset ceiling.
pub fn env_presets() -> Option<Vec<u8>> {
    static P: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    P.get_or_init(|| std::env::var("UPA_ST_PRESETS").ok().map(|s| s.split(',').filter_map(|t| t.trim().parse().ok()).filter(|&p: &u8| p >= 1 && p as usize <= crate::lms::PRESETS7.len()).collect())).clone()
}
/// Encode one (branch, segment) chain of frames. x / root cover the whole segment.
/// presets = LMS cascade presets searched for the chain (see Level::lms_presets).
/// v1.2 wasted-LSB detection: number of trailing zero bits common to every sample (0 if all zero or none).
pub fn wasted_bits(x: &[i64]) -> u32 { let o = x.iter().fold(0u64, |a, &v| a | v as u64); if o == 0 { 0 } else { o.trailing_zeros().min(23) } }
/// Encode one (branch, segment) chain. v1.2: when every sample of the chain has k >= 1 common trailing zero bits, the chain
/// is coded on x >> k (with the root predictor input also >> k) and every frame is wrapped as [10][k][inner frame].
pub fn encode_chain(x: &[i64], root: Option<[&[i64]; 2]>, fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> {
    let normal = encode_chain_w(x, root, fs, window, mo, presets);
    // R6 (0x04): sparse-value mode 12, kept only when the whole chain codes smaller
    if SPARSE.load(std::sync::atomic::Ordering::Relaxed) { if let Some(v) = crate::sparse::table(x) {
        let sp = crate::sparse::encode_chain(x, fs, v); let sz = |f: &Vec<Vec<u8>>| f.iter().map(|b| b.len()).sum::<usize>();
        if sz(&sp) < sz(&normal) { return sp; } } }
    normal
}
/// R6 sparse-value mode on/off (UPA_NO_SPARSE=1 disables it in the encoder; decoders always accept mode 12 in 0x04).
pub static SPARSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
fn encode_chain_w(x: &[i64], root: Option<[&[i64]; 2]>, fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> {
    let k = wasted_bits(x);
    if k == 0 || !WASTED.load(std::sync::atomic::Ordering::Relaxed) { return encode_chain_p(x, root, fs, window, mo, presets); }
    let xs: Vec<i64> = x.iter().map(|&v| v >> k).collect();
    let rs: Option<[Vec<i64>; 2]> = root.map(|r| [r[0].iter().map(|&v| v >> k).collect(), r[1].iter().map(|&v| v >> k).collect()]);
    let rr = rs.as_ref().map(|r| [&r[0][..], &r[1][..]]);
    encode_chain_p(&xs, rr, fs, window, mo, presets).into_iter().map(|f| { let mut o = Vec::with_capacity(f.len() + 2); o.push(10u8); o.push(k as u8); o.extend(f); o }).collect()
}
/// v1.2 wasted-LSB shift on/off (UPA_NO_WASTED=1 disables it in the encoder).
pub static WASTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
fn unwrap_wasted<'a>(d: &'a [u8], n: usize, root: Option<[&[i64]; 2]>) -> Result<(u32, &'a [u8], Option<[Vec<i64>; 2]>)> {
    if d.len() < 3 { return err("wasted-bits frame"); } let k = d[1] as u32; if k == 0 || k > 23 || d[2] == 10 { return err("bad wasted-bits shift"); }
    let rs = match root { Some(r) => { if r[0].len() != n || r[1].len() != n { return err("root length"); } Some([r[0].iter().map(|&v| v >> k).collect(), r[1].iter().map(|&v| v >> k).collect()]) } None => None };
    Ok((k, &d[2..], rs))
}
pub fn encode_chain_p(x: &[i64], root: Option<[&[i64]; 2]>, fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> {
    use std::sync::atomic::Ordering::Relaxed;
    let n = x.len(); let nfr = (n + fs - 1) / fs;
    let rs = |a: usize, e: usize| root.map(|r| [&r[0][a..e], &r[1][a..e]]);
    if !STATEFUL.load(Relaxed) || x.iter().all(|&v| v == 0) {
        return (0..nfr).map(|k| { let a = k * fs; let e = (a + fs).min(n); encode_int_frame(&x[a..e], rs(a, e), window, mo) }).collect();
    }
    // pass 1: per-frame LPC choice, warm-history residual, coefficient reuse
    let mut ctx = Ctx::default(); let mut e1: Vec<i64> = Vec::with_capacity(n);
    let mut meta: Vec<(u8, i64, Option<(Vec<i32>, u32)>, Option<(u8, Vec<Vec<i32>>)>)> = Vec::with_capacity(nfr);
    let jx_taps = jx_k();
    for k in 0..nfr {
        let a = k * fs; let e = (a + fs).min(n); let xf = &x[a..e]; let rf = rs(a, e);
        let pr = choose(xf, rf, window, mo);
        let sig: Vec<i64> = match (rf, pr.sel) { (Some(r), s) if s > 0 => { let r = r[(s - 1) as usize]; (0..xf.len()).map(|i| xf[i].wrapping_sub(pr.cc.wrapping_mul(r[i]) >> 14)).collect() } _ => xf.to_vec() };
        let hs = sig_hist(&ctx, pr.sel, pr.cc);
        let mut res = residual_w(&hs, &sig, &pr.co, pr.sh); let mut own = Some((pr.co.clone(), pr.sh));
        if let Some((pc, psh)) = &ctx.coefs { let rp = residual_w(&hs, &sig, pc, *psh);
            if cost_est(&rp) <= cost_est(&res) + pr.co.len() as u64 * coef_width(&pr.co) as u64 + 24 { res = rp; own = None; } }
        if let Some(o) = &own { ctx.coefs = Some(o.clone()); }
        // v2.3.1 round 3 (0x04): joint own-LPC + cross-channel FIR ("JX"). Least-squares solve of own lags 1..p together with
        // the root/partner channel's lags 0..K-1 (current sample included), kept when it beats the per-frame selector/gain path.
        let (mut sel, mut cc, mut xinfo) = (pr.sel, pr.cc, None);
        if let (Some(r), true) = (rf, jx_taps > 0) {
            let cur = cost_est(&res) + own.as_ref().map_or(0, |(c, _)| c.len() as u64 * coef_width(c) as u64 + 16);
            let mut best: Option<(u64, Vec<i64>, Vec<i32>, u32, u8, Vec<Vec<i32>>)> = None;
            let nx = if std::ptr::eq(r[0].as_ptr(), r[1].as_ptr()) { 1 } else { 2 };
            let p = pr.co.len().clamp(8, 32);
            // xsel 1 / 2: one root channel; xsel 3 (R4): both root channels (L2 channels of surround / spatial files)
            let opts: &[u8] = if nx == 2 { &[1, 2, 3] } else { &[1] };
            for &xs in opts { let ids: Vec<usize> = if xs == 3 { vec![0, 1] } else { vec![xs as usize - 1] };
                let ax: Vec<(&[i64], &[i64])> = ids.iter().map(|&q| (&ctx.rh[q][..], r[q])).collect();
                let k = if xs == 3 { (jx_taps / 2).max(4) } else { jx_taps };
                if let Some((co2, d2, sh2)) = solve_joint(&ctx.hist, xf, &ax, p, k) {
                    let xa: Vec<JxAux> = ids.iter().zip(&d2).map(|(&q, d)| (&ctx.rh[q][..], r[q], &d[..])).collect();
                    let res2 = residual_jx(&ctx.hist, xf, &co2, sh2, &xa);
                    let c2 = cost_est(&res2) + co2.len() as u64 * coef_width(&co2) as u64 + d2.iter().map(|d| d.len() as u64 * coef_width(d) as u64).sum::<u64>() + 40;
                    if c2 < cur && best.as_ref().map_or(true, |b| c2 < b.0) { best = Some((c2, res2, co2, sh2, xs, d2)); } } }
            if let Some((_, r2, co2, sh2, xs, d2)) = best { res = r2; own = Some((co2.clone(), sh2)); ctx.coefs = Some((co2, sh2)); sel = 0; cc = 0; xinfo = Some((xs, d2)); }
        }
        meta.push((sel, cc, own, xinfo)); e1.extend(res); ctx.push_hist(xf, rf);
    }
    // pass 2: one continuous LMS cascade over the whole segment (== frame-by-frame with carried state)
    let mut best: (u64, u8, Vec<i64>) = (cost_est(&e1), 0, Vec::new());
    let mut memo: Vec<((usize, u32, i16), Vec<i64>)> = Vec::new();
    for &p in presets {
        let st = crate::lms::PRESETS7[p as usize - 1];
        let first = match memo.iter().position(|m| m.0 == st[0]) { Some(i) => i, None => { let mut o = vec![0i64; n]; crate::lms::stage(&e1, &mut o, st[0].0, st[0].1, st[0].2, false); memo.push((st[0], o)); memo.len() - 1 } };
        let mut t = memo[first].1.clone(); let mut o = vec![0i64; n];
        for &(k, sh, mu) in &st[1..] { crate::lms::stage(&t, &mut o, k, sh, mu, false); std::mem::swap(&mut t, &mut o); }
        let c = cost_est(&t); if c < best.0 { best = (c, p, t); }
    }
    drop(memo);
    let preset = best.1; let e2 = if preset == 0 { e1 } else { best.2 };
    // pass 3: entropy coding with carried adaptive state and table reuse
    let mut tab: Option<Vec<u32>> = None; let mut ast: Option<u64> = None; let mut out = Vec::with_capacity(nfr);
    for k in 0..nfr {
        let a = k * fs; let e = (a + fs).min(n);
        let us: Vec<u64> = e2[a..e].iter().map(|&v| zz(v)).collect(); if stats_on() { residual_stats(&us); }
        let (sel, cc, own, xinfo) = &meta[k];
        let (a0, carry, mean) = match ast { Some(s) => (s, true, 0), None => { let m = (us.iter().map(|&u| u.min(1 << 40)).sum::<u64>() / us.len().max(1) as u64).min((1 << 40) - 1); (m << 4, false, m) } };
        let (r, kk) = adapt_search_raw(&us, a0); let (vs, ss, afin) = adapt_split_raw(&us, r, kk, a0);
        let (lo, qs, cnt) = qtable(&vs); let fo = freqs(lo, &qs);
        let own_bits = table_cost(&cnt, &fo).unwrap_or(f64::MAX) + 8.0 * table_bytes(&qs) as f64;
        let reuse_t = tab.as_ref().and_then(|f| table_cost(&cnt, f)).map_or(false, |b| b < own_bits);
        let flags = (own.is_none() as u8) | ((reuse_t as u8) << 1) | ((carry as u8) << 2) | ((xinfo.is_some() as u8) << 3) | (preset << 4);
        let mut o = vec![8u8, flags, *sel]; if *sel > 0 { put_uv(&mut o, zz(*cc)); }
        if let Some((co, sh)) = own { o.push(co.len() as u8); if !co.is_empty() { o.push(*sh as u8); pack_coefs(&mut o, co); } }
        if let Some((xs, d2)) = xinfo { o.push(*xs); o.push(d2[0].len() as u8); for d in d2 { pack_coefs(&mut o, d); } }
        o.push((r | (kk << 4)) as u8); if !carry { put_uv(&mut o, mean); }
        if !reuse_t { write_table(&mut o, lo, &qs); tab = Some(fo); }
        rans_encode(&vs, tab.as_ref().unwrap(), &mut o);
        let mut bw = BitWriter::new(); for i in 0..vs.len() { let (_, nb, ex) = split(vs[i]); bw.put(ex, nb); bw.put(us[i] & ((1u64 << ss[i]) - 1), ss[i]); }
        o.extend(bw.finish()); ast = Some(afin); out.push(o);
    }
    out
}
/// UPA_NO_FUSE=1: separate rANS and adapt loops (pre-P3-step-5 path, same output).
fn fuse_off() -> bool { static F: std::sync::OnceLock<bool> = std::sync::OnceLock::new(); *F.get_or_init(|| std::env::var_os("UPA_NO_FUSE").is_some()) }
fn decode_st(d: &[u8], n: usize, root: Option<[&[i64]; 2]>, ctx: &mut Ctx) -> Result<Vec<i64>> {
    let mut pos = 1; let fl = byte(d, &mut pos)?; let preset = fl >> 4;
    if preset as usize > crate::lms::PRESETS7.len() { return err("bad stateful flags"); } // b3 = JX cross FIR (0x04)
    let sel = byte(d, &mut pos)?; if sel > 2 { return err("bad root selector"); }
    let cc = if sel > 0 { unzz(get_uv(d, &mut pos)?) } else { 0 };
    let (co, sh) = if fl & 1 != 0 { ctx.coefs.clone().ok_or_else(|| UpaError("no coefs to reuse".into()))? } else {
        let order = byte(d, &mut pos)? as usize; if order > 32 { return err("bad order"); }
        if order == 0 { (vec![], 0) } else { let sh = byte(d, &mut pos)? as u32; if sh > 30 { return err("bad shift"); } (unpack_coefs(d, &mut pos, order)?, sh) } };
    let jx = if fl & 8 != 0 { if fl & 1 != 0 || sel != 0 { return err("bad JX frame"); } let xs = byte(d, &mut pos)?; let k = byte(d, &mut pos)? as usize;
        if xs == 0 || xs > 3 || k == 0 || k > 32 { return err("bad JX params"); } let na = if xs == 3 { 2 } else { 1 };
        let mut ds = Vec::with_capacity(na); for _ in 0..na { ds.push(unpack_coefs(d, &mut pos, k)?); } Some((xs, ds)) } else { None };
    let p = byte(d, &mut pos)? as u32; let (r, k) = (p & 15, p >> 4); if r == 0 || r > 12 { return err("bad adapt param"); }
    let a0 = if fl & 4 != 0 { ctx.adapt.ok_or_else(|| UpaError("no adapt state".into()))? } else { let m = get_uv(d, &mut pos)?; if m >= 1 << 40 { return err("bad adapt mean"); } m << 4 };
    let f = if fl & 2 != 0 { ctx.table.clone().ok_or_else(|| UpaError("no table to reuse".into()))? } else { read_table(d, &mut pos)? };
    let (mut t, afin) = if fuse_off() { let mut syms = Vec::with_capacity(n); rans_decode(d, &mut pos, n, &f, &mut syms)?;
        let mut us = Vec::with_capacity(n); let mut br = BitReader::new(&d[pos..]); let af = adapt_restore_raw(&syms, r, k, a0, &mut br, &mut us)?;
        (us.into_iter().map(unzz).collect(), af) } else { rans_adapt_decode_i64(d, &mut pos, n, &f, r, k, a0)? };
    ctx.table = Some(f); ctx.adapt = Some(afin); ctx.coefs = Some((co.clone(), sh));
    if preset > 0 {
        let st = crate::lms::PRESETS7[preset as usize - 1];
        if ctx.lms.as_ref().map_or(true, |l| l.0 != preset) { ctx.lms = Some((preset, st.iter().map(|s| crate::lms::St::new(s.0)).collect())); }
        let states = &mut ctx.lms.as_mut().unwrap().1; let mut o = vec![0i64; n];
        for (i, &(kk, shh, mu)) in st.iter().enumerate().rev() { crate::lms::stage_st(&t, &mut o, kk, shh, mu, true, &mut states[i]); std::mem::swap(&mut t, &mut o); }
    } else { ctx.lms = None; }
    let sig = if let Some((xs, xd)) = &jx { let rt = root.ok_or_else(|| UpaError("JX frame needs root".into()))?;
        let ids: Vec<usize> = if *xs == 3 { vec![0, 1] } else { vec![(*xs - 1) as usize] }; if ids.iter().any(|&q| rt[q].len() != n) { return err("root length"); }
        let xa: Vec<JxAux> = ids.iter().zip(xd).map(|(&q, dd)| (&ctx.rh[q][..], rt[q], &dd[..])).collect();
        restore_jx(&ctx.hist, &t, &co, sh, &xa) } else { let hs = sig_hist(ctx, sel, cc); restore_w(&hs, &t, &co, sh) };
    let x = if sel > 0 { let rt = root.ok_or_else(|| UpaError("frame needs root".into()))?; let rr = rt[(sel - 1) as usize]; if rr.len() != n { return err("root length"); }
        (0..n).map(|i| sig[i].wrapping_add(cc.wrapping_mul(rr[i]) >> 14)).collect() } else { sig };
    ctx.push_hist(&x, root); Ok(x)
}
/// Decode one int frame inside a segment chain (any mode; non-mode-8 frames reset carried state).
pub fn decode_int_frame_ctx(d: &[u8], n: usize, root: Option<[&[i64]; 2]>, ctx: &mut Ctx) -> Result<Vec<i64>> {
    if d.first() == Some(&8) { return decode_st(d, n, root, ctx); }
    if d.first() == Some(&12) { let x = crate::sparse::decode_frame(d, n, &mut ctx.sp)?; ctx.push_hist(&x, root); return Ok(x); }
    if d.first() == Some(&10) { let (k, inner, rs) = unwrap_wasted(d, n, root)?; let rr = rs.as_ref().map(|r| [&r[0][..], &r[1][..]]);
        return Ok(decode_int_frame_ctx(inner, n, rr, ctx)?.into_iter().map(|v| v.wrapping_shl(k)).collect()); }
    let x = decode_int_frame(d, n, root)?; ctx.reset_state(); ctx.push_hist(&x, root); Ok(x)
}
/// Level 1 stereo root as a segment chain: one stereo mode per segment, each substream a mode-8 chain.
pub fn encode_root_chain(l: &[i64], r: &[i64], fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> { encode_root_chain_x(l, r, fs, window, mo, presets, 1, true) }
/// v2.3.1 round 2 Level 1 stereo root search (profile 0x04). Merges two 16-bit fixes:
/// 1. root wasted-LSB pre-shift: the stereo transform runs on (L >> k, R >> k), so M = (L + R) >> 1 carries no redundant parity bit;
/// 2. v1.3.1 probe-coded stereo mode (port of d348a76): exact = 0 legacy LPC-error estimate, 1 probe-code L/R/S/M (no LMS,
///    order <= 8) and take the cheapest pair, 2 probe mode AND estimate mode fully coded, smaller kept, 3 all four modes fully coded.
/// Plus a new 0x04 tool, inter-channel prediction (mode byte bit 2): substream B is coded with substream A as its per-frame
/// root predictor (selector + Q14 gain per frame through the normal mode-8 root path), i.e. adaptive per-frame cross-channel
/// prediction on top of the per-segment stereo transform. Kept only when it codes smaller.
/// The candidate chains of one segment are independent, so with threads > 1 they are coded concurrently (par_map).
pub fn encode_root_chain_x(l: &[i64], r: &[i64], fs: usize, window: &[f64], mo: usize, presets: &[u8], exact: u8, xpred: bool) -> Vec<Vec<u8>> { encode_root_chain_t(l, r, fs, window, mo, presets, exact, xpred, 1) }
pub fn encode_root_chain_t(l: &[i64], r: &[i64], fs: usize, window: &[f64], mo: usize, presets: &[u8], exact: u8, xpred: bool, threads: usize) -> Vec<Vec<u8>> {
    let exact = match std::env::var("UPA_STEREO_SEARCH").ok().and_then(|v| v.parse::<u8>().ok()) { Some(v) => v.min(3), None => exact };
    let xpred = xpred && std::env::var("UPA_NO_XPRED").is_err();
    let n = l.len(); let nfr = (n + fs - 1) / fs;
    if !STATEFUL.load(std::sync::atomic::Ordering::Relaxed) { return (0..nfr).map(|k| { let a = k * fs; let e = (a + fs).min(n); encode_root_int(&l[a..e], &r[a..e], window, mo) }).collect(); }
    let k = if ROOT_SHIFT.load(std::sync::atomic::Ordering::Relaxed) { let o = l.iter().chain(r.iter()).fold(0u64, |a, &v| a | v as u64); if o == 0 { 0 } else { o.trailing_zeros().min(23) } } else { 0 };
    let (lsv, rsv): (Vec<i64>, Vec<i64>);
    let (l, r): (&[i64], &[i64]) = if k > 0 { lsv = l.iter().map(|&v| v >> k).collect(); rsv = r.iter().map(|&v| v >> k).collect(); (&lsv, &rsv) } else { (l, r) };
    let s: Vec<i64> = (0..n).map(|i| l[i] - r[i]).collect(); let m: Vec<i64> = (0..n).map(|i| (l[i] + r[i]) >> 1).collect();
    let sigs: [&[i64]; 4] = [l, r, &s, &m];
    let pair = |mode: u8| -> (usize, usize) { match mode { 0 => (0, 1), 1 => (0, 2), 2 => (1, 2), _ => (3, 2) } };
    let best_of = |z: &[usize]| -> u8 { let opts = [(z[0] + z[1], 0u8), (z[0] + z[2], 1), (z[1] + z[2], 2), (z[3] + z[2], 3)]; opts.iter().min_by_key(|o| o.0).unwrap().1 };
    let est_mode = || { let mut tot = [0f64; 4];
        for k in 0..nfr { let a = k * fs; let e = (a + fs).min(n);
            let (el, er, es, em) = (analyze(&l[a..e], window, mo).est, analyze(&r[a..e], window, mo).est, analyze(&s[a..e], window, mo).est, analyze(&m[a..e], window, mo).est);
            tot[0] += el + er; tot[1] += el + es; tot[2] += er + es; tot[3] += em + es; }
        let mut mode = 0u8; for i in 1..4 { if tot[i] < tot[mode as usize] { mode = i as u8; } } mode };
    let sz = |v: &Vec<Vec<u8>>| v.iter().map(|f| f.len()).sum::<usize>();
    let probe_mode = || { let z = crate::par::par_map(4, threads, |i| sz(&encode_chain(sigs[i], None, fs, window, mo.min(8), &[]))); best_of(&z) };
    let cands: Vec<u8> = match exact { 0 => vec![est_mode()], 1 => vec![probe_mode()], 2 => { let (a, b) = (probe_mode(), est_mode()); if a == b { vec![a] } else { vec![a, b] } }, _ => vec![0, 1, 2, 3] };
    // v2.3.1 R3: plain-size probes ignore how well B|A codes under JX (e.g. #69: 68.9% -> 66.5%), so with JX every pairing is coded.
    let cands = if xpred && jx_k() > 0 && std::env::var_os("UPA_STEREO_SEARCH").is_none() { let mut c = cands; let m = jx_pairs(); for md in 0..4u8 { if m & (1 << md) != 0 && !c.contains(&md) { c.push(md); } } c } else { cands };
    // jobs: plain substreams needed by the candidates, plus (xpred) B-from-A variants; all coded concurrently
    let mut jobs: Vec<(usize, Option<usize>)> = vec![];
    for &md in &cands { let (x, y) = pair(md); for j in [(x, None), (y, None)] { if !jobs.contains(&j) { jobs.push(j); } } if xpred { let j = (y, Some(x)); if !jobs.contains(&j) { jobs.push(j); } } }
    let coded = crate::par::par_map(jobs.len(), threads, |i| { let (id, pr) = jobs[i]; match pr { None => encode_chain(sigs[id], None, fs, window, mo, presets), Some(p) => encode_chain(sigs[id], Some([sigs[p], sigs[p]]), fs, window, mo, presets) } });
    let get = |j: (usize, Option<usize>)| jobs.iter().position(|&x| x == j);
    let mut best: Option<(usize, u8, usize, usize)> = None; // (bytes, mode byte, job a, job b)
    for &md in &cands { let (x, y) = pair(md); let ja = get((x, None)).unwrap();
        let mut opts = vec![(get((y, None)).unwrap(), 0u8)]; if xpred { opts.push((get((y, Some(x))).unwrap(), 4u8)); }
        for (jb, fl) in opts { let t = sz(&coded[ja]) + sz(&coded[jb]); if best.map_or(true, |b| t < b.0) { best = Some((t, md | fl, ja, jb)); } } }
    let (_, mode, ja, jb) = best.unwrap(); let mut coded = coded;
    let fb = std::mem::take(&mut coded[jb]); let fa = std::mem::take(&mut coded[ja]);
    let mb = mode | ((k as u8) << 3);
    fa.into_iter().zip(fb).map(|(x, y)| pack2(mb, x, y)).collect()
}
/// v2.3.1 root pre-shift on/off (UPA_NO_ROOT_SHIFT=1 disables it; when off the encoder writes 0x03-compatible roots).
pub static ROOT_SHIFT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub fn decode_root_int_ctx(d: &[u8], n: usize, ca: &mut Ctx, cb: &mut Ctx) -> Result<(Vec<i64>, Vec<i64>)> {
    let (mode, fa, fb) = unpack2(d)?;
    let a = decode_int_frame_ctx(fa, n, None, ca)?;
    let b = if mode & 4 != 0 { decode_int_frame_ctx(fb, n, Some([&a, &a]), cb)? } else { decode_int_frame_ctx(fb, n, None, cb)? };
    combine_root(mode, a, b, n)
}
/// Split a Level 1 stereo root frame into (mode, substream A, substream B). The two substreams are independent
/// chains (separate Ctx), so a multi-threaded decoder may decode them concurrently and then call combine_root().
pub fn split_root(d: &[u8]) -> Result<(u8, &[u8], &[u8])> { unpack2(d) }
/// Turn decoded root substreams (A, B) back into (L, R) for the frame's stereo mode.
pub fn combine_root(mode: u8, a: Vec<i64>, b: Vec<i64>, n: usize) -> Result<(Vec<i64>, Vec<i64>)> {
    if a.len() != n || b.len() != n { return err("root substream length"); }
    // v2.3.1 (profile 0x04): mode byte = stereo mode (bits 0-1) | k << 3 (root wasted-LSB pre-shift, k <= 23); bit 2 must be 0.
    let k = (mode >> 3) as u32; if k > 23 { return err("bad stereo mode"); } // bit 2 = B predicted from A (decoded by the caller)
    let (l, r) = combine_root_m(mode & 3, a, b, n)?;
    if k == 0 { return Ok((l, r)); }
    Ok((l.into_iter().map(|v| v.wrapping_shl(k)).collect(), r.into_iter().map(|v| v.wrapping_shl(k)).collect()))
}
fn combine_root_m(mode: u8, a: Vec<i64>, b: Vec<i64>, n: usize) -> Result<(Vec<i64>, Vec<i64>)> {
    Ok(match mode {
        0 => (a, b),
        1 => { let r = (0..n).map(|i| a[i].wrapping_sub(b[i])).collect(); (a, r) }
        2 => { let l = (0..n).map(|i| a[i].wrapping_add(b[i])).collect(); (l, a) }
        3 => { let mut l = Vec::with_capacity(n); let mut r = Vec::with_capacity(n);
               for i in 0..n { let mid = (a[i].wrapping_shl(1)) | (b[i] & 1); l.push(mid.wrapping_add(b[i]) >> 1); r.push(mid.wrapping_sub(b[i]) >> 1); } (l, r) }
        _ => return err("bad stereo mode"),
    })
}

// ---------------------------------------------------------------------------------------------------------------
// v1.1 float frame mode 9: one exponent (emax) per (branch, segment) so the integer-mapped signal is continuous across
// frames and can use the mode-8 chain (warm LPC, continuous LMS, table/state reuse). Layout:
// [9][emax][uvarint len][mode-8 (or other int-mode) body of the integer part][raw shifted-out bits + escapes].
// ---------------------------------------------------------------------------------------------------------------
pub static FLOAT_CHAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
/// Float integer-part chains use EncodeOptions::float_lms_presets (short cascades: the long ones cost 2x encode / 1.3x decode for <0.05% on noise-like float stems).
pub fn encode_float_chain(x: &[u32], fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> { encode_float_chain_r(x, None, fs, window, mo, presets) }
/// v2.3.1 (profile 0x04): map an int24-grid root (v / 2^23) into a float chain's integer-part domain (emax): r * 2^(127 - emax).
/// v2.4: like root_to_float_domain for a root on a finer grid (v / 2^(23 + frac)).
pub fn root_to_float_domain_f(r: &[i64], emax: u32, frac: u32) -> Vec<i64> { if frac == 0 { return root_to_float_domain(r, emax); } let k = 127i64 - emax as i64 - frac as i64; if k >= 0 { let k = (k as u32).min(40); r.iter().map(|&v| v.wrapping_shl(k)).collect() } else { let k = ((-k) as u32).min(63); r.iter().map(|&v| v >> k).collect() } }
pub fn root_to_float_domain(r: &[i64], emax: u32) -> Vec<i64> { if emax <= 127 { let k = (127 - emax).min(40); r.iter().map(|&v| v.wrapping_shl(k)).collect() } else { let k = (emax - 127).min(63); r.iter().map(|&v| v >> k).collect() } }
/// Float chain whose integer part may use the int24 downmix root (ROOT_DOWNMIX_I24 files) as its per-frame root predictor.
pub fn encode_float_chain_r(x: &[u32], root: Option<[&[i64]; 2]>, fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> { encode_float_chain_rf(x, root, 0, fs, window, mo, presets) }
pub fn encode_float_chain_rf(x: &[u32], root: Option<[&[i64]; 2]>, frac: u32, fs: usize, window: &[f64], mo: usize, presets: &[u8]) -> Vec<Vec<u8>> {
    let n = x.len(); let nfr = (n + fs - 1) / fs;
    let stateless = || (0..nfr).map(|k| { let a = k * fs; let e = (a + fs).min(n); encode_float_frame(&x[a..e], window, mo) }).collect::<Vec<_>>();
    if !FLOAT_CHAIN.load(std::sync::atomic::Ordering::Relaxed) || !STATEFUL.load(std::sync::atomic::Ordering::Relaxed) || x.iter().all(|&b| b == 0) { return stateless(); }
    let mut emax = 0u32;
    for &b in x { let e = (b >> 23) & 0xff; if e == 255 || (e == 0 && (b & 0x7fffff) != 0) { return stateless(); } if e > emax { emax = e; } }
    if emax == 0 { return stateless(); }
    let v: Vec<i64> = x.iter().map(|&b| { let e = (b >> 23) & 0xff; if e == 0 { return 0; } let d = emax - e; let m = (b & 0x7fffff) | 0x800000; let i = if d >= 24 { 0 } else { (m >> d) as i64 }; if b >> 31 == 1 { -i } else { i } }).collect();
    let rs = root.map(|r| [root_to_float_domain_f(r[0], emax, frac), root_to_float_domain_f(r[1], emax, frac)]);
    let bodies = encode_chain_p(&v, rs.as_ref().map(|r| [&r[0][..], &r[1][..]]), fs, window, mo, presets);
    let out: Vec<Vec<u8>> = bodies.into_iter().enumerate().map(|(k, body)| {
        let a = k * fs; let e = (a + fs).min(n);
        let mut o = vec![9u8, emax as u8]; put_uv(&mut o, body.len() as u64); o.extend(body);
        let mut bw = BitWriter::new();
        for i in a..e { let b = x[i]; if v[i] == 0 { if b == 0 { bw.put(0, 1); } else { bw.put(1, 1); bw.put(b as u64, 32); } }
            else { let ee = (b >> 23) & 0xff; let d = emax - ee; let m = (b & 0x7fffff) | 0x800000; bw.put((m & ((1u32 << d) - 1)) as u64, d); } }
        o.extend(bw.finish()); o }).collect();
    out
}
pub fn decode_float_frame_ctx(d: &[u8], n: usize, ctx: &mut Ctx) -> Result<Vec<u32>> { decode_float_frame_ctx_r(d, n, ctx, None) }
pub fn decode_float_frame_ctx_r(d: &[u8], n: usize, ctx: &mut Ctx, root: Option<[&[i64]; 2]>) -> Result<Vec<u32>> { decode_float_frame_ctx_rf(d, n, ctx, root, 0) }
pub fn decode_float_frame_ctx_rf(d: &[u8], n: usize, ctx: &mut Ctx, root: Option<[&[i64]; 2]>, frac: u32) -> Result<Vec<u32>> {
    if d.first() != Some(&9) { *ctx = Ctx::default(); return decode_float_frame(d, n); }
    if d.len() < 2 { return err("float frame"); }
    let emax = d[1] as u32; if emax == 0 || emax == 255 { return err("float exponent"); }
    let mut pos = 2; let bl = get_uv(d, &mut pos)? as usize; if pos + bl > d.len() || bl == 0 { return err("float body eof"); }
    let (rs0, rs1) = match root {
        Some(r) => { if r[0].len() != n || r[1].len() != n { return err("root length"); }
            let a = root_to_float_domain_f(r[0], emax, frac);
            let b = if r[0].as_ptr() == r[1].as_ptr() { None } else { Some(root_to_float_domain_f(r[1], emax, frac)) };
            (Some(a), b) }
        None => (None, None)
    };
    let rref = rs0.as_ref().map(|a| [a.as_slice(), rs1.as_ref().unwrap_or(a).as_slice()]);
    let v = decode_int_frame_ctx(&d[pos..pos + bl], n, rref, ctx)?; pos += bl;
    let mut br = BitReader::new(&d[pos..]); let mut out = Vec::with_capacity(n);
    for &vi in &v {
        if vi == 0 { let fl = br.get_le56(1)?; out.push(if fl == 1 { br.get_le56(32)? as u32 } else { 0 }); }
        else { let neg = vi < 0; let i = vi.unsigned_abs(); if i >= 1 << 24 { return err("float int range"); }
            let lz = 63 - i.leading_zeros(); let dd = 23 - lz; let fr = br.get_le56(dd)?;
            let m = ((i << dd) | fr) as u32; if emax <= dd { return err("float exponent"); }
            out.push(((neg as u32) << 31) | ((emax - dd) << 23) | (m & 0x7fffff)); }
    }
    Ok(out)
}

/// JX cross taps (UPA_JX_TAPS, default 16; 0 disables).
pub fn jx_taps() -> usize { static T: std::sync::OnceLock<usize> = std::sync::OnceLock::new(); *T.get_or_init(|| std::env::var("UPA_JX_TAPS").ok().and_then(|v| v.parse().ok()).unwrap_or(16).min(32)) }
fn to_i32(v: &[i64]) -> Option<Vec<i32>> { v.iter().map(|&x| i32::try_from(x).ok()).collect() }
fn rev(c: &[i32]) -> Vec<i32> { c.iter().rev().copied().collect() }
/// JX dot kernels: wrapping i64 sum of i32 x i32 products (AVX2 / NEON / WASM SIMD128, scalar fallback; UPA_NO_AVX2 / UPA_NO_NEON force scalar).
pub mod jxk {
    pub fn scalar(a: &[i32], c: &[i32]) -> i64 { a.iter().zip(c).fold(0i64, |s, (&x, &y)| s.wrapping_add(x as i64 * y as i64)) }
    #[cfg(target_arch = "x86_64")] #[target_feature(enable = "avx2")] unsafe fn avx2(a: &[i32], c: &[i32]) -> i64 { use std::arch::x86_64::*;
        let n = a.len(); let mut acc = _mm256_setzero_si256(); let mut i = 0;
        while i + 4 <= n { let va = _mm256_cvtepi32_epi64(_mm_loadu_si128(a.as_ptr().add(i) as *const __m128i)); let vc = _mm256_cvtepi32_epi64(_mm_loadu_si128(c.as_ptr().add(i) as *const __m128i));
            acc = _mm256_add_epi64(acc, _mm256_mul_epi32(va, vc)); i += 4; }
        let mut t = [0i64; 4]; _mm256_storeu_si256(t.as_mut_ptr() as *mut __m256i, acc); let mut s = t[0].wrapping_add(t[1]).wrapping_add(t[2]).wrapping_add(t[3]);
        while i < n { s = s.wrapping_add(a[i] as i64 * c[i] as i64); i += 1; } s }
    #[cfg(target_arch = "aarch64")] unsafe fn neon(a: &[i32], c: &[i32]) -> i64 { use std::arch::aarch64::*;
        let n = a.len(); let mut acc = vdupq_n_s64(0); let mut i = 0;
        while i + 2 <= n { acc = vaddq_s64(acc, vmull_s32(vld1_s32(a.as_ptr().add(i)), vld1_s32(c.as_ptr().add(i)))); i += 2; }
        let mut s = vgetq_lane_s64(acc, 0).wrapping_add(vgetq_lane_s64(acc, 1)); while i < n { s = s.wrapping_add(a[i] as i64 * c[i] as i64); i += 1; } s }
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))] unsafe fn wasm(a: &[i32], c: &[i32]) -> i64 { use std::arch::wasm32::*;
        let n = a.len(); let mut acc = i64x2_splat(0); let mut i = 0;
        while i + 4 <= n { let va = v128_load(a.as_ptr().add(i) as *const v128); let vc = v128_load(c.as_ptr().add(i) as *const v128);
            acc = i64x2_add(acc, i64x2_add(i64x2_extmul_low_i32x4(va, vc), i64x2_extmul_high_i32x4(va, vc))); i += 4; }
        let mut s = i64x2_extract_lane::<0>(acc).wrapping_add(i64x2_extract_lane::<1>(acc)); while i < n { s = s.wrapping_add(a[i] as i64 * c[i] as i64); i += 1; } s }
    #[inline] pub fn dot(a: &[i32], c: &[i32]) -> i64 {
        #[cfg(target_arch = "x86_64")] { static A: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *A.get_or_init(|| std::env::var("UPA_NO_AVX2").is_err() && is_x86_feature_detected!("avx2")) { return unsafe { avx2(a, c) }; } }
        #[cfg(target_arch = "aarch64")] { static N: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if *N.get_or_init(|| std::env::var("UPA_NO_NEON").is_err()) { return unsafe { neon(a, c) }; } }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))] { return unsafe { wasm(a, c) }; }
        #[allow(unreachable_code)] scalar(a, c)
    }
}

/// v2.3.1 R4: material gate for JX (the container clears it for 24-bit int and mono input, where R3 showed no gain) and the
/// stereo pairings tried under JX (bit m = mode m; UPA_JX_PAIRS overrides). Encoder-only; the decoder ignores both.
pub static JX_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub static JX_PAIRS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0xF);
pub fn jx_k() -> usize { if JX_ON.load(std::sync::atomic::Ordering::Relaxed) { jx_taps() } else { 0 } }
pub fn jx_pairs() -> u8 { match std::env::var("UPA_JX_PAIRS").ok().and_then(|v| v.parse().ok()) { Some(m) => m, None => JX_PAIRS.load(std::sync::atomic::Ordering::Relaxed) } }

/// JX aux input: (carried tail, current frame, cross coefficients d[0..K], lag 0 = current sample).
pub type JxAux<'a> = (&'a [i64], &'a [i64], &'a [i32]);
#[inline] fn jx_pred(b: &[i64], idx: usize, co: &[i32], abs: &[(Vec<i64>, usize, &[i32])], i: usize) -> i64 {
    let mut s = 0i64; let m = co.len().min(idx); for j in 0..m { s = s.wrapping_add((co[j] as i64).wrapping_mul(b[idx - 1 - j])); }
    for (ab, al, d) in abs { let aidx = al + i; let ma = d.len().min(aidx + 1); for j in 0..ma { s = s.wrapping_add((d[j] as i64).wrapping_mul(ab[aidx - j])); } } s
}
struct JxPlan<'a> { abs: Vec<(Vec<i64>, usize, &'a [i32])>, simd: Option<(Vec<Vec<i32>>, Vec<i32>, Vec<Vec<i32>>)> }
fn jx_plan<'a>(b: &[i64], co: &[i32], xs: &[JxAux<'a>]) -> JxPlan<'a> {
    let abs: Vec<(Vec<i64>, usize, &[i32])> = xs.iter().map(|(ah, a, d)| { let mut v = Vec::with_capacity(ah.len() + a.len()); v.extend_from_slice(ah); v.extend_from_slice(a); (v, ah.len(), *d) }).collect();
    let simd = if to_i32(b).is_some() { let a32: Option<Vec<Vec<i32>>> = abs.iter().map(|(v, _, _)| to_i32(v)).collect(); a32.map(|a| (a, rev(co), abs.iter().map(|(_, _, d)| rev(d)).collect())) } else { None };
    JxPlan { abs, simd }
}
#[inline] fn jx_sum(pl: &JxPlan, b: &[i64], b32: &[i32], idx: usize, co: &[i32], i: usize) -> i64 {
    if let Some((a32, cr, drs)) = &pl.simd { let p = co.len();
        if idx >= p && pl.abs.iter().all(|(_, al, d)| al + i + 1 >= d.len()) {
            let mut s = jxk::dot(&b32[idx - p..idx], cr);
            for (q, (_, al, d)) in pl.abs.iter().enumerate() { let aidx = al + i; s = s.wrapping_add(jxk::dot(&a32[q][aidx + 1 - d.len()..=aidx], &drs[q])); } return s; } }
    jx_pred(b, idx, co, &pl.abs, i)
}
/// Residual of the joint predictor: x[i] - ((sum co[j] x[i-1-j] + sum_aux sum d[j] aux[i-j]) >> sh); h = carried own history.
pub fn residual_jx(h: &[i64], x: &[i64], co: &[i32], sh: u32, xs: &[JxAux]) -> Vec<i64> {
    let mut b = Vec::with_capacity(h.len() + x.len()); b.extend_from_slice(h); b.extend_from_slice(x);
    let pl = jx_plan(&b, co, xs); let b32 = if pl.simd.is_some() { to_i32(&b).unwrap() } else { vec![] }; let hl = h.len();
    (0..x.len()).map(|i| x[i].wrapping_sub(jx_sum(&pl, &b, &b32, hl + i, co, i) >> sh)).collect()
}
#[cfg(target_arch = "x86_64")]
#[inline(always)]
unsafe fn jx_dot_avx2_in(a: *const i32, c: *const i32, n: usize) -> i64 {
    use std::arch::x86_64::*;
    let mut acc = _mm256_setzero_si256(); let mut j = 0;
    while j + 4 <= n {
        let va = _mm256_cvtepi32_epi64(_mm_loadu_si128(a.add(j) as *const __m128i));
        let vc = _mm256_cvtepi32_epi64(_mm_loadu_si128(c.add(j) as *const __m128i));
        acc = _mm256_add_epi64(acc, _mm256_mul_epi32(va, vc)); j += 4;
    }
    let hi = _mm256_extracti128_si256::<1>(acc); let lo = _mm256_castsi256_si128(acc);
    let s2 = _mm_add_epi64(lo, hi); let s1 = _mm_add_epi64(s2, _mm_unpackhi_epi64(s2, s2));
    let mut s = _mm_cvtsi128_si64(s1);
    while j < n { s = s.wrapping_add(*a.add(j) as i64 * *c.add(j) as i64); j += 1; } s
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn restore_jx_avx2(b: &mut Vec<i64>, b32: &mut Vec<i32>, res: &[i64], hl: usize, start: usize, cr: &[i32], a32: &[Vec<i32>], als: &[usize], drs: &[Vec<i32>], sh: u32) -> usize {
    use std::arch::x86_64::*;
    let n = res.len(); let p = cr.len(); let na = a32.len();
    let mut aux_s = vec![0i64; n - start];
    for q in 0..na {
        let ap = a32[q].as_ptr(); let al = als[q]; let dr = &drs[q]; let k = dr.len(); let dp = dr.as_ptr();
        if k == 8 {
            let c0 = _mm256_cvtepi32_epi64(_mm_loadu_si128(dp as *const __m128i));
            let c1 = _mm256_cvtepi32_epi64(_mm_loadu_si128(dp.add(4) as *const __m128i));
            for i in start..n { let bp = ap.add(al + i + 1 - 8);
                let mut acc = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(bp as *const __m128i)), c0);
                acc = _mm256_add_epi64(acc, _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(bp.add(4) as *const __m128i)), c1));
                let s2 = _mm_add_epi64(_mm256_castsi256_si128(acc), _mm256_extracti128_si256::<1>(acc));
                let s = _mm_cvtsi128_si64(_mm_add_epi64(s2, _mm_unpackhi_epi64(s2, s2)));
                aux_s[i - start] = aux_s[i - start].wrapping_add(s); }
        } else if k == 16 {
            let c0 = _mm256_cvtepi32_epi64(_mm_loadu_si128(dp as *const __m128i));
            let c1 = _mm256_cvtepi32_epi64(_mm_loadu_si128(dp.add(4) as *const __m128i));
            let c2 = _mm256_cvtepi32_epi64(_mm_loadu_si128(dp.add(8) as *const __m128i));
            let c3 = _mm256_cvtepi32_epi64(_mm_loadu_si128(dp.add(12) as *const __m128i));
            for i in start..n { let bp = ap.add(al + i + 1 - 16);
                let a0 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(bp as *const __m128i)), c0);
                let a1 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(bp.add(4) as *const __m128i)), c1);
                let a2 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(bp.add(8) as *const __m128i)), c2);
                let a3 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(bp.add(12) as *const __m128i)), c3);
                let acc = _mm256_add_epi64(_mm256_add_epi64(a0, a1), _mm256_add_epi64(a2, a3));
                let s2 = _mm_add_epi64(_mm256_castsi256_si128(acc), _mm256_extracti128_si256::<1>(acc));
                let s = _mm_cvtsi128_si64(_mm_add_epi64(s2, _mm_unpackhi_epi64(s2, s2)));
                aux_s[i - start] = aux_s[i - start].wrapping_add(s); }
        } else {
            for i in start..n { aux_s[i - start] = aux_s[i - start].wrapping_add(jx_dot_avx2_in(ap.add(al + i + 1 - k), dp, k)); }
        }
    }
    b.resize(hl + n, 0); b32.resize(hl + n, 0);
    let bp = b.as_mut_ptr(); let b32p = b32.as_mut_ptr(); let cp = cr.as_ptr();
    let mut done = n;
    if p == 8 {
        let c0 = _mm256_cvtepi32_epi64(_mm_loadu_si128(cp as *const __m128i));
        let c1 = _mm256_cvtepi32_epi64(_mm_loadu_si128(cp.add(4) as *const __m128i));
        for i in start..n { let idx = hl + i; let q = b32p.add(idx - 8);
            let a0 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(q as *const __m128i)), c0);
            let a1 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(q.add(4) as *const __m128i)), c1);
            let acc = _mm256_add_epi64(a0, a1);
            let s2 = _mm_add_epi64(_mm256_castsi256_si128(acc), _mm256_extracti128_si256::<1>(acc));
            let own = _mm_cvtsi128_si64(_mm_add_epi64(s2, _mm_unpackhi_epi64(s2, s2)));
            let v = res[i].wrapping_add(own.wrapping_add(*aux_s.get_unchecked(i - start)) >> sh);
            *bp.add(idx) = v;
            match i32::try_from(v) { Ok(w) => *b32p.add(idx) = w, Err(_) => { done = i + 1; break; } } }
    } else if p == 16 {
        let c0 = _mm256_cvtepi32_epi64(_mm_loadu_si128(cp as *const __m128i));
        let c1 = _mm256_cvtepi32_epi64(_mm_loadu_si128(cp.add(4) as *const __m128i));
        let c2 = _mm256_cvtepi32_epi64(_mm_loadu_si128(cp.add(8) as *const __m128i));
        let c3 = _mm256_cvtepi32_epi64(_mm_loadu_si128(cp.add(12) as *const __m128i));
        for i in start..n { let idx = hl + i; let q = b32p.add(idx - 16);
            let a0 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(q as *const __m128i)), c0);
            let a1 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(q.add(4) as *const __m128i)), c1);
            let a2 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(q.add(8) as *const __m128i)), c2);
            let a3 = _mm256_mul_epi32(_mm256_cvtepi32_epi64(_mm_loadu_si128(q.add(12) as *const __m128i)), c3);
            let acc = _mm256_add_epi64(_mm256_add_epi64(a0, a1), _mm256_add_epi64(a2, a3));
            let s2 = _mm_add_epi64(_mm256_castsi256_si128(acc), _mm256_extracti128_si256::<1>(acc));
            let own = _mm_cvtsi128_si64(_mm_add_epi64(s2, _mm_unpackhi_epi64(s2, s2)));
            let v = res[i].wrapping_add(own.wrapping_add(*aux_s.get_unchecked(i - start)) >> sh);
            *bp.add(idx) = v;
            match i32::try_from(v) { Ok(w) => *b32p.add(idx) = w, Err(_) => { done = i + 1; break; } } }
    } else {
        for i in start..n { let idx = hl + i;
            let own = jx_dot_avx2_in(b32p.add(idx - p), cp, p);
            let v = res[i].wrapping_add(own.wrapping_add(*aux_s.get_unchecked(i - start)) >> sh);
            *bp.add(idx) = v;
            match i32::try_from(v) { Ok(w) => *b32p.add(idx) = w, Err(_) => { done = i + 1; break; } } }
    }
    b.truncate(hl + done); b32.truncate(hl + done);
    done
}
pub fn restore_jx(h: &[i64], res: &[i64], co: &[i32], sh: u32, xs: &[JxAux]) -> Vec<i64> {
    let mut b = Vec::with_capacity(h.len() + res.len()); b.extend_from_slice(h); let hl = h.len();
    let mut pl = jx_plan(&b, co, xs); let mut b32 = if pl.simd.is_some() { to_i32(&b).unwrap() } else { vec![] };
    let mut i0 = 0usize;
    #[cfg(target_arch = "x86_64")] {
        static AVX2: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if pl.simd.is_some() && *AVX2.get_or_init(|| std::env::var("UPA_NO_AVX2").is_err() && is_x86_feature_detected!("avx2")) {
            let p = co.len();
            let start = pl.abs.iter().fold(p.saturating_sub(hl), |m, (_, al, d)| m.max(d.len().saturating_sub(al + 1))).min(res.len());
            for i in 0..start {
                let v = res[i].wrapping_add(jx_sum(&pl, &b, &b32, hl + i, co, i) >> sh); b.push(v);
                if pl.simd.is_some() { match i32::try_from(v) { Ok(w) => b32.push(w), Err(_) => pl.simd = None } }
            }
            i0 = start;
            if let Some((a32, cr, drs)) = &pl.simd { if i0 < res.len() {
                let als: Vec<usize> = pl.abs.iter().map(|(_, al, _)| *al).collect();
                i0 = unsafe { restore_jx_avx2(&mut b, &mut b32, res, hl, i0, cr, a32, &als, drs, sh) };
                if i0 < res.len() { pl.simd = None; }
            } }
        }
    }
    for i in i0..res.len() { let v = res[i].wrapping_add(jx_sum(&pl, &b, &b32, hl + i, co, i) >> sh); b.push(v);
        if pl.simd.is_some() { match i32::try_from(v) { Ok(w) => b32.push(w), Err(_) => pl.simd = None } } }
    b.split_off(hl)
}
/// Least-squares joint solve (normal equations + Cholesky, tiny ridge) of own lags 1..p and, per aux, lags 0..k-1; Q(sh) integer coefs.
fn solve_joint(h: &[i64], x: &[i64], aux: &[(&[i64], &[i64])], p: usize, k: usize) -> Option<(Vec<i32>, Vec<Vec<i32>>, u32)> {
    let n = x.len(); let na = aux.len(); let d = p + k * na; if n < 4 * d { return None; }
    let mut g = vec![0f64; d * d]; let mut hv = vec![0f64; d]; let mut f = vec![0f64; d];
    let b: Vec<f64> = h.iter().chain(x.iter()).map(|&v| v as f64).collect(); let hl = h.len();
    let abs: Vec<(Vec<f64>, usize)> = aux.iter().map(|(ah, a)| (ah.iter().chain(a.iter()).map(|&v| v as f64).collect(), ah.len())).collect();
    let start = abs.iter().fold(p.saturating_sub(hl), |m, (_, al)| m.max((k - 1).saturating_sub(*al)));
    let stride = jx_stride(); for i in (start..n).step_by(stride) { let idx = hl + i;
        for j in 0..p { f[j] = b[idx - 1 - j]; } for (q, (ab, al)) in abs.iter().enumerate() { let aidx = al + i; for j in 0..k { f[p + q * k + j] = ab[aidx - j]; } }
        let y = b[idx];
        for a in 0..d { let fa = f[a]; if fa == 0.0 { continue; } hv[a] += fa * y; let row = &mut g[a * d..a * d + d]; for c in 0..=a { row[c] += fa * f[c]; } } }
    for a in 0..d { for c in 0..a { g[c * d + a] = g[a * d + c]; } }
    let tr: f64 = (0..d).map(|a| g[a * d + a]).sum::<f64>() / d as f64; if tr <= 0.0 { return None; }
    for a in 0..d { g[a * d + a] += tr * 1e-9 + 1e-9; }
    let w = cholesky_solve(&mut g, &hv, d)?;
    let m = w.iter().fold(0f64, |a, &v| a.max(v.abs())); if !m.is_finite() || m == 0.0 { return None; }
    let sh = ((16384.0 / m).log2().floor() as i32).clamp(0, 24) as u32; let q = (1u64 << sh) as f64;
    let co: Vec<i32> = w[..p].iter().map(|&v| (v * q).round() as i32).collect();
    let ds: Vec<Vec<i32>> = (0..na).map(|a| w[p + a * k..p + (a + 1) * k].iter().map(|&v| (v * q).round() as i32).collect()).collect();
    Some((co, ds, sh))
}

/// R6: sample stride of the JX least-squares fit (encoder-only; the container uses 2 for fast/default, 1 for max; UPA_JX_STRIDE overrides).
pub static JX_STRIDE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
pub fn jx_stride() -> usize { match std::env::var("UPA_JX_STRIDE").ok().and_then(|v| v.parse::<usize>().ok()) { Some(v) => v.clamp(1, 16), None => JX_STRIDE.load(std::sync::atomic::Ordering::Relaxed).max(1) } }
