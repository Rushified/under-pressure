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

pub fn encode_body(x: &[i64], root: Option<[&[i64]; 2]>, window: &[f64], max_order: usize, out: &mut Vec<u8>, bw: &mut BitWriter) {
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
    let mut res = Vec::with_capacity(n); let mut bres = Vec::new(); let mut bcost = u64::MAX; let mut bi = 0;
    for (ci, (co, sh)) in cands.iter().enumerate() {
        residual(sig, co, *sh, &mut res);
        let cost = cost_est(&res) + co.len() as u64 * 16;
        if cost < bcost { bcost = cost; bi = ci; std::mem::swap(&mut res, &mut bres); }
    }
    out.push(sel); if sel > 0 { put_uv(out, zz(cc)); }
    let (co, sh) = &cands[bi];
    out.push(co.len() as u8);
    if !co.is_empty() { out.push(*sh as u8); for &v in co { put_uv(out, zz(v as i64)); } }
    let us: Vec<u64> = bres.iter().map(|&r| zz(r)).collect();
    encode_symbols(&us, out, bw);
}

pub fn decode_body<'a>(d: &'a [u8], pos: &mut usize, n: usize, root: Option<[&[i64]; 2]>) -> Result<(Vec<i64>, BitReader<'a>)> {
    let sel = byte(d, pos)?; if sel > 2 { return err("bad root selector"); }
    let c = if sel > 0 { unzz(get_uv(d, pos)?) } else { 0 };
    let order = byte(d, pos)? as usize; if order > 32 { return err("bad order"); }
    let mut co = Vec::new(); let mut sh = 0;
    if order > 0 { sh = byte(d, pos)? as u32; if sh > 30 { return err("bad shift"); } for _ in 0..order { co.push(unzz(get_uv(d, pos)?) as i32); } }
    let mut syms = Vec::with_capacity(n); decode_symbols(d, pos, n, &mut syms)?;
    let mut br = BitReader::new(&d[*pos..]);
    let mut res = Vec::with_capacity(n);
    for &s in &syms { let s = s as usize; let ex = br.get(nbits_of(s))?; res.push(unzz(join(s, ex))); }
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
    let mut out = vec![2u8]; let mut bw = BitWriter::new();
    encode_body(x, root, window, max_order, &mut out, &mut bw); out.extend(bw.finish());
    let verb = 1 + 4 * x.len();
    if out.len() >= verb { let mut o = Vec::with_capacity(verb); o.push(1); for &v in x { o.extend_from_slice(&(v as i32).to_le_bytes()); } return o; }
    out
}
pub fn decode_int_frame(d: &[u8], n: usize, root: Option<[&[i64]; 2]>) -> Result<Vec<i64>> {
    match d.first() {
        Some(0) => Ok(vec![0; n]),
        Some(1) => { if d.len() != 1 + 4 * n { return err("verbatim len"); } Ok((0..n).map(|i| i32::from_le_bytes(d[1 + 4 * i..5 + 4 * i].try_into().unwrap()) as i64).collect()) }
        Some(2) => { let mut pos = 1; Ok(decode_body(d, &mut pos, n, root)?.0) }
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
    let mut out = vec![2u8, emax as u8]; let mut bw = BitWriter::new();
    encode_body(&v, None, window, max_order, &mut out, &mut bw);
    for (k, &b) in x.iter().enumerate() {
        if v[k] == 0 { if b == 0 { bw.put(0, 1); } else { bw.put(1, 1); bw.put(b as u64, 32); } }
        else { let e = (b >> 23) & 0xff; let d = emax - e; let m = (b & 0x7fffff) | 0x800000; bw.put((m & ((1u32 << d) - 1)) as u64, d); }
    }
    out.extend(bw.finish());
    if out.len() >= 1 + 4 * n { return verbatim(); }
    out
}
pub fn decode_float_frame(d: &[u8], n: usize) -> Result<Vec<u32>> {
    match d.first() {
        Some(0) => Ok(vec![0; n]),
        Some(1) => { if d.len() != 1 + 4 * n { return err("verbatim len"); } Ok((0..n).map(|i| u32::from_le_bytes(d[1 + 4 * i..5 + 4 * i].try_into().unwrap())).collect()) }
        Some(2) => {
            if d.len() < 2 { return err("float frame"); }
            let emax = d[1] as u32; let mut pos = 2;
            let (v, mut br) = decode_body(d, &mut pos, n, None)?;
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
