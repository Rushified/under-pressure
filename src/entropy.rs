//! rANS entropy coder (32-bit state, 12-bit probabilities, byte renormalisation) over a compact
//! exponent/bucket alphabet of zigzagged residuals; bucket mantissas go out as exact raw bits.
use crate::bits::*;
use crate::{err, Result, UpaError};
pub const NSYM: usize = 130;
const SCALE_BITS: u32 = 12;
const SCALE: u32 = 1 << SCALE_BITS;
const RANS_L: u32 = 1 << 23;
const QRAW: [u32; 16] = [0, 1, 2, 3, 5, 8, 13, 23, 38, 64, 108, 181, 304, 512, 861, 1448];

#[inline] pub fn split(u: u64) -> (usize, u32, u64) {
    if u < 8 { (u as usize, 0, 0) } else {
        let k = 63 - u.leading_zeros(); let nb = k - 1;
        ((8 + 2 * (k - 3) + ((u >> nb) & 1) as u32) as usize, nb, u & ((1u64 << nb) - 1))
    }
}
#[inline] pub fn join(sym: usize, extra: u64) -> u64 {
    if sym < 8 { sym as u64 } else { let k = ((sym - 8) / 2 + 3) as u32; let b = ((sym - 8) & 1) as u64; (1u64 << k) | (b << (k - 1)) | extra }
}
#[inline] pub fn nbits_of(sym: usize) -> u32 { if sym < 8 { 0 } else { ((sym - 8) / 2 + 3) as u32 - 1 } }

