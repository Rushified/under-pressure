//! Level 3 spatial leaves: numeric per-object metadata series from .spatial.json are converted to exact
//! scaled integers, order-2 predicted and rANS coded per segment; everything else lives in one static blob.
use crate::bits::*;
use crate::entropy::{decode_symbols, encode_symbols, join, nbits_of};
use crate::json::{self, J};
use crate::{err, Result, UpaError};

#[derive(Clone, Debug)]
pub struct SeriesDesc { pub obj: u32, pub key: String, pub channel: u16, pub decimals: u8, pub style: u8, pub len: u32 }
pub struct SpatialModel { pub template: String, pub md_rate: u64, pub series: Vec<SeriesDesc>, pub values: Vec<Vec<i64>>, pub exact_text: bool,
    pub bed: Vec<(u16, f64, bool)>, pub obj_pan: Vec<(u16, Vec<f64>, Vec<f64>)> }
pub struct SpatialStatic { pub template: String, pub md_rate: u64, pub series: Vec<SeriesDesc>, pub exact_text: bool }

fn tok_to_int(t: &str, d: u8) -> Option<i64> {
    let (neg, body) = match t.strip_prefix('-') { Some(r) => (true, r), None => (false, t) };
    let (ip, fp) = match body.split_once('.') { Some((a, b)) => (a, b), None => (body, "") };
    if ip.is_empty() || !ip.bytes().all(|c| c.is_ascii_digit()) || !fp.bytes().all(|c| c.is_ascii_digit()) || fp.len() > d as usize || ip.len() + d as usize > 17 { return None; }
    let mut v: i64 = ip.parse().ok()?; for _ in 0..d { v *= 10; }
    let mut f: i64 = if fp.is_empty() { 0 } else { fp.parse().ok()? }; for _ in fp.len()..d as usize { f *= 10; }
    v += f; Some(if neg { -v } else { v })
}
pub fn fmt_num(v: i64, d: u8, style: u8) -> String {
    if style == 0 { return v.to_string(); }
    let neg = v < 0; let a = v.unsigned_abs(); let p = 10u64.pow(d as u32);
    let mut fs = format!("{:0width$}", a % p, width = d as usize); while fs.ends_with('0') { fs.pop(); } if fs.is_empty() { fs.push('0'); }
    format!("{}{}.{}", if neg { "-" } else { "" }, a / p, fs)
}
fn num_series(j: Option<&J>) -> Vec<f64> { match j { Some(J::Arr(a)) => a.iter().filter_map(|x| x.as_f64()).collect(), _ => vec![] } }

