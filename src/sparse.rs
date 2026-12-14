//! v2.3.1 round 6 (profile 0x04): sparse-value frame mode 12 for material with few distinct sample values (clipped,
//! synthetic or heavily quantised signals). Samples are mapped to indices into a sorted value table and coded with an
//! adaptive binary range coder (LZMA-style, 11-bit probabilities, shift-3 adaptation): a "same as previous index" flag
//! (context: the last two flags), then, if different, the index as a binary tree whose context is the previous index's
//! top 8 bits. The model state is carried across the frames of one chain; the range coder is flushed per frame.
use crate::bits::{byte, get_uv, put_uv, unzz, zz};
use crate::{err, Result};

pub const MAX_VALUES: usize = 4096;
const PB: u32 = 11; const ONE: u16 = 1 << PB; const MV: u32 = 3;

#[derive(Clone, Debug)]
pub struct SpState { pub vals: Vec<i64>, bits: u32, tree: Vec<u16>, same: [u16; 4], prev: usize, hist2: usize }
impl SpState {
    pub fn new(vals: Vec<i64>) -> SpState {
        let bits = (usize::BITS - (vals.len().max(2) - 1).leading_zeros()).max(1);
        let nctx = 1usize << bits.min(8);
        SpState { vals, bits, tree: vec![ONE / 2; nctx << bits], same: [ONE / 2; 4], prev: 0, hist2: 0 }
    }
    #[inline] fn ctx(&self) -> usize { (self.prev >> self.bits.saturating_sub(8)) << self.bits }
}
struct Enc { low: u64, range: u32, cache: u8, csize: u64, out: Vec<u8> }
impl Enc {
    fn new() -> Enc { Enc { low: 0, range: 0xFFFF_FFFF, cache: 0, csize: 1, out: Vec::new() } }
    fn shift_low(&mut self) {
        if (self.low as u32) < 0xFF00_0000 || (self.low >> 32) != 0 {
            let carry = (self.low >> 32) as u8; let mut t = self.cache;
            loop { self.out.push(t.wrapping_add(carry)); t = 0xFF; self.csize -= 1; if self.csize == 0 { break; } }
            self.cache = (self.low >> 24) as u8;
        }
        self.csize += 1; self.low = (self.low & 0x00FF_FFFF) << 8;
    }
    #[inline] fn bit(&mut self, p: &mut u16, b: u32) {
        let bound = (self.range >> PB) * (*p as u32);
        if b == 0 { self.range = bound; *p += (ONE - *p) >> MV; } else { self.low += bound as u64; self.range -= bound; *p -= *p >> MV; }
        while self.range < (1 << 24) { self.range <<= 8; self.shift_low(); }
    }
    fn finish(mut self) -> Vec<u8> { for _ in 0..5 { self.shift_low(); } self.out }
}
struct Dec<'a> { d: &'a [u8], pos: usize, range: u32, code: u32 }
impl<'a> Dec<'a> {
    fn new(d: &'a [u8]) -> Dec<'a> { let mut s = Dec { d, pos: 0, range: 0xFFFF_FFFF, code: 0 }; for _ in 0..5 { s.code = (s.code << 8) | s.next() as u32; } s }
    #[inline] fn next(&mut self) -> u8 { let b = self.d.get(self.pos).copied().unwrap_or(0); self.pos += 1; b }
    #[inline] fn bit(&mut self, p: &mut u16) -> u32 {
        let bound = (self.range >> PB) * (*p as u32);
        let b = if self.code < bound { self.range = bound; *p += (ONE - *p) >> MV; 0 } else { self.code -= bound; self.range -= bound; *p -= *p >> MV; 1 };
        while self.range < (1 << 24) { self.range <<= 8; self.code = (self.code << 8) | self.next() as u32; } b
    }
}
/// Sorted distinct values of x, or None when there are more than MAX_VALUES (or fewer than 4x as many samples as values).
pub fn table(x: &[i64]) -> Option<Vec<i64>> {
    let mut v = x.to_vec(); v.sort_unstable(); v.dedup(); if v.len() > MAX_VALUES || v.len() * 4 > x.len() { None } else { Some(v) }
}
fn write_table(o: &mut Vec<u8>, v: &[i64]) { put_uv(o, v.len() as u64); let mut p = 0i64; for (i, &x) in v.iter().enumerate() { if i == 0 { put_uv(o, zz(x)); } else { put_uv(o, (x - p) as u64 - 1); } p = x; } }
fn read_table(d: &[u8], pos: &mut usize) -> Result<Vec<i64>> {
    let n = get_uv(d, pos)? as usize; if n == 0 || n > MAX_VALUES { return err("bad sparse table"); }
    let mut v = Vec::with_capacity(n); let mut p = 0i64;
    for i in 0..n { let u = get_uv(d, pos)?; let x = if i == 0 { unzz(u) } else { p.checked_add(u as i64).and_then(|t| t.checked_add(1)).ok_or_else(|| crate::UpaError("bad sparse table".into()))? }; v.push(x); p = x; }
    Ok(v)
}
/// Encode one chain of frames (fs samples each) in mode 12; the first frame carries the table.
pub fn encode_chain(x: &[i64], fs: usize, vals: Vec<i64>) -> Vec<Vec<u8>> {
    let mut st = SpState::new(vals); let n = x.len(); let mut out = vec![];
    let idx: Vec<usize> = x.iter().map(|v| st.vals.binary_search(v).unwrap()).collect();
    let mut a = 0; while a < n { let e = (a + fs).min(n);
        let mut o = vec![12u8, (a == 0) as u8]; if a == 0 { write_table(&mut o, &st.vals); }
        let mut rc = Enc::new();
        for &i in &idx[a..e] { let same = (i == st.prev) as u32; let sc = st.hist2; rc.bit(&mut st.same[sc], same);
            if same == 0 { let c = st.ctx(); let mut node = 1usize; for b in (0..st.bits).rev() { let bit = ((i >> b) & 1) as u32; rc.bit(&mut st.tree[c + node], bit); node = node * 2 + bit as usize; } }
            st.hist2 = ((st.hist2 << 1) | same as usize) & 3; st.prev = i; }
        o.extend(rc.finish()); out.push(o); a = e; }
    out
}
/// Decode one mode-12 frame of n samples, continuing (or starting, flag b0) the chain state.
pub fn decode_frame(d: &[u8], n: usize, st: &mut Option<Box<SpState>>) -> Result<Vec<i64>> {
    let mut pos = 1; let fl = byte(d, &mut pos)?; if fl & !1 != 0 { return err("bad sparse flags"); }
    if fl & 1 != 0 { *st = Some(Box::new(SpState::new(read_table(d, &mut pos)?))); }
    let s = st.as_mut().ok_or_else(|| crate::UpaError("sparse frame without table".into()))?;
    let mut rc = Dec::new(&d[pos..]); let mut out = Vec::with_capacity(n); let nv = s.vals.len();
    for _ in 0..n { let sc = s.hist2; let same = rc.bit(&mut s.same[sc]);
        let i = if same == 1 { s.prev } else { let c = s.ctx(); let mut node = 1usize; for _ in 0..s.bits { let b = rc.bit(&mut s.tree[c + node]); node = node * 2 + b as usize; } node - (1 << s.bits) };
        if i >= nv { return err("bad sparse index"); }
        out.push(s.vals[i]); s.hist2 = ((s.hist2 << 1) | same as usize) & 3; s.prev = i; }
    Ok(out)
}