fn normalize(qs: &[u8], lo: usize) -> Vec<u32> {
    let mut f = vec![0u32; NSYM];
    let total: u64 = qs.iter().map(|&q| QRAW[(q & 15) as usize] as u64).sum();
    if total == 0 { return f; }
    let mut sum = 0u32;
    for (i, &q) in qs.iter().enumerate() {
        let r = QRAW[(q & 15) as usize] as u64;
        if r > 0 { let v = ((r * SCALE as u64) / total).max(1) as u32; f[lo + i] = v; sum += v; }
    }
    let argmax = |f: &Vec<u32>| { let mut mi = 0; for i in 0..NSYM { if f[i] > f[mi] { mi = i; } } mi };
    while sum > SCALE { let mi = argmax(&f); f[mi] -= 1; sum -= 1; }
    if sum < SCALE { let mi = argmax(&f); f[mi] += SCALE - sum; }
    f
}
fn qcode(c: u64, maxc: u64) -> u8 {
    if c == 0 { return 0; }
    let t = ((c as f64) * 1448.0 / (maxc as f64)).ln();
    let mut best = 1; let mut bd = f64::MAX;
    for q in 1..16 { let d = ((QRAW[q] as f64).ln() - t).abs(); if d < bd { bd = d; best = q; } }
    best as u8
}
/// Encode zigzagged values: [lo][hi][4-bit quantised freq per symbol][uvarint len][rANS bytes]; extras to bw.
pub fn encode_symbols(us: &[u64], out: &mut Vec<u8>, bw: &mut BitWriter) {
    let n = us.len(); if n == 0 { return; }
    let mut syms = Vec::with_capacity(n); let mut cnt = [0u64; NSYM];
    for &u in us { let (s, nb, ex) = split(u); syms.push(s as u8); cnt[s] += 1; bw.put(ex, nb); }
    let lo = (0..NSYM).find(|&s| cnt[s] > 0).unwrap(); let hi = (0..NSYM).rev().find(|&s| cnt[s] > 0).unwrap();
    let maxc = *cnt.iter().max().unwrap();
    let qs: Vec<u8> = (lo..=hi).map(|s| qcode(cnt[s], maxc)).collect();
    out.push(lo as u8); out.push(hi as u8);
    for p in qs.chunks(2) { out.push(p[0] | (p.get(1).copied().unwrap_or(0) << 4)); }
    let f = normalize(&qs, lo);
    let mut c = [0u32; NSYM]; let mut acc = 0; for s in 0..NSYM { c[s] = acc; acc += f[s]; }
    let mut buf: Vec<u8> = Vec::with_capacity(n);
    let mut x: u32 = RANS_L;
    for &s in syms.iter().rev() {
        let fs = f[s as usize]; let xmax = ((RANS_L >> SCALE_BITS) << 8) * fs;
        while x >= xmax { buf.push(x as u8); x >>= 8; }
        x = ((x / fs) << SCALE_BITS) + (x % fs) + c[s as usize];
    }
    buf.push((x >> 24) as u8); buf.push((x >> 16) as u8); buf.push((x >> 8) as u8); buf.push(x as u8);
    buf.reverse();
    put_uv(out, buf.len() as u64); out.extend_from_slice(&buf);
}
pub fn decode_symbols(d: &[u8], pos: &mut usize, n: usize, out: &mut Vec<u8>) -> Result<()> {
    if n == 0 { return Ok(()); }
    let lo = byte(d, pos)? as usize; let hi = byte(d, pos)? as usize;
    if hi >= NSYM || lo > hi { return err("bad symbol range"); }
    let m = hi - lo + 1; let nbq = (m + 1) / 2;
    if *pos + nbq > d.len() { return err("table eof"); }
    let qs: Vec<u8> = (0..m).map(|i| { let b = d[*pos + i / 2]; if i % 2 == 0 { b & 15 } else { b >> 4 } }).collect();
    *pos += nbq;
    let f = normalize(&qs, lo);
    if f.iter().sum::<u32>() != SCALE { return err("bad freq table"); }
    let mut c = [0u32; NSYM]; let mut lut = vec![0u8; SCALE as usize]; let mut acc = 0u32;
    for s in 0..NSYM { c[s] = acc; for k in acc..acc + f[s] { lut[k as usize] = s as u8; } acc += f[s]; }
    let len = get_uv(d, pos)? as usize;
    if *pos + len > d.len() || len < 4 { return err("rans eof"); }
    let r = &d[*pos..*pos + len]; *pos += len;
    let mut x = u32::from_le_bytes([r[0], r[1], r[2], r[3]]); let mut p = 4;
    for _ in 0..n {
        let slot = x & (SCALE - 1); let s = lut[slot as usize] as usize;
        x = f[s] * (x >> SCALE_BITS) + slot - c[s];
        while x < RANS_L { let b = *r.get(p).ok_or_else(|| UpaError("rans overrun".into()))?; x = (x << 8) | b as u32; p += 1; }
        out.push(s as u8);
    }
    Ok(())
}

