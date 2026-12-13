use crate::{err, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
#[derive(Clone, Debug)]
pub struct WavInfo { pub channels: u16, pub sample_rate: u32, pub bits: u16, pub float: bool, pub block_align: u16, pub data_offset: u64, pub data_len: u64 }
pub fn read_info(path: &str) -> Result<WavInfo> {
    let mut f = File::open(path)?; let flen = f.metadata()?.len();
    let mut h = [0u8; 12]; f.read_exact(&mut h)?;
    let rf64 = &h[0..4] == b"RF64" || &h[0..4] == b"BW64";
    if !(rf64 || &h[0..4] == b"RIFF") || &h[8..12] != b"WAVE" { return err("not a WAV/RF64 file"); }
    let mut pos = 12u64; let mut ds64: Option<u64> = None; let mut fmt: Option<(u16, u32, u16, u16, bool)> = None;
    loop {
        if pos + 8 > flen { return err("no data chunk"); }
        f.seek(SeekFrom::Start(pos))?; let mut c = [0u8; 8]; f.read_exact(&mut c)?;
        let sz = u32::from_le_bytes(c[4..8].try_into().unwrap()); let body = pos + 8;
        match &c[0..4] {
            b"ds64" => { let mut b = [0u8; 16]; f.read_exact(&mut b)?; ds64 = Some(u64::from_le_bytes(b[8..16].try_into().unwrap())); }
            b"fmt " => {
                let mut b = vec![0u8; (sz as usize).min(40)]; f.read_exact(&mut b)?;
                let tag = u16::from_le_bytes([b[0], b[1]]); let ch = u16::from_le_bytes([b[2], b[3]]);
                let sr = u32::from_le_bytes(b[4..8].try_into().unwrap()); let ba = u16::from_le_bytes([b[12], b[13]]); let bits = u16::from_le_bytes([b[14], b[15]]);
                let sub = if tag == 0xFFFE && b.len() >= 26 { u16::from_le_bytes([b[24], b[25]]) } else { tag };
                fmt = Some((ch, sr, ba, bits, sub == 3));
            }
            b"data" => {
                let (ch, sr, ba, bits, fl) = fmt.ok_or_else(|| crate::UpaError("fmt missing".into()))?;
                let len = if sz == 0xFFFF_FFFF { ds64.ok_or_else(|| crate::UpaError("ds64 missing".into()))? } else { sz as u64 };
                return Ok(WavInfo { channels: ch, sample_rate: sr, bits, float: fl, block_align: ba, data_offset: body, data_len: len.min(flen - body) });
            }
            _ => {}
        }
        pos = body + sz as u64 + (sz as u64 & 1);
    }
}
pub enum Seg { I(Vec<Vec<i64>>), F(Vec<Vec<u32>>) }
pub struct PcmReader { f: File, pub info: WavInfo }
impl PcmReader {
    pub fn open(path: &str) -> Result<PcmReader> { let info = read_info(path)?; Ok(PcmReader { f: File::open(path)?, info }) }
    pub fn read_seg(&mut self, start: u64, cnt: usize, threads: usize) -> Result<Seg> {
        let ba = self.info.block_align as usize; let nch = self.info.channels as usize;
        let mut buf = vec![0u8; cnt * ba];
        self.f.seek(SeekFrom::Start(self.info.data_offset + start * ba as u64))?; self.f.read_exact(&mut buf)?;
        let b = &buf;
        if self.info.float {
            Ok(Seg::F(crate::par::par_map(nch, threads, |c| (0..cnt).map(|t| { let o = t * ba + c * 4; u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) }).collect())))
        } else if self.info.bits == 16 {
            Ok(Seg::I(crate::par::par_map(nch, threads, |c| (0..cnt).map(|t| { let o = t * ba + c * 2; (i16::from_le_bytes([b[o], b[o + 1]]) as i64) << 8 }).collect())))
        } else {
            Ok(Seg::I(crate::par::par_map(nch, threads, |c| (0..cnt).map(|t| { let o = t * ba + c * 3; ((((b[o] as u32) | (b[o + 1] as u32) << 8 | (b[o + 2] as u32) << 16) << 8) as i32 >> 8) as i64 }).collect())))
        }
    }
}
pub fn write_header(w: &mut dyn Write, nch: u16, sr: u32, float: bool, bits: u16, nsamples: u64) -> Result<()> {
    let ba = nch as u64 * (bits as u64 / 8); let dl = nsamples * ba;
    let mut fmt = Vec::new();
    fmt.extend(0xFFFEu16.to_le_bytes()); fmt.extend(nch.to_le_bytes()); fmt.extend(sr.to_le_bytes()); fmt.extend(((sr as u64 * ba) as u32).to_le_bytes());
    fmt.extend((ba as u16).to_le_bytes()); fmt.extend(bits.to_le_bytes()); fmt.extend(22u16.to_le_bytes()); fmt.extend(bits.to_le_bytes()); fmt.extend(0u32.to_le_bytes());
    fmt.extend((if float { 3u16 } else { 1u16 }).to_le_bytes()); fmt.extend([0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71]);
    let pad = dl & 1;
    if dl + 100 < u32::MAX as u64 {
        w.write_all(b"RIFF")?; w.write_all(&((4 + 48 + 8 + dl + pad) as u32).to_le_bytes())?; w.write_all(b"WAVE")?;
        w.write_all(b"fmt ")?; w.write_all(&40u32.to_le_bytes())?; w.write_all(&fmt)?; w.write_all(b"data")?; w.write_all(&(dl as u32).to_le_bytes())?;
    } else {
        w.write_all(b"RF64")?; w.write_all(&u32::MAX.to_le_bytes())?; w.write_all(b"WAVE")?;
        w.write_all(b"ds64")?; w.write_all(&28u32.to_le_bytes())?; w.write_all(&(4 + 36 + 48 + 8 + dl + pad).to_le_bytes())?; w.write_all(&dl.to_le_bytes())?; w.write_all(&nsamples.to_le_bytes())?; w.write_all(&0u32.to_le_bytes())?;
        w.write_all(b"fmt ")?; w.write_all(&40u32.to_le_bytes())?; w.write_all(&fmt)?; w.write_all(b"data")?; w.write_all(&u32::MAX.to_le_bytes())?;
    }
    Ok(())
}
