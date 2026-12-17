use crate::{err, Result, UpaError};
pub struct BitWriter { buf: Vec<u8>, acc: u64, n: u32 }
impl BitWriter {
    pub fn new() -> Self { BitWriter { buf: Vec::new(), acc: 0, n: 0 } }
    #[inline]
    pub fn put(&mut self, v: u64, bits: u32) {
        if bits == 0 { return; }
        if bits > 32 { self.put(v & 0xffff_ffff, 32); self.put(v >> 32, bits - 32); return; }
        let v = v & ((1u64 << bits) - 1);
        self.acc |= v << self.n; self.n += bits;
        while self.n >= 8 { self.buf.push(self.acc as u8); self.acc >>= 8; self.n -= 8; }
    }
    pub fn finish(mut self) -> Vec<u8> { if self.n > 0 { self.buf.push(self.acc as u8); } self.buf }
}
pub struct BitReader<'a> { d: &'a [u8], pos: usize, acc: u64, n: u32 }
impl<'a> BitReader<'a> {
    pub fn new(d: &'a [u8]) -> Self { BitReader { d, pos: 0, acc: 0, n: 0 } }
    #[inline]
    pub fn get(&mut self, bits: u32) -> Result<u64> {
        if bits == 0 { return Ok(0); }
        if bits > 56 { let lo = self.get(32)?; let hi = self.get(bits - 32)?; return Ok(lo | (hi << 32)); } // v2.4 P3: one refill serves up to 56 bits
        if self.n < bits {
            // v1.2.1 decode speed: bulk refill from one unaligned 8-byte load. Bits above the new count are the exact bytes that
            // follow, so OR-ing them again on the next refill is idempotent; the byte-wise path below keeps the overrun error.
            if let Some(c) = self.d.get(self.pos..self.pos + 8) {
                let w = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
                self.acc |= w << self.n; let take = (63 - self.n) >> 3; self.pos += take as usize; self.n += take << 3;
            } else {
                while self.n < bits {
                    let b = *self.d.get(self.pos).ok_or_else(|| UpaError("bitstream overrun".into()))?;
                    self.acc |= (b as u64) << self.n; self.n += 8; self.pos += 1;
                }
            }
        }
        let v = self.acc & ((1u64 << bits) - 1); self.acc >>= bits; self.n -= bits; Ok(v)
    }
    #[cold] #[inline(never)]
    fn refill_slow(&mut self, bits: u32) -> Result<()> {
        while self.n < bits {
            let b = *self.d.get(self.pos).ok_or_else(|| UpaError("bitstream overrun".into()))?;
            self.acc |= (b as u64) << self.n; self.n += 8; self.pos += 1;
        }
        Ok(())
    }
    /// v2.4 P3: fast inline bit read for bits <= 56 (cold byte-wise tail out of line so hot loops inline cleanly).
    #[inline(always)]
    pub fn get_le56(&mut self, bits: u32) -> Result<u64> {
        if self.n < bits {
            if self.pos + 8 <= self.d.len() {
                let w = u64::from_le_bytes(unsafe { std::ptr::read_unaligned(self.d.as_ptr().add(self.pos) as *const [u8; 8]) });
                self.acc |= w << self.n; let take = (63 - self.n) >> 3; self.pos += take as usize; self.n += take << 3;
            } else { self.refill_slow(bits)?; }
        }
        let v = self.acc & ((1u64 << bits) - 1); self.acc >>= bits; self.n -= bits; Ok(v)
    }
}
pub fn put_uv(out: &mut Vec<u8>, mut v: u64) { while v >= 0x80 { out.push((v as u8) | 0x80); v >>= 7; } out.push(v as u8); }
pub fn get_uv(d: &[u8], pos: &mut usize) -> Result<u64> {
    let mut v = 0u64; let mut sh = 0;
    loop {
        let b = *d.get(*pos).ok_or_else(|| UpaError("varint eof".into()))?; *pos += 1;
        v |= ((b & 0x7f) as u64) << sh; if b & 0x80 == 0 { return Ok(v); }
        sh += 7; if sh > 63 { return err("varint overflow"); }
    }
}
pub fn byte(d: &[u8], pos: &mut usize) -> Result<u8> { let b = *d.get(*pos).ok_or_else(|| UpaError("eof".into()))?; *pos += 1; Ok(b) }
#[inline] pub fn zz(v: i64) -> u64 { (v.wrapping_shl(1) ^ (v >> 63)) as u64 }
#[inline] pub fn unzz(u: u64) -> i64 { ((u >> 1) as i64) ^ -((u & 1) as i64) }