/// v1.1 adaptive-scale coding: each zigzagged residual u is split as v = u >> s and s raw low bits, where the
/// scale s follows a causal running mean of past |u| (reset every frame). The rANS table then models the
/// stationary *shape* of the normalised residual while the scale tracks transients and decays sample by sample.
/// Param byte: bits 0-3 = adaptation rate r (A += (u<<4 - A) >> r), bits 4-7 = headroom k (s = bitlen(A>>4) - k).
#[inline] fn ashift(a: u64, k: u32) -> u32 { let bl = 64 - (a >> 4).leading_zeros(); bl.saturating_sub(k) }
pub fn adapt_split(us: &[u64], rate: u32, k: u32, a0: u64) -> (Vec<u64>, Vec<u32>) {
    let mut a = a0 << 4; let mut vs = Vec::with_capacity(us.len()); let mut ss = Vec::with_capacity(us.len());
    for &u in us { let s = ashift(a, k); vs.push(u >> s); ss.push(s); a = a.wrapping_add((((u.min(1 << 40) << 4) as i64).wrapping_sub(a as i64) >> rate) as u64); }
    (vs, ss)
}
pub fn adapt_cost(us: &[u64], rate: u32, k: u32, a0: u64) -> f64 {
    let n = us.len() as f64; let mut cnt = [0u64; NSYM]; let mut rawb = 0u64; let mut a = a0 << 4;
    for &u in us { let s = ashift(a, k); let (sy, nb, _) = split(u >> s); cnt[sy] += 1; rawb += (nb + s) as u64;
        a = a.wrapping_add((((u.min(1 << 40) << 4) as i64).wrapping_sub(a as i64) >> rate) as u64); }
    let raw = rawb as f64;
    let mut h = 0f64; let mut used = 0; for &c in cnt.iter() { if c > 0 { used += 1; h -= c as f64 * (c as f64 / n).log2(); } }
    h + raw + used as f64 * 4.0
}
/// UPA_FULL_ADAPT=1: exhaustive 9x8 (rate, headroom) search.
pub static FULL_ADAPT_SEARCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn encode_symbols_adapt(us: &[u64], out: &mut Vec<u8>, bw: &mut BitWriter) {
    let n = us.len(); if n == 0 { return; }
    let mean = us.iter().map(|&u| u.min(1 << 40)).sum::<u64>() / n as u64;
    let mut best = (f64::MAX, 4u32, 3u32);
    if FULL_ADAPT_SEARCH.load(std::sync::atomic::Ordering::Relaxed) {
        for r in 2u32..=10 { for k in 0u32..=7 { let c = adapt_cost(us, r, k, mean); if c < best.0 { best = (c, r, k); } } }
    } else {
        // v1.1 coordinate descent over (rate, headroom): ~20 cost passes instead of 72
        let mut memo = [[f64::NAN; 8]; 11];
        let mut f = |r: u32, k: u32| -> f64 { let m = &mut memo[r as usize][k as usize]; if m.is_nan() { *m = adapt_cost(us, r, k, mean); } *m };
        let mut k0 = 0; let mut bk = f64::MAX; for k in 0..=7 { let c = f(5, k); if c < bk { bk = c; k0 = k; } }
        let mut r0 = 5; let mut br = bk; for r in 2..=10 { let c = f(r, k0); if c < br { br = c; r0 = r; } }
        best = (br, r0, k0);
        for k in k0.saturating_sub(1)..=(k0 + 1).min(7) { for r in r0.saturating_sub(1).max(2)..=(r0 + 1).min(10) { let c = f(r, k); if c < best.0 { best = (c, r, k); } } }
    }
    let (_, r, k) = best;
    out.push((r | (k << 4)) as u8); put_uv(out, mean);
    let (vs, ss) = adapt_split(us, r, k, mean);
    // extras for v buckets and the s raw low bits are interleaved per sample in the bit stream
    let mut tmp = BitWriter::new(); let _ = &mut tmp;
    encode_symbols_shifted(&vs, us, &ss, out, bw);
}
fn encode_symbols_shifted(vs: &[u64], us: &[u64], ss: &[u32], out: &mut Vec<u8>, bw: &mut BitWriter) {
    // identical table/rANS layout to encode_symbols, but the raw stream carries (bucket extra, low s bits) per sample
    let mut dummy = BitWriter::new();
    encode_symbols(vs, out, &mut dummy);
    for i in 0..vs.len() { let (_, nb, ex) = split(vs[i]); bw.put(ex, nb); bw.put(us[i] & ((1u64 << ss[i]) - 1), ss[i]); }
}
pub fn decode_adapt(d: &[u8], pos: &mut usize, n: usize, syms: &mut Vec<u8>) -> Result<(u32, u32, u64)> {
    if n == 0 { return Ok((0, 0, 0)); }
    let p = byte(d, pos)? as u32; let r = p & 15; let k = p >> 4; if r == 0 || r > 12 || k > 15 { return err("bad adapt param"); }
    let a0 = get_uv(d, pos)?; if a0 >= 1 << 40 { return err("bad adapt mean"); }
    decode_symbols(d, pos, n, syms)?; Ok((r, k, a0))
}
pub fn adapt_restore(syms: &[u8], r: u32, k: u32, a0: u64, br: &mut BitReader, out: &mut Vec<u64>) -> Result<()> {
    let mut a = a0 << 4;
    for &sy in syms { let sy = sy as usize; let ex = br.get(nbits_of(sy))?; let v = join(sy, ex); let s = ashift(a, k);
        if s > 40 { return err("adapt scale"); }
        let u = (v << s) | br.get(s)?; out.push(u); a = a.wrapping_add((((u.min(1 << 40) << 4) as i64).wrapping_sub(a as i64) >> r) as u64); }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------------
// v1.1 frame mode 8 helpers: explicit tables (so a frame can reuse the previous frame's table) and a raw carried
// adaptive-scale state (the A accumulator continues across frames of one segment instead of restarting at a mean).
// ---------------------------------------------------------------------------------------------------------------
pub fn qtable(vs: &[u64]) -> (usize, Vec<u8>, [u64; NSYM]) {
    let mut cnt = [0u64; NSYM]; for &v in vs { cnt[split(v).0] += 1; }
    let lo = (0..NSYM).find(|&s| cnt[s] > 0).unwrap_or(0); let hi = (0..NSYM).rev().find(|&s| cnt[s] > 0).unwrap_or(0);
    let maxc = (*cnt.iter().max().unwrap()).max(1);
    (lo, (lo..=hi).map(|s| qcode(cnt[s], maxc)).collect(), cnt)
}
pub fn freqs(lo: usize, qs: &[u8]) -> Vec<u32> { normalize(qs, lo) }
pub fn table_bytes(qs: &[u8]) -> usize { 2 + (qs.len() + 1) / 2 }
/// Ideal bits to code counts `cnt` with table `f` (None if a used symbol has zero frequency).
pub fn table_cost(cnt: &[u64; NSYM], f: &[u32]) -> Option<f64> {
    let mut b = 0f64; for s in 0..NSYM { if cnt[s] > 0 { if f[s] == 0 { return None; } b += cnt[s] as f64 * (SCALE_BITS as f64 - (f[s] as f64).log2()); } } Some(b)
}
pub fn write_table(out: &mut Vec<u8>, lo: usize, qs: &[u8]) {
    out.push(lo as u8); out.push((lo + qs.len() - 1) as u8);
    for p in qs.chunks(2) { out.push(p[0] | (p.get(1).copied().unwrap_or(0) << 4)); }
}
pub fn read_table(d: &[u8], pos: &mut usize) -> Result<Vec<u32>> {
    let lo = byte(d, pos)? as usize; let hi = byte(d, pos)? as usize;
    if hi >= NSYM || lo > hi { return err("bad symbol range"); }
    let m = hi - lo + 1; let nbq = (m + 1) / 2; if *pos + nbq > d.len() { return err("table eof"); }
    let qs: Vec<u8> = (0..m).map(|i| { let b = d[*pos + i / 2]; if i % 2 == 0 { b & 15 } else { b >> 4 } }).collect(); *pos += nbq;
    let f = normalize(&qs, lo); if f.iter().sum::<u32>() != SCALE { return err("bad freq table"); } Ok(f)
}
pub fn rans_encode(vs: &[u64], f: &[u32], out: &mut Vec<u8>) {
    let mut c = [0u32; NSYM]; let mut acc = 0; for s in 0..NSYM { c[s] = acc; acc += f[s]; }
    let mut buf: Vec<u8> = Vec::with_capacity(vs.len()); let mut x: u32 = RANS_L;
    for &v in vs.iter().rev() { let s = split(v).0; let fs = f[s]; let xmax = ((RANS_L >> SCALE_BITS) << 8) * fs;
        while x >= xmax { buf.push(x as u8); x >>= 8; } x = ((x / fs) << SCALE_BITS) + (x % fs) + c[s]; }
    buf.push((x >> 24) as u8); buf.push((x >> 16) as u8); buf.push((x >> 8) as u8); buf.push(x as u8); buf.reverse();
    put_uv(out, buf.len() as u64); out.extend_from_slice(&buf);
}
pub fn rans_decode(d: &[u8], pos: &mut usize, n: usize, f: &[u32], out: &mut Vec<u8>) -> Result<()> {
    if f.len() != NSYM { return err("bad freq table"); }
    let mut c = [0u32; NSYM]; let mut acc = 0u32;
    for s in 0..NSYM { c[s] = acc; if acc + f[s] > SCALE { return err("bad freq table"); } acc += f[s]; }
    if acc != SCALE { return err("bad freq table"); }
    let len = get_uv(d, pos)? as usize; if *pos + len > d.len() || len < 4 { return err("rans eof"); }
    let r = &d[*pos..*pos + len]; *pos += len;
    let mut x = u32::from_le_bytes([r[0], r[1], r[2], r[3]]); let mut p = 4;
    // v2.4 P3: one packed table entry per slot: symbol | (freq - 1) << 8 | (slot - cum) << 20 (each < 2^12), no per-symbol Vec growth.
    let mut pk = vec![0u32; SCALE as usize];
    for s in 0..NSYM { for k in c[s]..c[s] + f[s] { pk[k as usize] = s as u32 | ((f[s] - 1) << 8) | ((k - c[s]) << 20); } }
    out.reserve(n);
    for _ in 0..n { let e = pk[(x & (SCALE - 1)) as usize]; x = (((e >> 8) & 0xfff) + 1) * (x >> SCALE_BITS) + (e >> 20);
        while x < RANS_L { let b = *r.get(p).ok_or_else(|| UpaError("rans overrun".into()))?; x = (x << 8) | b as u32; p += 1; } out.push(e as u8); }
    Ok(())
}
/// v2.4 P3 step 5: fused rANS symbol decode + adapt raw-bit restore (same streams, same values as rans_decode followed by
/// adapt_restore_raw). The rANS state chain and the bit-reader/adapt chain are independent, so one loop lets the CPU overlap them.
/// The packed slot table is cached per thread and reused when the frequency table repeats; renormalisation is branchless while 4
/// bytes remain (at most 2 bytes are needed per symbol: x >= 2^23 before decode gives x >= 2^11 after).
pub fn rans_adapt_decode_i64(d: &[u8], pos: &mut usize, n: usize, f: &[u32], r: u32, k: u32, a0: u64) -> Result<(Vec<i64>, u64)> {
    if f.len() != NSYM { return err("bad freq table"); }
    let len = get_uv(d, pos)? as usize; if *pos + len > d.len() || len < 4 { return err("rans eof"); }
    let rs = &d[*pos..*pos + len]; let raw = &d[*pos + len..];
    thread_local! { static PK: std::cell::RefCell<(Vec<u32>, Vec<u32>)> = std::cell::RefCell::new((vec![], vec![0u32; SCALE as usize])); }
    PK.with(|cell| -> Result<(Vec<i64>, u64)> {
        let mut g = cell.borrow_mut(); let (fc, pk) = &mut *g;
        if fc.as_slice() != f {
            let mut acc = 0u32; for s in 0..NSYM { if acc + f[s] > SCALE { fc.clear(); return err("bad freq table"); }
                for (j, e) in pk[acc as usize..(acc + f[s]) as usize].iter_mut().enumerate() { *e = s as u32 | ((f[s].wrapping_sub(1)) << 8) | ((j as u32) << 20); } acc += f[s]; }
            if acc != SCALE { fc.clear(); return err("bad freq table"); }
            fc.clear(); fc.extend_from_slice(f);
        }
        let mut x = u32::from_le_bytes([rs[0], rs[1], rs[2], rs[3]]); let mut p = 4usize;
        let rslen = rs.len(); let rsp = rs.as_ptr();
        let mut br = BitReader::new(raw); let mut a = a0; let mut out = vec![0i64; n];
        for slot in out.iter_mut() {
            let e = pk[(x & (SCALE - 1)) as usize]; x = (((e >> 8) & 0xfff) + 1) * (x >> SCALE_BITS) + (e >> 20);
            if p + 4 <= rslen { let kb = (x < RANS_L) as u32 + (x < (RANS_L >> 8)) as u32;
                let w = u32::from_be_bytes(unsafe { std::ptr::read_unaligned(rsp.add(p) as *const [u8; 4]) }) as u64;
                x = (((x as u64) << (8 * kb)) | (w >> (32 - 8 * kb))) as u32; p += kb as usize;
            } else { while x < RANS_L { let b = *rs.get(p).ok_or_else(|| UpaError("rans overrun".into()))?; x = (x << 8) | b as u32; p += 1; } }
            let sy = (e & 0xff) as usize; let nb = nbits_of(sy); let s = ashift(a, k);
            if s > 40 { return err("adapt scale"); } let tot = nb + s;
            let t = if tot <= 56 { br.get_le56(tot)? } else { br.get(tot)? };
            let v = join(sy, t & ((1u64 << nb) - 1)); let u = (v << s) | (t >> nb);
            *slot = unzz(u); a = aupd(a, u, r);
        }
        Ok((out, a))
    })
}
#[inline] fn aupd(a: u64, u: u64, rate: u32) -> u64 { a.wrapping_add((((u.min(1 << 40) << 4) as i64).wrapping_sub(a as i64) >> rate) as u64) }
pub fn adapt_cost_raw(us: &[u64], rate: u32, k: u32, a0: u64) -> f64 {
    let n = us.len() as f64; let mut cnt = [0u64; NSYM]; let mut rawb = 0u64; let mut a = a0;
    for &u in us { let s = ashift(a, k); let (sy, nb, _) = split(u >> s); cnt[sy] += 1; rawb += (nb + s) as u64; a = aupd(a, u, rate); }
    let mut h = 0f64; let mut used = 0; for &c in cnt.iter() { if c > 0 { used += 1; h -= c as f64 * (c as f64 / n).log2(); } }
    h + rawb as f64 + used as f64 * 4.0
}
pub fn adapt_search_raw(us: &[u64], a0: u64) -> (u32, u32) {
    let mut memo = [[f64::NAN; 8]; 11];
    let mut f = |r: u32, k: u32| -> f64 { let m = &mut memo[r as usize][k as usize]; if m.is_nan() { *m = adapt_cost_raw(us, r, k, a0); } *m };
    let mut k0 = 0; let mut bk = f64::MAX; for k in 0..=7 { let c = f(5, k); if c < bk { bk = c; k0 = k; } }
    let mut r0 = 5; let mut br = bk; for r in 2..=10 { let c = f(r, k0); if c < br { br = c; r0 = r; } }
    let mut best = (br, r0, k0);
    for k in k0.saturating_sub(1)..=(k0 + 1).min(7) { for r in r0.saturating_sub(1).max(2)..=(r0 + 1).min(10) { let c = f(r, k); if c < best.0 { best = (c, r, k); } } }
    (best.1, best.2)
}
pub fn adapt_split_raw(us: &[u64], rate: u32, k: u32, a0: u64) -> (Vec<u64>, Vec<u32>, u64) {
    let mut a = a0; let mut vs = Vec::with_capacity(us.len()); let mut ss = Vec::with_capacity(us.len());
    for &u in us { let s = ashift(a, k); vs.push(u >> s); ss.push(s); a = aupd(a, u, rate); } (vs, ss, a)
}
pub fn adapt_restore_raw(syms: &[u8], r: u32, k: u32, a0: u64, br: &mut BitReader, out: &mut Vec<u64>) -> Result<u64> {
    let mut a = a0;
    // v2.4 P3: the symbol's extra bits and the s raw bits are adjacent in the stream (LSB first), so read them with one get.
    out.reserve(syms.len());
    for &sy in syms { let sy = sy as usize; let nb = nbits_of(sy); let s = ashift(a, k);
        if s > 40 { return err("adapt scale"); } let t = br.get(nb + s)?; let v = join(sy, t & ((1u64 << nb) - 1)); let u = (v << s) | (t >> nb); out.push(u); a = aupd(a, u, r); }
    Ok(a)
}