impl SpatialModel {
    pub fn build(text: &str, nch: usize) -> Result<SpatialModel> {
        let mut root = json::parse(text)?;
        let mut re = String::new(); json::write(&root, &mut re); let exact_text = re == text;
        let md_rate = root.get("metadata_frame_rate_hz").and_then(|j| j.as_f64()).filter(|v| *v > 0.0 && v.fract() == 0.0).map(|v| v as u64).unwrap_or(0);
        let mut bed = vec![];
        if let Some(J::Arr(b)) = root.get("bed") { for e in b { if let Some(c) = e.get("channel").and_then(|x| x.as_f64()) {
            bed.push((c as u16, e.get("azimuth").and_then(|x| x.as_f64()).unwrap_or(0.0), matches!(e.get("lfe"), Some(J::Bool(true))))); } } }
        let mut series = vec![]; let mut values = vec![]; let mut obj_pan = vec![];
        if md_rate > 0 { if let Some(J::Arr(objs)) = root.get_mut("objects") { for (oi, o) in objs.iter_mut().enumerate() {
            let ch = match o.get("channel").and_then(|x| x.as_f64()) { Some(c) if c >= 0.0 && c.fract() == 0.0 && (c as usize) < nch => c as u16, _ => continue };
            let az = num_series(o.get("azimuth_deg")); let g = num_series(o.get("gain_linear"));
            if !az.is_empty() { obj_pan.push((ch, az, g)); }
            if let J::Obj(kv) = o { for (k, v) in kv.iter_mut() { if let J::Arr(arr) = v {
                if arr.is_empty() || !arr.iter().all(|x| matches!(x, J::Num(_))) { continue; }
                let toks: Vec<String> = arr.iter().map(|x| if let J::Num(s) = x { s.clone() } else { String::new() }).collect();
                let style = if toks.iter().all(|t| t.contains('.')) { 1 } else if toks.iter().all(|t| !t.contains('.')) { 0 } else { continue };
                let d = if style == 1 { toks.iter().map(|t| t.split_once('.').map(|(_, f)| f.len()).unwrap_or(0)).max().unwrap_or(0) } else { 0 };
                if d > 12 { continue; }
                let mut vals = Vec::with_capacity(toks.len()); let mut ok = true;
                for t in &toks { match tok_to_int(t, d as u8) { Some(x) if fmt_num(x, d as u8, style) == *t => vals.push(x), _ => { ok = false; break; } } }
                if !ok { continue; }
                series.push(SeriesDesc { obj: oi as u32, key: k.clone(), channel: ch, decimals: d as u8, style, len: vals.len() as u32 });
                values.push(vals); *arr = Vec::new();
            } } }
        } } }
        let mut template = String::new(); json::write(&root, &mut template);
        Ok(SpatialModel { template, md_rate, series, values, exact_text, bed, obj_pan })
    }
    pub fn leaf_channels(&self) -> Vec<u16> { let mut v: Vec<u16> = self.series.iter().map(|s| s.channel).collect(); v.sort(); v.dedup(); v }
    pub fn static_blob(&self) -> Vec<u8> {
        let mut b = vec![1u8, self.exact_text as u8]; b.extend(self.md_rate.to_le_bytes());
        b.extend((self.template.len() as u32).to_le_bytes()); b.extend(self.template.as_bytes());
        b.extend((self.series.len() as u32).to_le_bytes());
        for s in &self.series { b.extend(s.obj.to_le_bytes()); b.extend(s.channel.to_le_bytes()); b.push(s.decimals); b.push(s.style); b.extend(s.len.to_le_bytes());
            b.extend((s.key.len() as u16).to_le_bytes()); b.extend(s.key.as_bytes()); }
        b
    }
}
pub fn parse_static(b: &[u8]) -> Result<SpatialStatic> {
    let mut p = 0usize;
    let take = |p: &mut usize, n: usize| -> Result<&[u8]> { if *p + n > b.len() { return err("spatial static eof"); } let s = &b[*p..*p + n]; *p += n; Ok(s) };
    let h = take(&mut p, 2)?; if h[0] != 1 { return err("spatial version"); } let exact_text = h[1] == 1;
    let md_rate = u64::from_le_bytes(take(&mut p, 8)?.try_into().unwrap());
    let tl = u32::from_le_bytes(take(&mut p, 4)?.try_into().unwrap()) as usize;
    let template = String::from_utf8(take(&mut p, tl)?.to_vec()).map_err(|_| UpaError("template utf8".into()))?;
    let ns = u32::from_le_bytes(take(&mut p, 4)?.try_into().unwrap()) as usize;
    // fuzz fix: each series descriptor is >= 14 bytes, so bound the count by the remaining blob before allocating
    if ns > (b.len().saturating_sub(p)) / 14 { return err("spatial series count past end of blob"); }
    let mut series = Vec::with_capacity(ns);
    for _ in 0..ns {
        let obj = u32::from_le_bytes(take(&mut p, 4)?.try_into().unwrap()); let channel = u16::from_le_bytes(take(&mut p, 2)?.try_into().unwrap());
        let dz = take(&mut p, 2)?; let (decimals, style) = (dz[0], dz[1]); let len = u32::from_le_bytes(take(&mut p, 4)?.try_into().unwrap());
        let kl = u16::from_le_bytes(take(&mut p, 2)?.try_into().unwrap()) as usize; let key = String::from_utf8_lossy(take(&mut p, kl)?).into_owned();
        series.push(SeriesDesc { obj, key, channel, decimals, style, len });
    }
    Ok(SpatialStatic { template, md_rate, series, exact_text })
}
/// v2.4: the last segment's leaf also carries any trailing values past the audio end (before 2.4 they were silently dropped;
/// files that round-tripped before are unaffected because their last range already ended at len).
pub fn leaf_range(seg: u64, seg_samples: u64, sr: u32, md_rate: u64, len: usize, nseg: u64) -> (usize, usize) {
    let sr = sr.max(1) as u128; // fuzz fix: a corrupt header with sample_rate 0 must not divide by zero
    let a = (seg as u128 * seg_samples as u128 * md_rate as u128 / sr).min(len as u128) as usize;
    let b = if seg + 1 >= nseg { len } else { ((seg + 1) as u128 * seg_samples as u128 * md_rate as u128 / sr).min(len as u128) as usize };
    (a.min(b), b)
}
pub fn encode_leaf(vals: &[&[i64]]) -> Vec<u8> {
    let mut us = Vec::new();
    for v in vals { for i in 0..v.len() { let p = if i == 0 { 0 } else if i == 1 { v[0] } else { 2 * v[i - 1] - v[i - 2] }; us.push(zz(v[i] - p)); } }
    if us.is_empty() { return vec![]; }
    let mut out = Vec::new(); let mut bw = BitWriter::new(); encode_symbols(&us, &mut out, &mut bw); out.extend(bw.finish()); out
}
pub fn decode_leaf(b: &[u8], lens: &[usize]) -> Result<Vec<Vec<i64>>> {
    let total: usize = lens.iter().fold(0usize, |t, &l| t.saturating_add(l));
    // fuzz fix: a corrupt md_rate / series length must not request an unbounded symbol buffer
    if total > 1 << 26 { return err("spatial leaf too long"); }
    if total == 0 { return Ok(lens.iter().map(|_| vec![]).collect()); }
    let mut pos = 0; let mut syms = Vec::with_capacity(total); decode_symbols(b, &mut pos, total, &mut syms)?;
    let mut br = BitReader::new(&b[pos..]); let mut k = 0; let mut out = Vec::new();
    for &l in lens { let mut v: Vec<i64> = Vec::with_capacity(l);
        for i in 0..l { let s = syms[k] as usize; k += 1; let r = unzz(join(s, br.get(nbits_of(s))?));
            let p = if i == 0 { 0 } else if i == 1 { v[0] } else { 2 * v[i - 1] - v[i - 2] }; v.push(r + p); }
        out.push(v); }
    Ok(out)
}
pub fn rebuild(st: &SpatialStatic, vals: &[Vec<i64>]) -> Result<String> {
    let mut root = json::parse(&st.template)?;
    for (sd, v) in st.series.iter().zip(vals) {
        let o = match root.get_mut("objects") { Some(J::Arr(a)) => a.get_mut(sd.obj as usize).ok_or_else(|| UpaError("spatial obj".into()))?, _ => return err("spatial objects") };
        let slot = o.get_mut(&sd.key).ok_or_else(|| UpaError("spatial key".into()))?;
        *slot = J::Arr(v.iter().map(|&x| J::Num(fmt_num(x, sd.decimals, sd.style))).collect());
    }
    let mut s = String::new(); json::write(&root, &mut s); Ok(s)
}
